# Session runtime

[Documentation](../README.md) · [Architecture](README.md) · [简体中文](runtime.zh-CN.md)

An agent can spend seconds compiling, minutes waiting for a tool and hours waiting for a human. Decide separately how much capacity to reserve, when to stop consuming compute and which state must survive a pause.

## From a template to a running process

| Path | What the worker reuses | What remains to do |
| --- | --- | --- |
| Image preheat | A prepared image root. A `lazy` mount can still have missing blocks. | Prepare a private work disk and start the guest. Image preheat reserves no running instance. |
| Seed restore | A compatible blank runtime checkpoint | Initialize the new session. This checkpoint contains no prior tenant work. |
| Warm pool | A matching, unclaimed instance held for a template build | Claim it under the scheduler's reservation rules. Idle instances consume capacity until claimed or expired. |
| Cold start | The selected read-only image, resolved by digest | Configure the OCI Runtime Bundle for gVisor, mount the work disk, start the runtime and wait for readiness. |

The [scheduler](../../src/scheduler.rs) handles warm claims before normal placement. The [engine](../../src/engine.rs) selects a [seed](../../src/engine/seed.rs) only when eligible. Transparent networking takes the cold path. The worker starts gVisor with `--platform=systrap`. It checks guest readiness before handing the instance to the caller. A running worker alone does not prove that a particular template can start.

On supported images, the [Worker](../../src/engine/first.rs) sends small requests over the anonymous pipes that runsc supplies at launch. An unprivileged [Guest thread](../../guest/src/kernel.rs) reads one frame at a time. Commands get separate standard streams and cannot inherit the channel across exec. Independent sandboxes run in parallel. A busy or absent channel can fall back to a separate exec before sending. After a send, a timeout closes the channel and leaves the command outcome unknown. [Diagnostics](../diagnostics.md) explains how to verify the result before retrying.

A cold start can still find a fully cached image. [Image loading](../lazy.md) determines how the worker gets the read-only root. [File sharing](distribution.md) reuses identical contents within a sharing scope. The agent’s changes under `/home/user`, mounted volumes and [session checkpoints](../incremental.md) follow separate storage paths. Warming an image does not prepare a snapshot or restore a process.

See [template builds](../templates.md) and [warm pool policy](../../src/prewarm.rs).

## What a pause preserves

![Architecture](../diagrams/checkpoint.svg)

Read `GET /sandboxes/{sandboxID}` using an authorized workspace API key. Inspect the mode alongside the state. The following fields describe the HTTP response. See the [SDK matrix](../../protocol-support.json) before relying on an SDK to expose extension fields.

| Response | Runtime and storage | Resume behavior |
| --- | --- | --- |
| `state=running`, `sleepMode=light` | The process is frozen in place. Memory, mounts and capacity remain assigned. No durable checkpoint is created. | Thaw the same runtime on the same worker. |
| `state=paused`, `pauseMode=full` | A checkpoint captures guest execution state and the work disk. Running capacity is released. | Reacquire capacity and restore the saved process state. Reconnect external streams. |
| `state=paused`, `pauseMode=filesystem` | Only the work disk is saved. Interpreter variables and running processes are lost. | Explicitly connect to start a new runtime with the saved files. Auto-resume is disabled. |

Resuming the same sandbox after a full pause remounts the original volumes, including any at `/home/user`. Later writes survive.

The following example shows selected fields of an HTTP create request.

```json
{
  "timeout": 1800,
  "autoPause": true,
  "lightSleepAfterSeconds": 60,
  "idleSeconds": 300,
  "autoResume": true,
  "pausedRetentionSeconds": 86400
}
```

For an idle session with no protected activity, the worker can freeze after one minute and checkpoint after five minutes **from the last activity**. The second timer does not restart on freeze. Zero disables the light stage. The light threshold must be below the idle threshold. Active streams, busy code and protected background tasks can defer idle suspension. They do not override the lease or maximum lifetime. Paused retention starts at successful pause.

The [light-sleep handler](../../src/shallow.rs) waits for runsc to complete the transition and confirms the process group is populated. Retries and recovery also query the runtime state. [Deep pause](../../src/lifecycle.rs) closes streams, records `pausing`, captures state and persists the checkpoint before marking the instance paused. The full path reserves temporary space for two copies of measured memory plus used work disk and 96 MiB. The disk-only path omits the memory term. Transparent networking does not support a full memory checkpoint.

