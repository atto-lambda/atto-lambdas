# Supervisor hierarchy — one Atto process

Status: **host model implemented; guest intrinsics DRAFT/TARGET.**
The Rust model in `src/supervisor.rs` is the admission/registry authority.
The Atto guest skeleton in `guest/grandaddy.atto` is illustrative only:
`atto-spec` chapter 13 marks `define supervisor` and its `spawn_*` /
`restart` / `escalate` intrinsics as proposed, and `atto-source.llvm`
does not yet execute them. Unsupported backends must reject them, never
silently substitute host-side supervision.

## Shape

```text
OS process (atto-source.llvm AOT binary)
  Grandaddy — root supervisor, exactly one per process
    TenantVmSupervisor (acme)          TenantVmSupervisor (globex)
      trusted actor                      trusted actor
      ActorSupervisor (acme)             ActorSupervisor (globex)
        untrusted actor                    untrusted actor
        untrusted actor
```

This is the `atto-spec` TenantVM hierarchy: one OresVM/grandaddy may
supervise many TenantVMs in one OS process; a TenantVM encloses all
actor instances for exactly one authenticated tenant incarnation.
A separate OS process per tenant is **not** required — the fleet layer
(`docs/infra-routing.md`) decides process placement.

## Rules enforced by the host model

- Exactly one grandaddy; every non-root node has exactly one parent;
  the graph is acyclic; depth, children, tenants and actors are bounded.
- Untrusted actors may only be admitted under an `ActorSupervisor`;
  trusted actors only under a `TenantVm` supervisor. The grandaddy
  never hosts actors directly.
- Failure notices travel only on the reserved CONTROL lane, never as
  DATA. Only the direct parent may act on a notice; stale generations
  (fenced by a restart) are rejected.
- Restart policies: `#one_for_one`, `#one_for_all`, `#rest_for_one`;
  child kinds `#permanent`, `#transient`, `#temporary`. Restarting a
  supervisor restarts its whole subtree. A local restart-intensity
  budget (default 3 per 60 s) escalates instead of retrying forever.
- Shutdown retires descendants before ancestors, in reverse
  registration order.

## Guest skeleton

`guest/grandaddy.atto` shows the intended guest declaration shape
(`define supervisor`, `on_start`, `on_panic`). It is not executable
evidence. When the LLVM backend lands supervisor lowering, the host
model's admission decisions become the runtime's, and the guest hooks
run on the supervisor's CONTROL lane — never inline in a failing
actor's carrier.
