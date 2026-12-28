# Live sandbox diagnostics

[Home](../README.md) · [Documentation](README.md) · [简体中文](diagnostics.zh-CN.md)

Set `OPENSANDBOX_URL`, `E2B_API_KEY` and the target ID in `SID`. Run from the repository root. Restricted keys need read and execute access to the sandbox because listing processes uses command-query permissions.

```sh
cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin opensandboxctl
client/target/debug/opensandboxctl diagnostics "$SID"
client/target/debug/opensandboxctl diagnostics "$SID" --count 10 --interval 2
```

The default is one sample. Continuous mode emits one JSON object per line and waits the specified number of seconds after each sample. Request errors stop collection and print the request ID to stderr. Diagnostics never connect, renew or execute.

| Field under data | Interpretation |
| --- | --- |
| state, sleepMode | Processes and resources are null during pause or light sleep. Sampling leaves the sandbox asleep. |
| processes | Runtime-managed processes by PID, with state, exit code, PTY and output bytes. Arguments, environment variables and log contents are omitted. |
| resources | Latest CPU percentage, cores, memory and work disk usage and capacity within 15 seconds. Capacities are in bytes. Check timestamp for freshness. Null if unavailable. |
| network | Mode, limits, cumulative upload and download bytes, queued milliseconds and last 20 outbound events from GET /sandboxes/{sid}/network. |

Sequential reads can observe different states. Proxy counters include submitted payloads even after cancellation and expire after seven idle days. Do not use them for billing. Rates are bytes per second, with zero or null for unlimited. Isolated and transparent modes report null proxy counters.

After building, run `node tests/diagnostics.mjs` in an initialized disposable environment. Use `node tests/network-meter.mjs` for proxy traffic and throttling.

## Inspect a single startup

Open the sandbox list and select an instance name. **Startup stages** shows the measurements for that instance. Image boots show a prewarm pool miss and claimed instances show a hit. Snapshot restores are labeled separately. Viewing the measurements leaves sleeping instances asleep.

In `GET /sandboxes/{sid}`, `startup.stagesMs` records image preparation (including local verification or retrieval), volume mounting, environment setup and runtime startup in milliseconds. The last stage covers readiness and initialization on a prewarm hit or snapshot retrieval and restore on a snapshot boot. The four values sum to `workerMs`. Instance lock wait (`queueMs`) and advance preparation of an empty instance (`prewarmMs`) are measured separately. Scheduling, network round trips and the first command are outside these stages. Older instances display only available measurements.

Run `bash tests/accept.sh startup-web` on an isolated Linux host to compare the Chinese and English views with the API in Chrome.

## From creation to first output

For short commands, check `sandbox.create.firstCommand` in `GET /capabilities` before using this native extension to synchronous `POST /sandboxes`. Older servers can ignore unknown fields. Official E2B SDKs keep the two-step create and execute flow.

```json
{
  "templateID": "base",
  "firstCommand": {"cmd": "/bin/echo", "args": ["ready"], "timeoutMs": 3000}
}
```

The key needs lifecycle and execute access. Arguments pass directly to the executable without a shell. The timeout covers guest execution and accepts 1–30000 ms, defaulting to 30000 ms. Asynchronous creation and idempotency keys are unsupported for this operation. Avoid automatic retries after a disconnect when a command has side effects.

HTTP 201 confirms creation. Keep the sandbox ID, check `firstCommand.error`, then inspect `exitCode`, `exitCause` and `truncated`. Decode `stdout` and `stderr` as Base64. Release the sandbox when finished even if the command failed.

Administrators can look up the request ID. Control-plane `firstCommand` includes the Worker call. Worker `execute` includes `prepare` and the guest round trip `guestRpc`. Persistence is timed separately as `commit`. Avoid double counting nested spans. Run `SAMPLES=20 bash tests/accept.sh inline-startup` on a disposable Linux installation to measure client request through verified output separately from the E2B path.

### Guest connections and Fork

After Worker takeover, a checkpoint may contain a Guest whose pipe reader already exited. On restore, a read-only probe waits up to one second for a reply over the new pipe. If that fails, readiness can still be verified via `runsc exec`. The probe never sends a user command. To isolate light sleep latency, compare the [control adapter](implementation/runtime.md) with `OPENSANDBOX_RUNSC_CONTROL=0` in the Worker environment.

On supported images an unprivileged thread in the Guest’s PID 1 handles the channel. The statically linked Guest starts the Python and JavaScript interpreter process only when needed. The Worker uses the anonymous pipes supplied by runsc for the readiness probe, then reuses them for commands, process status, code execution and small file requests in that sandbox. Light sleep retains the pipes. On full restore, runsc connects fresh pipes to the restored process. Each engine keeps up to 128 pairs and accepts serialized requests up to 4,096 bytes. If capacity is full, a pipe is busy or a request is larger, the Worker uses a separate `runsc exec`. This also covers older images, browsers, trial builds, transparent networking and running instances inherited after a Worker restart. Set `OPENSANDBOX_COMMAND_PRECONNECT=0` on the Worker to compare the two paths.

A disconnect after sending can leave a command's outcome unknown. Check the event log and any output files before retrying. The Worker discards that pipe and never replays a submitted command. On a disposable host, run `bash tests/accept.sh first-command` to check command delivery, concurrent calls, suspension and Worker restart. The Linux integration test `guest_stdio_survives_lifecycle` also freezes a sandbox after a write to check that losing a reply never duplicates the write.

Fresh Fork responses expose three durations in `Server-Timing`. **capture** measures the shared snapshot, **restore** measures elapsed time for the entire batch and **finalize** covers cleanup and response assembly. A replay of a completed idempotent request has no new measurements. Look at `summary.fork.serverMs` in the [benchmark](benchmarks.md) and compare with the SDK time through the first verified result.