The Linux amd64 Worker archive includes a [small adapter](../../deploy/gvisor-control/main.go) built with gVisor’s Go container library. One private pipe per Worker carries only a pause or resume operation and a full sandbox ID. The library reloads the container from runsc’s state directory for every call, including after a restore. The [Rust Worker](../../src/engine/freezer.rs) keeps the instance lock and makes all lifecycle decisions.

If the adapter is missing, busy or has exited, new operations use the runsc CLI. If the reply is lost after dispatch, the Worker reconciles the actual state before retrying. Set `OPENSANDBOX_RUNSC_CONTROL=0` and restart the Worker to force the CLI. To build the adapter from source, run `bash deploy/build-control.sh` with Go 1.26.3 or later before starting the Worker.

## Fork from a running session

The [snapshot handler](../../src/storage.rs) briefly freezes an ordinary running sandbox, saves memory with `runsc checkpoint --leave-running` and seals both memory and the contents of `/home/user` before thawing the parent. The freeze stops writers in the source sandbox only. The parent keeps its processes and generation. Browser, desktop and proxy sessions keep the existing pause and restore path, subject to their snapshot restrictions. Transparent networking cannot capture memory.

The [Worker](../../src/checkpoint/remote.rs) transfers the two encrypted parts concurrently when artifact storage is enabled. It uploads the manifest last. On a cache miss it verifies the manifest first and installs the replacement only after both parts pass their digest checks. A disk-only restore needs just the work archive. With `OPENSANDBOX_INCREMENTAL=1`, each part retains its own block index.

Branches can pin immutable encrypted files locally with hard links. Overlapping restores of the same snapshot on a Worker share one verified, decrypted checkpoint for read-only use by runsc. The last reader drops the temporary directory. Each branch authenticates and unpacks the private work disk separately. Branches have independent memory. Fork and named snapshots give each new sandbox a private copy of `/home/user` and drop its original volume mount. Mounts under `/mnt` still reference live volumes. See [volume semantics](../volumes.md). The default Python context launches its interpreter on first execution, so command-only sessions avoid checkpointing an unused interpreter. For timings see [diagnostics](../diagnostics.md).

## Local resource decisions

![Architecture](../diagrams/scaling.svg)

The [reservation](../../src/model.rs) accounts for the configured CPU and memory ceilings. [Scaling](../../src/resize.rs) runs on the worker. Usage accounting follows the applied shape. The worker skips scaling during light sleep and in-flight operations.

| Signal | Default action |
| --- | --- |
| CPU or memory PSI | Read cgroup v2 `some avg10`. At 5% CPU stalls or 1% memory stalls, raise only the affected resource to its reserved ceiling. Without PSI the utilization path still works. |
| Utilization | A CPU reading of at least 75% or a memory reading of at least 70% doubles that resource up to its ceiling. |
| Low demand | After a 12-second hold, three consecutive readings at or below 30% allow a reduction toward half, bounded by the minimum and safety checks. Samples must match the current shape and fall within the last 15 seconds since the last change. |

For example, a session at 1 of 4 reserved CPUs can move to 2 on a high utilization sample, or directly to 4 on CPU pressure. Memory has its own signal. See [cold page reclamation](../memory-reclaim.md) for how the worker can return memory without lowering the hard limit.

## Recovery checks

1. Check the session's current state, owner, pool and mode. If an earlier operation has an uncertain result, inspect the workspace before repeating a write.
2. On connection the scheduler checks capacity again. The worker prepares mounts, resolves the image and fetches the checkpoint when required. A missing volume, incompatible image or damaged checkpoint can prevent restoration. The failed attempt retains the recovery point.
3. Verify work-disk contents and an interpreter variable separately. Reopen streams and verify the mounted volume independently. A successful read of a file alone cannot prove memory restoration.
4. For host loss, verify shared artifacts, recovery keys, pool eligibility and fencing. See [fleet recovery](../platform.md) and [checkpoint storage](../incremental.md). A local freeze offers no host-failure protection.

Run the following from an installed, disposable Linux checkout with its test dependencies. The tests create isolated sessions and intentionally change their runtime state.

```bash
sudo bash tests/accept.sh shallow
sudo bash tests/accept.sh snapshot
sudo bash tests/accept.sh local-elastic
```

The [sleep tests](../../tests/shallow.mjs) compare the public API with the runtime, [snapshot tests](../../tests/snapshot.mjs) check restoration, and [scaling tests](../../tests/local-elastic.mjs) exercise resource changes. For failures, start with the [troubleshooting guide](../troubleshooting/README.md).
