# Sandbox architecture

[Documentation](../README.md) · [简体中文](README.zh-CN.md)

An API replica can disappear between two commands. The next replica finds the session owner in PostgreSQL and routes the second command to the same worker. Losing that worker is different. Only state that survives the host can be recovered elsewhere.

![Architecture](../diagrams/overview.svg)

The [gateway](../../src/gateway.rs) and [E2B adapter](../../src/e2b.rs) handle requests. The scheduler runs inside the service. PostgreSQL holds reservations and ownership. Redis holds short-lived data such as single-use credentials. The [worker](../../src/worker.rs) owns live processes. These are logical boundaries even on a [single host](../quickstart.md).

## Technical documentation

[Request routing and concurrency](../implementation/README.md) · [Scaling and suspension](../implementation/runtime.md) · [Signed image distribution](../distribution.md) · [File sharing across templates](../implementation/distribution.md) · [Pools and scheduling](../scheduling.md)

## Create and retry

![Architecture](../diagrams/placement.svg)

<details>
<summary>View sequence diagram</summary>

```mermaid
sequenceDiagram
    participant C as SDK
    participant A as API
    participant S as Scheduler
    participant P as PostgreSQL
    participant W as Worker
    C->>A: POST /sandboxes + Idempotency-Key
    A->>S: Resolve template and request placement
    S->>P: Lock team and key, check fingerprint
    alt Matching retry
        P-->>S: Existing session
        S-->>A: Reuse after permission checks
    else New cold start
        S->>P: Check quota and lock eligible node
        S->>P: Commit reservation, starting session and scheduled event
        S-->>A: Owner and session ID
        A->>W: start
        W->>W: Prepare mounts and start guest
        W->>P: Record running on success
        W-->>A: Job result
    end
    A-->>C: Session details or error
```

</details>

The diagram follows synchronous creation with a key. Reusing it with a changed body returns a conflict. For new work the [scheduler](../../src/scheduler.rs) first checks for a compatible warm instance. Ordinary placement checks account and workspace limits, pool eligibility and storage affinity. The [catalog](../../src/catalog.rs) dispatches startup after commit so slow image preparation does not hold placement locks. A timeout after commit can leave a real reservation. Retry with the original key and body.

See [pool configuration](../scheduling.md) and [request failures](../implementation/README.md).

## Worker and isolation

![Architecture](../diagrams/isolation.svg)

The [engine](../../src/engine.rs) clears the child environment and invokes a specific gVisor `runsc` binary with `--platform=systrap`. Guest execution needs no KVM. With `--directfs=false` and `--gofer-network-namespace=new`, the filesystem proxy runs in a separate network namespace. A missing runtime fails the operation. Guest commands never fall back to a host shell.

Every worker [verifies the signed manifest](../distribution.md) and mounts a read-only root. dm-verity checks blocks as they are read. ComposeFS metadata maps paths and attributes to file contents. Templates in the same workspace scope or in the operator-managed `public` scope can reuse identical file contents in read-only EROFS packs. On main (unreleased), [volumes](../volumes.md) back `/home/user` and data mounts. Local XFS binds data to one worker. Shared JuiceFS mounts directly across eligible workers in a pool. Volumes, snapshots and checkpoints have separate storage and access rules.

## Serverless capacity and recovery

The scheduler reserves CPU and memory ceilings. The [worker](../../src/resize.rs) adjusts applied limits within those ceilings using pressure and utilization samples. Light sleep freezes execution in place and keeps the reservation. To release running capacity, complete a deep pause.

![Architecture](../diagrams/checkpoint.svg)

<details>
<summary>View sequence diagram</summary>

```mermaid
sequenceDiagram
    participant A as API
    participant W as Worker
    participant P as PostgreSQL
    participant D as Checkpoint storage
    A->>W: Pause
    W->>P: pausing
    W->>D: Capture private files, volume references and optional execution state
    W->>P: paused
    A->>P: Reacquire capacity on connect
    A->>W: Resume
    W->>D: Load and verify checkpoint
    alt Full
        W->>W: Restore guest execution
    else Filesystem
        W->>W: Start fresh processes on restored disk
    end
    W->>P: running on success
```

</details>

A [pause](../../src/lifecycle.rs) continues the same session on resume. A [named snapshot](../../src/storage.rs) can seed a **new** session. If that restore fails, the worker removes the incomplete branch and retains the source snapshot. Fork and named snapshots give each new sandbox a private copy of `/home/user` and drop its original volume mount. Mounts under `/mnt` still reference live volumes. Check a file, an interpreter variable and a volume write independently. Reopen external streams after restore.

For host loss, verify shared artifacts, keys and fencing before takeover. [Incremental storage](../incremental.md) reuses remote blocks while local archives remain complete. See [runtime modes](../implementation/runtime.md), [memory reclaim](../memory-reclaim.md) and [fleet recovery](../platform.md).

## Port access and egress

![Architecture](../diagrams/network.svg)

By default `--network=none` leaves only loopback. The worker can bridge an authorized port through guest exec pipes. This does not grant outbound access. For HTTP destinations the [proxy](../../src/outbound/proxy.rs) applies [policy](../../src/outbound/policy.rs). Transparent IPv4 uses `--network=sandbox` on configured workers, bypasses seed restore and excludes full memory checkpoints. Choose the [network mode](../networking.md) before designing the resume path.

## Credential injection at the proxy

An agent that can run shell commands can print its environment. Keep upstream credentials in the gateway policy instead. A client can send an unsigned request or a placeholder. The worker proxy builds the authenticated request on the host.

![Architecture](../diagrams/credentials.svg)

The [proxy](../../src/outbound/proxy.rs) checks the target against the request authority and removes hop-by-hop headers. A [destination rule](../../src/outbound/policy.rs) can replace a placeholder inside a header or overwrite the entire field. A rule for a specific port takes precedence over the host rule. Injecting a header does not grant network access.

A trusted destination matters. An upstream that echoes headers can return the secret to the guest. Use a scoped credential and verified HTTPS, and exclude debugging endpoints. See [network modes](../networking.md) for the difference between proxied and transparent traffic.

## Recovery after worker loss

The [recovery controller](../../src/recovery.rs) records a recovery point by pausing an eligible session, persisting its checkpoint and resuming it. A busy guest defers capture. A point records the generation, hashes and resource shape. The controller retains up to three points per session.

![Architecture](../diagrams/recovery.svg)

After 15 seconds without a worker heartbeat, the controller considers running sessions with saved points and no in-flight request. The scheduler arbitrates ownership before sending a connect job to the replacement. Both hosts need compatible runtime artifacts, shared storage and the same recovery key domain. The heartbeat threshold is only the start of detection. Placement, transfer and restore take additional time.

Writes after the selected point may be lost. The service does not replay an ambiguous command. Check external side effects before retrying. See [checkpoint storage](../incremental.md) and the [automatic takeover test](../../tests/auto-takeover.mjs).

## From a request to a dashboard

![Architecture](../diagrams/observability.svg)

The [exporter](../../src/exporter.rs) groups session records by state and requests by outcome. It reads timing fields from recorded request traces and computes the 95th percentile for each phase. Prometheus scrapes these series. Grafana displays the time history.

Compare `opensandbox_request_stage_ms` for `queue`, `startup`, `wake` and `execute`. Rising queue times point to placement or capacity pressure. Rising wake times warrant checking checkpoint transfer and restore. These percentiles can come from different requests, so adding them does not give end-to-end P95. Follow one request ID in the [diagnostics guide](../diagnostics.md) and check [alert delivery](../operations/README.md).
