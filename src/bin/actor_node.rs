//! Two-process distributed actor demo over TCP.
//!
//! Modes (env-only, fail closed on missing config):
//!
//! - `ATTO_NODE_MODE=receiver` — bind `ATTO_NODE_ADDR`, decode
//!   versioned envelopes, admit them through [`Receiver`], reply
//!   `ADMITTED <lease>` or `REJECTED <kind>`, then retire.
//! - `ATTO_NODE_MODE=sender` — connect to `ATTO_NODE_PEER`, send one
//!   envelope built from `ATTO_NODE_*` fields, print the reply.
//!
//! Receiver authority fields come from the environment (the trusted
//! adapter's current view), never from the frame. Defaults mirror
//! the admission tests: tenant `t`, service `s`, endpoint `a`,
//! actor `account-7`, principal `alice`, protocol `p`, epoch 7,
//! generation 2.

use atto_lambdas::admission::{Admission, Current, Hint, Receiver, Request};
use atto_lambdas::auth::{sign_frame, verify_frame};
use atto_lambdas::envelope::{decode, encode, MAX_FRAME_BYTES};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn current_view() -> Current {
    let now = now_secs();
    Current {
        tenant: env_or("ATTO_NODE_TENANT", "t"),
        service: env_or("ATTO_NODE_SERVICE", "s"),
        protocol: env_or("ATTO_NODE_PROTOCOL", "p"),
        actor: env_or("ATTO_NODE_ACTOR", "account-7"),
        principal: env_or("ATTO_NODE_PRINCIPAL", "alice"),
        owner: env_or("ATTO_NODE_ENDPOINT", "a"),
        epoch: env_u64("ATTO_NODE_EPOCH", 7),
        now,
        expires_at: now + 300,
        deadline: now + 30,
        generation: env_u64("ATTO_NODE_GENERATION", 2),
        authorized: true,
        graph_allowed: true,
        capable: true,
        compatible: true,
        ready: true,
        draining: false,
    }
}

fn run_receiver() -> Result<(), String> {
    let addr =
        std::env::var("ATTO_NODE_ADDR").map_err(|_| "ATTO_NODE_ADDR is not set".to_string())?;
    let listener = TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
    let mut receiver = Receiver::new(
        &env_or("ATTO_NODE_ENDPOINT", "a"),
        &env_or("ATTO_NODE_TENANT", "t"),
        &env_or("ATTO_NODE_SERVICE", "s"),
        env_u64("ATTO_NODE_SLOTS", 2) as usize,
        env_u64("ATTO_NODE_BYTES", 5),
    )?;
    println!("receiver listening on {addr}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut frame = Vec::new();
        if std::io::Read::by_ref(&mut stream)
            .take((MAX_FRAME_BYTES + 1) as u64)
            .read_to_end(&mut frame)
            .is_err()
        {
            continue;
        }
        // Authenticate before admission when a shared secret is set.
        let frame = match std::env::var("ATTO_NODE_SECRET") {
            Ok(secret) => match verify_frame(secret.as_bytes(), &frame) {
                Ok(frame) => frame.to_vec(),
                Err(e) => {
                    let _ = stream.write_all(format!("REJECTED Auth({e})").as_bytes());
                    continue;
                }
            },
            Err(_) => frame,
        };
        let reply = match decode(&frame) {
            Ok(envelope) => {
                let hint = Hint {
                    endpoint: env_or("ATTO_NODE_ENDPOINT", "a"),
                    generation: env_u64("ATTO_NODE_GENERATION", 2),
                };
                match receiver.admit(&hint, &envelope.request, &current_view(), &envelope.payload) {
                    Admission::Admitted(lease) => {
                        receiver.retire(lease);
                        format!("ADMITTED {}", lease.0)
                    }
                    other => format!("REJECTED {other:?}"),
                }
            }
            Err(e) => format!("REJECTED Invalid({e})"),
        };
        let _ = stream.write_all(reply.as_bytes());
    }
    Ok(())
}

fn run_sender() -> Result<(), String> {
    let peer =
        std::env::var("ATTO_NODE_PEER").map_err(|_| "ATTO_NODE_PEER is not set".to_string())?;
    let request = Request {
        tenant: env_or("ATTO_NODE_TENANT", "t"),
        service: env_or("ATTO_NODE_SERVICE", "s"),
        actor: env_or("ATTO_NODE_ACTOR", "account-7"),
        principal: env_or("ATTO_NODE_PRINCIPAL", "alice"),
        protocol: env_or("ATTO_NODE_PROTOCOL", "p"),
        correlation: env_or("ATTO_NODE_CORRELATION", "c"),
        generation: env_u64("ATTO_NODE_GENERATION", 2),
        epoch: env_u64("ATTO_NODE_EPOCH", 7),
        bytes: 0, // set below from payload
    };
    let payload = env_or("ATTO_NODE_PAYLOAD", "abc").into_bytes();
    let mut request = request;
    request.bytes = payload.len() as u64;
    let frame = encode(now_secs() + 30, &request, &payload)?;
    let frame = match std::env::var("ATTO_NODE_SECRET") {
        Ok(secret) => sign_frame(secret.as_bytes(), &frame),
        Err(_) => frame,
    };
    let mut stream = TcpStream::connect(&peer).map_err(|e| format!("connect {peer}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    stream.write_all(&frame).map_err(|e| e.to_string())?;
    let _ = stream.shutdown(Shutdown::Write);
    let mut reply = String::new();
    stream
        .read_to_string(&mut reply)
        .map_err(|e| e.to_string())?;
    println!("{reply}");
    Ok(())
}

fn main() {
    let mode = std::env::var("ATTO_NODE_MODE").unwrap_or_default();
    let result = match mode.as_str() {
        "receiver" => run_receiver(),
        "sender" => run_sender(),
        _ => Err(format!(
            "ATTO_NODE_MODE must be receiver or sender, got {mode:?}"
        )),
    };
    if let Err(e) = result {
        eprintln!("actor-node: {e}");
        std::process::exit(1);
    }
}
