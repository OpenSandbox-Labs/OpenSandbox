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

### Guest preconnection and Fork

After a normal local create the Worker can start an unprivileged Guest client for one small command (up to 4096 serialized bytes). Each engine keeps at most 16 pending clients for two seconds. Browser and custom client configurations stay on the ordinary path. Set `OPENSANDBOX_COMMAND_PRECONNECT=0` on the Worker to disable this optimization. Once delivery begins a transport error never triggers automatic replay.

Fresh Fork responses expose `Server-Timing` for checkpoint capture, batch restore and finalization. On filesystems with hard links the Worker pins immutable encrypted files during local restore. Branches can then restore independently without holding the storage lock for the whole batch. Each branch receives its own writable files and memory. Older or unsupported layouts retain the locked restore path.
