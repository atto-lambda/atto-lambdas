//! Fleet health loop: probe every registered process, push health
//! into the fleet, and drain on SIGTERM/SIGINT.
//!
//! Configuration is environment-only (no argv parser):
//!
//! - `ATTO_FLEET_PROCESSES` — comma-separated `id=address:capacity`
//!   entries, e.g. `p1=127.0.0.1:7400:10,p2=127.0.0.1:7401:10`.
//! - `ATTO_FLEET_INTERVAL_SECS` — probe interval (default 5).
//! - `ATTO_FLEET_STALE_SECS` — staleness window (default 30).
//!
//! Missing or malformed configuration fails closed with exit code 1.
//! On SIGTERM/SIGINT the loop drains every process (existing tenants
//! stay, no new placements) and exits 0.

use atto_lambdas::health::{probe_tcp, HealthTracker, PROBE_TIMEOUT};
use atto_lambdas::routing::{Fleet, ProcessId};
use std::time::Duration;

const DEFAULT_INTERVAL_SECS: u64 = 5;

struct Config {
    processes: Vec<(ProcessId, String, usize)>,
    interval_secs: u64,
    stale_secs: u64,
}

fn parse_processes(raw: &str) -> Result<Vec<(ProcessId, String, usize)>, String> {
    if raw.trim().is_empty() {
        return Err("ATTO_FLEET_PROCESSES is empty".into());
    }
    let mut out = Vec::new();
    for entry in raw.split(',') {
        let (id, rest) = entry
            .split_once('=')
            .ok_or_else(|| format!("invalid process entry {entry:?}: expected id=address:capacity"))?;
        // Require host:port:capacity — a bare host:port must not be
        // misread as host + capacity.
        if rest.split(':').count() < 3 {
            return Err(format!(
                "invalid process entry {entry:?}: expected id=address:port:capacity"
            ));
        }
        let (address, capacity) = rest
            .rsplit_once(':')
            .ok_or_else(|| format!("invalid process entry {entry:?}: missing capacity"))?;
        if id.is_empty() || address.is_empty() {
            return Err(format!("invalid process entry {entry:?}: empty id or address"));
        }
        let capacity: usize = capacity
            .parse()
            .map_err(|_| format!("invalid capacity in {entry:?}"))?;
        if capacity == 0 {
            return Err(format!("capacity must be positive in {entry:?}"));
        }
        out.push((ProcessId(id.to_owned()), address.to_owned(), capacity));
    }
    Ok(out)
}

fn parse_secs(name: &str, raw: Option<String>, default: u64) -> Result<u64, String> {
    match raw {
        None => Ok(default),
        Some(v) => v
            .parse()
            .map_err(|_| format!("{name} must be a number of seconds, got {v:?}")),
    }
}

fn load_config() -> Result<Config, String> {
    let raw = std::env::var("ATTO_FLEET_PROCESSES")
        .map_err(|_| "ATTO_FLEET_PROCESSES is not set".to_string())?;
    Ok(Config {
        processes: parse_processes(&raw)?,
        interval_secs: parse_secs(
            "ATTO_FLEET_INTERVAL_SECS",
            std::env::var("ATTO_FLEET_INTERVAL_SECS").ok(),
            DEFAULT_INTERVAL_SECS,
        )?,
        stale_secs: parse_secs(
            "ATTO_FLEET_STALE_SECS",
            std::env::var("ATTO_FLEET_STALE_SECS").ok(),
            atto_lambdas::health::DEFAULT_STALE_AFTER_SECS,
        )?,
    })
}

fn build_fleet(config: &Config) -> Result<Fleet, String> {
    let mut fleet = Fleet::new();
    for (id, address, capacity) in &config.processes {
        fleet
            .register_process(id.clone(), address.clone(), *capacity)
            .map_err(|e| format!("registering {id:?}: {e}"))?;
    }
    Ok(fleet)
}

fn probe_round(fleet: &mut Fleet, tracker: &mut HealthTracker, now_secs: u64) {
    for id in fleet.process_ids() {
        let healthy = fleet
            .address_of(&id)
            .map(|addr| probe_tcp(&addr, PROBE_TIMEOUT))
            .unwrap_or(false);
        if healthy {
            tracker.record_success(&id, now_secs);
        } else {
            tracker.record_failure(&id);
        }
    }
    tracker.apply_to_fleet(fleet, now_secs);
    for id in fleet.process_ids() {
        let healthy = tracker.is_healthy(&id, now_secs);
        println!(
            "process={} healthy={} tenants={}",
            id.0,
            healthy,
            fleet.tenants_on(&id).len()
        );
    }
}

#[tokio::main]
async fn main() {
    let config = match load_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("fleet-health: {e}");
            std::process::exit(1);
        }
    };
    let mut fleet = match build_fleet(&config) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("fleet-health: {e}");
            std::process::exit(1);
        }
    };
    let mut tracker = HealthTracker::with_stale_after(config.stale_secs);
    let mut ticker = tokio::time::interval(Duration::from_secs(config.interval_secs.max(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("install SIGTERM handler");
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                probe_round(&mut fleet, &mut tracker, now);
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = sigterm.recv() => break,
        }
    }
    let drained = fleet.drain_all();
    println!("draining {} process(es) on shutdown", drained.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_process_list() {
        let parsed = parse_processes("p1=127.0.0.1:7400:10,p2=127.0.0.1:7401:5").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, ProcessId("p1".into()));
        assert_eq!(parsed[0].1, "127.0.0.1:7400");
        assert_eq!(parsed[0].2, 10);
    }

    #[test]
    fn rejects_malformed_process_list() {
        assert!(parse_processes("").is_err());
        assert!(parse_processes("p1").is_err());
        assert!(parse_processes("p1=127.0.0.1:7400").is_err());
        assert!(parse_processes("p1=127.0.0.1:7400:0").is_err());
        assert!(parse_processes("p1=127.0.0.1:7400:x").is_err());
        assert!(parse_processes("=127.0.0.1:7400:10").is_err());
    }

    #[test]
    fn probe_round_marks_unreachable_process_unhealthy() {
        let mut fleet = Fleet::new();
        fleet
            .register_process(ProcessId("dead".into()), "127.0.0.1:1".into(), 10)
            .unwrap();
        let mut tracker = HealthTracker::new();
        probe_round(&mut fleet, &mut tracker, 100);
        assert!(!tracker.is_healthy(&ProcessId("dead".into()), 100));
    }
}
