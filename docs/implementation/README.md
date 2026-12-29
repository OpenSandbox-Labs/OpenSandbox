# How a sandbox request runs

[Documentation](../README.md) · [简体中文](README.zh-CN.md) · [Session runtime](runtime.md) · [How read-only files are shared](distribution.md)

An agent can create a sandbox through one API replica and use it through another. Both replicas look up the same session in PostgreSQL. The worker that owns the session runs the guest and holds its local files. Replacing an API replica therefore has a different recovery cost from replacing a worker.

## Follow a create request

![Architecture](../diagrams/routing.svg)

The scheduler runs inside the service. The diagram shows logical responsibilities. The [single-host install](../quickstart.md) places the API and worker on one Linux host. gVisor avoids a KVM dependency. A deployment with separate API replicas needs shared credentials and a configured private route to each worker.

1. The [gateway](../../src/gateway.rs) authenticates the caller and dispatches `POST /sandboxes` to the [E2B adapter](../../src/e2b.rs). A qualified snapshot name resolves within the caller's workspace. The [catalog](../../src/catalog.rs) resolves the requested configuration before allocation.
2. The [scheduler](../../src/scheduler.rs) checks for a previous create, validates placement constraints and can claim a matching prewarmed sandbox. On a cold start it reserves capacity, writes an active `starting` session and records the `scheduled` event in one transaction.
3. After commit, the catalog sends a `start` job to the selected [worker](../../src/worker.rs). This keeps guest startup outside database locks. A committed reservation can consequently exist before a usable guest does. The adapter adds access tokens to a successful response.
4. For subsequent jobs, the API resolves the team and sandbox ID to a worker and its current instance. The adapter also handles envd Connect JSON and Code Interpreter NDJSON. Check [protocol coverage](../../protocol-support.json) for individual methods and [session runtime](runtime.md) for execution and recovery.

### Where template files come from

The [worker](../../src/builds/image.rs) prepares the selected runtime image by digest. A standard deployment uses the image’s own OCI layout. With [signed v2 distribution](../distribution.md) enabled, two templates in one sharing scope can use the same [read-only file contents](distribution.md) even under different names. The worker mounts the session’s writable work disk separately. An image cache hit can speed up a start, but recovery still needs the session’s own data.

## State and concurrency

| Owner | What it holds | Operational consequence |
| --- | --- | --- |
| [PostgreSQL](../../src/schema.sql) | Accounts, teams, session assignments, resource reservations, node heartbeats and events | Replicas coordinate writes through transactions. Database availability affects routing as well as creation. |
| [Redis](../../src/auth.rs) | Short-lived state such as single-use credentials and [file watch history](../../src/filetools/watch.rs) | Losing this state can interrupt an interaction. Redis does not choose the session owner. |
| [Worker](../../src/worker.rs) and [storage](../../src/storage.rs) | Live execution, workspace bytes and node-local artifacts | The scheduler respects volume and snapshot affinity. A metadata row alone cannot reconstruct local bytes on another node. |

**Capacity.** The [reservation path](../../src/scheduler.rs) locks the account, reads allocations and locks candidate node rows when placing work. Account and workspace [limits](../../src/quota.rs) govern admission even when different replicas race for the last slot. This serializes competing reservations for a busy account. CPU, memory and disk reservations describe committed capacity. Command concurrency has [separate limits](../../src/placement.rs).

**Duplicate creates.** Supply an `Idempotency-Key` of 1–128 bytes and reuse the same JSON body. A transaction advisory lock serializes the team and key pair. The fingerprint ignores object key order and preserves array order. A changed body conflicts. A matching record triggers fresh permission checks and reuses the session without sending another start. The synchronous retry waits up to 30 seconds while starting, returns details for running or paused sessions and reports a conflict for other states.

## When a response is missing

| Observation | What to do |
| --- | --- |
| Create timed out after allocation | Retry with the original key and body. A new key can allocate another sandbox. Use the request ID to correlate events. |
| Worker was offline before dispatch | The [job router](../../src/worker.rs) can attempt takeover for `connect` and `call`. It requires a heartbeat within 15 seconds and since PostgreSQL started to treat a node as online. Recovery depends on available state. |
| Connection broke during a write | The worker may already have applied it. The router does not replay the write automatically. Inspect the target file or operation outcome before retrying. |
| API responds but execution is unavailable | Compare `/controlz` with `/readyz`. The [HA exercise](../ha.md) runs without workers and tests API and database failover separately from [worker takeover](../../tests/worker-takeover.sh). |

For placement constraints see [scheduling](../scheduling.md). For a running system start with [diagnostics](../diagnostics.md).
