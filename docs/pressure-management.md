# Node memory pressure management

[Home](../README.md) · [Documentation](README.md) · [简体中文](pressure-management.zh-CN.md)

Use this procedure when a pool stops accepting work or an idle sandbox changes nodes. **Stateful migration pauses execution.** The worker saves memory and the work disk, then the new owner restores them under the same sandbox ID. Clients can see an interruption. Check session state before retrying an operation whose result is unknown.

## Configure a pool

1. In the administrator console, open the resource pool, record its current policy and inspect each node's pressure stage and available memory. Only a root administrator can change the policy. Operations staff can inspect it. Tenant pool listings omit policy, node details and cross-workspace event IDs.
2. Edit memory pressure protection. Start with `observe` to inspect signals before enabling automatic actions. **New policies default to `auto`**. For an existing pool, the following is an example request within an authenticated administrator session. Substitute your pool ID.

```http
PATCH /admin/api/pools/pool-local
Content-Type: application/json
X-OpenSandbox-Session: <admin-session>

{
  "reason": "Observe memory pressure before enabling migration",
  "pressurePolicy": {
    "mode": "observe",
    "triggerPercent": 85,
    "stopPercent": 75,
    "maxConcurrent": 1,
    "cooldownSeconds": 300,
    "pauseOnNoTarget": true
  }
}
```

3. Read back `GET /admin/api/pools` and verify the pool's `pressurePolicy`. After checking destination eligibility below, PATCH with a reason and `"pressurePolicy":{"mode":"auto"}`. Partial updates preserve other fields. To stop new automatic actions, switch back to `observe` and check any transfers already underway. Restore the saved policy after the exercise.

| Field | Default | Operational meaning |
| --- | --- | --- |
| `mode` | `auto` | `auto` acts and records stage changes. `observe` records pressure transitions and alerts without automatic relief. `off` suppresses these stage events and alerts as well. All three retain sampling and admission safety checks. |
| `triggerPercent` | 85 | Integer 70–90. Forecasts can trigger migration earlier. At 90%, pause takes precedence. |
| `stopPercent` | 75 | Integer ≥ 50 and strictly below trigger. The migration latch clears below this value once no trigger or forecast remains. |
| `maxConcurrent` | 1 | Integer 1–16. Each source worker limits its own concurrent relief tasks. One fresh reading starts at most one task. |
| `cooldownSeconds` | 300 | Integer 0–86400. Prevents repeat migration after success. At 90% usage, an eligible idle session can still pause during cooldown. |
| `pauseOnNoTarget` | `true` | Allows a full pause when migration finds no destination. Requires session auto-pause. Setting false does not disable the separate critical pause stage. |

## Interpret the node reading

Inspect `nodes[].health.memoryPressure` in the pool response. The worker samples roughly every two seconds. It combines host `MemAvailable` and memory PSI with its cgroup v2 hierarchy, including finite `memory.high` and `memory.max` limits. A sandbox's own limit alone does not trigger node evacuation. `usedPercent` is the highest utilization across boundaries. `totalBytes` and `availableBytes` are separate minima and may describe different boundaries. Use the reported percentage directly.

Read the table from top to bottom. The first match wins. A stage describes a decision, not a completed operation. In `auto`, eligible cold file pages can be [reclaimed](memory-reclaim.md) even on fixed-size instances under pressure. At `stop`, `migrate`, `pause` and `emergency`, unclaimed warm slots can also be discarded.

| Stage | Signal | Admission and automatic action |
| --- | --- | --- |
| `emergency` | New OOM or OOM-kill event, usage ≥ 95%, or forecast time shorter than migration P95 | Stop new load. Do not start another pressure checkpoint. Reduce incoming demand and add capacity. |
| `pause` | Usage ≥ 90% | Stop new load. Fully pause eligible idle sessions with auto-pause enabled. |
| `migrate` | Trigger reached, forecast active or migration latch retained | Stop new load. Try a compatible destination, then apply the no-target policy if none qualifies. |
| `stop` | New cgroup max event, PSI full ≥ 2%, PSI some ≥ 10%, or usage ≥ 80% | Stop new load without initiating session transfers. |
| `reclaim` | New cgroup high event, PSI some ≥ 5%, or usage ≥ 70% | Ordinary placement may continue with at most half the configured memory overcommit above 1×, tapering to zero excess at 80%. No inbound migration. |
| `normal` | No higher condition | Ordinary placement and inbound migration remain subject to capacity and quota checks. |

`psiSome10` and `psiFull10` are ten-second PSI averages. `eventDelta` contains counter increases. `growthBytesPerSec` uses the slower of two consecutive declines in headroom above a 5% reserve. Without sustained decline, `secondsToReserve` is null. At usage ≥ 70%, a forecast fires when this time is at most `migrationP95Seconds + 6`. P95 uses up to 100 recent successful source migrations. The 15-second fallback is a planning assumption. Neither value measures client downtime.

## Distinguish an instance limit from node pressure

