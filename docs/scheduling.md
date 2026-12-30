# Pools, shards and scheduling across API replicas

[Home](../README.md) · [Documentation](README.md) · [简体中文](scheduling.zh-CN.md)

Administrators can group independent gVisor workers in one pool. Inspect node status and pool connectivity in the operations console or use these endpoints with an administrator session.

| Operation | Endpoint | Parameters |
| --- | --- | --- |
| Create pool | POST /admin/api/pools | `{"name":"Build pool","kind":"gvisor"}` |
| Read revision | GET /admin/api/pools | Read the node's `revision`, `limits` and `mode` |
| Assign and configure | PATCH /admin/api/nodes/{node} | `{"revision":3,"reason":"Join build pool","pool":"<pool ID>","limits":{"shard":1,"reservePercent":20}}` |
| Probe | POST /admin/api/pools/{pool}/check | `{}` |
| Select pool | POST /sandboxes | Use tenant credentials with `{"poolID":"<pool ID>","timeout":300}` |
| Drain | POST /admin/api/nodes/{node}/drain | `{"revision":4,"confirm":"<node ID>","reason":"Maintenance"}` |
| Resume admissions | PATCH /admin/api/nodes/{node} | `{"revision":5,"mode":"ready","reason":"Maintenance complete"}` |

Replace example revisions with current values. Pool changes and limits require internal administrator access. Nodes with instances, volumes or snapshots cannot change pools. Drain stops admissions before pausing idle instances. Retry busy instances including those with background jobs. Review paused, skipped and failed IDs before taking a node offline.

## How placement works

![Architecture](./diagrams/placement.svg)

1. PostgreSQL checks account and workspace quotas. With an explicit `poolID`, every API replica reads current membership from PostgreSQL. A newly joined worker is eligible immediately, even before the next index refresh. A full pool cannot borrow capacity from another pool. Otherwise any available authorized pool is eligible. The instance records the selected pool. A local volume pins the worker. A shared volume restricts placement to workers with JuiceFS in its pool. Snapshot and local artifact affinity still apply.
2. Nodes under normal memory pressure take priority. Within each pressure level, the scheduler ranks shards. The node shard is an integer from 0 to 255, default 0. PostgreSQL hashes the workspace ID, pool and region with the shard number as a seed. All API replicas rank higher scores first. Failure, lock contention or insufficient capacity can shift placement to another eligible shard. Authorization and quotas enforce tenant isolation.
3. Within a shard, the scheduler first prefers a ready cache entry for this template build. Fresh [image distribution](distribution.md) reports let it rank workers by the share of the image cached locally, hot data, same-zone supply and queue depth. It credits reusable packs only within the target manifest’s scope. It then considers running instances of the same build in this workspace and local image availability. Pack by descending active instance count with node ID as the final tiebreaker. Reclaiming nodes skip the active count preference. This leaves idle nodes available for draining. Existing processes stay in place.
4. reservePercent reserves 0–90% for growth and recovery, default 0. Creation and prewarming apply the remaining fraction to each pool-adjusted CPU, memory and disk capacity. Wake and live expansion can use reserves. Concurrent slots, free physical memory and storage checks still apply independently.
5. Accounts schedule concurrently. Account row locks serialize total quota changes. The first pass skips locked candidates, waiting and rechecking only when alternatives fail. Rolling back a savepoint releases an unsuitable candidate's lock. The selected node remains locked until the instance and admission record commit together. Locks are released before guest startup. All API replicas share database state.

## Failure boundaries and verification

Paused instances normally resume on their original node. After worker loss, an explicit connect can move an eligible paused instance with a complete remote checkpoint. Automatic wake requires a full checkpoint and an eligible request. A separate [recovery controller](architecture/README.md#recovery-after-worker-loss) can recover a running session from a retained recovery point. Changes since that point can be lost.

In both cases the old heartbeat must expire and the old worker’s PostgreSQL ownership lock must be released. The replacement must share the pool and recovery key domain. Local volume mounts, snapshot sources, subtask inputs and node-local application mounts can prevent a move. An image cache hit does not remove these restrictions. The service never replays writes with unknown results.

Prepare debug binaries, gVisor images, PostgreSQL and Redis on a Linux test host. Run from the repository root. Each group uses a separate test namespace.

```bash
bash tests/fleet.sh scheduling
bash tests/fleet.sh
# After configuring shared S3 artifact storage and images
bash tests/fleet.sh failover
```

The first group starts an API replica before the second worker joins the pool, then checks packing, reserves, shard changes, drain fallback, cross-account concurrency and dual-replica idempotency. The second checks pool authorization, in-flight operations and maintenance. The third distinguishes heartbeat loss from ownership termination with SIGSTOP and SIGKILL. These single-host process tests cannot establish cross-host performance or production capacity.

## Configure pool overcommit

Create or edit a gVisor pool in the administrator console. Submit all three multipliers together. CPU accepts 1–16 and memory and disk accept 1–4. Fractions are supported and defaults are 1. The example requires an administrator session.

```http
PATCH /admin/api/pools/pool-local
Content-Type: application/json

{"overcommit":{"cpu":2,"memory":1.25,"disk":1.5},"reason":"Adjust batch pool capacity"}
```

For a node with 8 cores, 32 GiB RAM and 200 GiB disk, these settings permit commitments of 16 cores, 40 GiB and 300 GiB. Reserving 20% leaves 12.8 cores, 32 GiB and 240 GiB for new admissions. Slots and tenant quotas stay unchanged. Lowering ratios preserves sessions and blocks excess admissions until capacity returns. Explicit poolID restricts placement to that pool.

Physical capacity stays fixed. Separate workloads with correlated peaks. Start at 1× and monitor memory pressure, free disk and allocation levels before gradually increasing ratios. Avoid synchronous bursts that could exhaust the host.

Configured ratios are ceilings. CPU, memory and disk headroom respond separately to local pressure. The scheduler favors occupied healthy workers and stops packing a worker when it enters reclamation. See [Memory pressure and stateful migration](pressure-management.md).
