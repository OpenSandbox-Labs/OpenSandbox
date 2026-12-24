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
