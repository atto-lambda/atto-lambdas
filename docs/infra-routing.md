# Infra routing — 10–15 processes per box

Status: **placement model implemented** (`src/routing.rs`); the
ingress forwarder and health-check loop are the next slice.

## Analogy

Cloudflare routes a request to the right `workerd` and the right
V8 isolate. Here, one box runs 10–15 Atto OS processes; each process
hosts many tenant-vms under its grandaddy. The fleet layer routes a
request to the right **tenant in the right process**, then the
process's supervisor tree routes it to the tenant-vm and its actors.

```text
ingress ── tenant ──▶ Fleet::route ──▶ process ──▶ grandaddy
                                                  └─ TenantVmSupervisor
                                                       └─ ActorSupervisor
                                                            └─ untrusted actor
```

## Placement

- **Rendezvous (highest-random-weight) hashing** over healthy,
  non-draining processes with capacity: deterministic, no central
  counter, minimal movement when a process joins or leaves.
- **Sticky affinity**: a tenant already placed on a healthy process
  stays there. Failover happens only when the process is unhealthy
  (or after an explicit `rebalance` for draining processes).
- **Drain**: a draining process keeps its existing tenants but
  accepts no new placements; `rebalance()` moves them off.
- **Fail closed**: unknown tenant, invalid tenant id, or no healthy
  process with capacity is an error — never a guessed placement.
- Bounds: 64 processes (covers 10–15 per box), 1,024 tenants per
  process, tenant ids 1–128 chars of `[A-Za-z0-9-_.]`.

## Next slices

1. Health-check loop feeding `Fleet::set_healthy` from process
   `/healthz` probes; drain on SIGTERM.
2. Ingress forwarder: HTTP adapter resolves the tenant, calls
   `Fleet::route`, forwards to the process address.
3. Persistence of placement (so a fleet restart does not re-hash
   every tenant) — placement is a cache, not authority; the
   grandaddy's tenant registry remains authoritative.
