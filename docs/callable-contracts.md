# Callable contracts and execution problems 21–40

Status: **proposal record.** Problems 1–20 and the callable-contract
dimensions are recorded in `atto-spec` issues #986–#991. This file
adds the next twenty deeper problems (21–40) and the host-side
evidence that already exists for them in this crate
(`src/admission.rs`, `src/ownership.rs`, `src/durable.rs`,
`src/auth.rs`).

## The core question

A lambda's type says what it accepts and returns. It says almost
nothing about **how many times it runs, when, where, or whether it
runs at all** — yet cleanup, idempotency, and reclamation all depend
on exactly that. A callback that closes a resource, charges a
customer, or frees a buffer must know its invocation cardinality
(`never` / `optional` / `once` / `many` / `some` / `exactly<N>` /
`at_most<N>` / `between<M,N>`), whether it may run concurrently or
reentrantly, whether it escapes, and when its final invocation is
provably over (the `Created → Registered → Active → Closing →
Retired → Reclaimed` lifecycle). Rust's `Fn`/`FnMut`/`FnOnce` only
bound *consuming* calls; they do not guarantee execution. Atto's
sixth pillar — **correctness by execution contract** — makes these
dimensions part of the type/effect system.

## Problems 21–40

### 21. Partial failure with split outcomes
A distributed operation can commit on one side and fail on the
other. Binary success/failure hides the split; callers retry and
duplicate. Needs explicit outcome states (`Committed`,
`CommittedButUnconfirmed`, `RolledBack`, `OutcomeUnknown`) and
compensation, not just error codes.

### 22. Clock skew and non-monotonic time
Deadlines, leases, and expiry assume a clock. Wall clocks jump;
monotonic clocks don't exist across machines. Contracts must say
which clock a deadline uses and what happens when it skews.

### 23. Amplification and fan-out exhaustion
One admitted message can fan out into unbounded downstream work.
Admission must bound *transitive* work, not just the first hop —
otherwise a single request exhausts the fleet.

### 24. Correlation vs. causation identity confusion
Correlation ids trace a request; causation ids trace *why* it
happened. Conflating them breaks deduplication and audit trails.

### 25. Ordering across partitions
Total order is expensive; causal order is weaker. Contracts must
state which order a consumer may rely on, per partition.

### 26. Silent backpressure loss
Dropping a message under pressure is a semantic decision, not an
implementation detail. Callers must know whether overload means
"rejected, retry" or "dropped, gone".

### 27. Retry storms and missing retry budgets
Unbounded retries amplify outages. Retry policy needs a budget
(attempts × bytes × time) shared across the system, not per caller.

### 28. Version skew between sender and receiver
A sender on protocol v2 and a receiver on v1 must fail closed, not
reinterpret. Compatibility is a checked property, not a hope.

### 29. Partially applied effects and compensation
Multi-step effects can half-apply. The contract must name the
compensation for each step, or forbid the operation outright.

### 30. Panic crossing an actor boundary
A guest panic must not corrupt the host or leak into sibling
actors. Fault isolation at the boundary is a contract, not a hope.

### 31. Determinism leaks: iteration order, hash seeds, float rounding
Hash-map iteration order and float rounding differ across backends
and runs. Reproducible behavior requires the contract to say where
order is observable.

### 32. Timeouts that do not cancel
A timeout that returns while work continues creates orphaned
effects. Cancellation must be a contract with an outcome
(`CancelledBeforeCommit` vs `Committed`), not a guess.

### 33. Idempotency-key scope confusion
A key unique per actor is not unique globally. Scope (actor,
tenant, cluster) must be part of the key's type.

### 34. Capability attenuation failure on delegation
Delegating a capability must attenuate, never amplify. A delegate
that gains more than its delegator is a privilege-escalation bug.

### 35. Pinning by foreign code
FFI and foreign runtimes can pin memory the host wants to reclaim.
Reclamation contracts must name who may pin and for how long.

### 36. Silent success with wrong semantics
A call that returns success but did the wrong thing (wrong tenant,
wrong epoch) is worse than a failure. Success must be *checked*
against authority, not assumed.

### 37. Model/runtime divergence
Formal models and host references (e.g. the #477 receiver) can
drift from production runtimes. Conformance tests must run the
same histories against both, or the proof is about a fiction.

### 38. Resource accounting gaps: GPU, continuations, descriptors
Accounting only CPU/memory misses GPU allocations, suspended
continuation frames, and open descriptors. Every resource needs an
owner, a bound, and a reclamation path.

### 39. Deadlock via cross-actor lock ordering
Two actors acquiring locks in different orders deadlock even when
each is locally correct. Lock-order contracts must be global.

### 40. Generated-code evaluation duplication
Macros and generated code can evaluate an expression twice,
duplicating side effects. Generated code needs the same
evaluation-cardinality guarantees as hand-written code.

## Host-side evidence in this crate

- Invocation cardinality / fencing: `src/admission.rs` (count+byte
  charges held until explicit retire; epoch/generation fencing).
- Epoch monotonicity / single writer: `src/ownership.rs`.
- Retry safety / deduplication: `src/durable.rs` (op-id dedup,
  WAL-before-apply, recovery replay).
- Authentication: `src/auth.rs` (HMAC-SHA256, verified before
  admission).
- Bounded resources: `src/routing.rs`, `src/health.rs`,
  `src/ingress.rs` (caps, timeouts, fail-closed routing).

Guest-side enforcement (LLVM/Java/Cranelift) remains gated on
backend lowering of callable contracts — see atto-spec #986–#991.