At 90% of its memory hard limit an elastic sandbox can grow within its authorized range. Stale readings, an emergency or insufficient physical headroom prevent growth. Fixed limits, exhausted ranges or persistent pressure without growth trigger `sandbox_memory_limit`. The alert clears when the instance stops or a newer sample drops below 80%. Moving the same hard limit to another host cannot fix an undersized sandbox.

`headroomBytes` is the minimum across the host and all ancestor cgroups after reserving 5% at each boundary. `snapshotReserveBytes` budgets a sealed copy per small instance and staging space for up to 16 simultaneous captures. Larger instances and incoming reservations keep peak estimates. Capture rechecks actual free disk space.

## Check a transfer

- Check that both workers are ready in the same ready pool, with distinct nonempty `hostId` hashes, the same recovery key domain and matching `restoreProfile` (CPU flags, runtime version and runsc binary). Configure [shared artifacts and recovery keys](platform.md), remotely available images and a common bucket. Two worker processes on one host do not qualify.
- A destination needs fresh `normal` pressure, capacity after reservations and successful tenant admission. Cached images and more free memory are preferred. The source considers running sessions idle for at least three seconds and rechecks activity under lock. Active streams, jobs, in-flight calls, resizing, trial or warm sessions, local volume mounts, local inputs and subtask bindings can prevent selection. Auto-pause controls fallback and critical pauses independently of migration eligibility.
- A 180-second destination reservation precedes the shared-object probe and image preparation. The source rechecks activity and ownership before pausing. The destination verifies the encrypted checkpoint, rechecks admission and commits ownership before restoring. Only signed internal worker operations can perform this handoff. Check the new owner, generation, running state and application data after reconnecting.

## Diagnose incidents

| Symptom | Checks and response |
| --- | --- |
| Capacity appears free but placement fails | Compare `observedAt`, heartbeat, `stage`, `migrating` and node `blockedBy`. The latch can persist below trigger. New-format samples marked `unknown`, older than 15 seconds or more than two seconds ahead block admission. Check clock synchronization, cgroup and PSI access for `sampling_failed`, or PostgreSQL and pool policy for `policy_unavailable`. Legacy workers without the field retain ordinary checks but cannot receive automatic migration. |
| `node_memory_pressure` without a transfer | Inspect mode, candidate activity and cooldown. Transfer decisions require a fresh source reading within eight seconds, a current lease and a repeated actionable stage. The first transition can alert before any transfer. Check target identity, recovery compatibility and available capacity. `no_target` means a fallback pause. A busy source may have no safe candidate. |
| `pressure_transfer_failed` or a timeout | Inspect the latest owner, generation, checkpoint and reservation. Check worker connectivity, bucket access and image availability. The source attempts recovery only while it still owns the session and wake admission succeeds. A session can remain paused. Restore capacity and reconnect through the API before expiry. Never start both copies or replay an uncertain write. |

Node details expose the ten latest `pressureEvents`. Match `sid`, `action`, `result`, `reason`, `target` and `durationMs`. A `pressure` event records a stage. Check `migrate` or `pause` with result `ok` for completion. The 24-hour `reclaimedBytes` sum covers all recorded events. Cache reclaim uses the signed drop in cgroup memory. Successful transfers estimate source release from private bytes after the source empties. This excludes destination cost. Missing values are unknown. `sharedBytes` estimates shared mappings separately. `remaining` accounts for commitments and inbound reservations. `estimatedSlots` assumes 0.25 CPU, 128 MiB memory and 16 MiB disk per instance. It cannot guarantee an admission.

## Reproduce on an isolated test host

Use a disposable Linux gVisor host with an initialized `.state`, the debug build, test dependencies, running PostgreSQL and Redis, and Docker Compose. Run from the repository root. These tests alter test database behavior. Never point them at production.

```sh
bash tests/accept.sh pool-pressure
bash tests/accept.sh pressure-admission
bash tests/accept.sh pressure-guard
bash tests/accept.sh sandbox-memory-limit
bash tests/registry-minio.sh pressure
PRESSURE_ROUNDS=2 bash tests/registry-minio.sh pressure-live
```

The first four checks cover permissions, admission, single-node protection and instance limits. `pressure` runs two real Workers with MinIO on one host. Injected readings and a simulated second host identity exercise failed reservations, interrupted manifest uploads, transaction rollback, failed restore after handoff, concurrent writes or deletion, policy changes, cooldown and fallback pause. `pressure-live` simulates only the second host identity and allocates anonymous memory in temporary cgroups, first in observation mode and then with automatic actions. Limits on other processes remain unchanged.

For two hosts, prepare the [physical drill inputs](../tests/release/README.md) and matching image cache. Run `PRESSURE_ROUNDS=10 bash tests/physical-takeover.sh pressure` on the isolated target. Both host identities are real. The test pool sets cooldown to zero for repeated transfers in both directions. Each round verifies the sandbox ID, Python counter, workspace checksum and usage intervals and reports the source memory drop, destination peak and interval between successful probes. The separate `bash tests/physical-takeover.sh` test requires external confirmation of power changes and checks recovery after loss of a host. Ordinary pressure migration needs no power operations.
