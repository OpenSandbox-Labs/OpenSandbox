# Core HTTP API · v1.2

[Reference](README.md) · [简体中文](rest.zh-CN.md) · [OpenAPI 3.1](openapi.json)

These 42 operations cover the core [Rust dispatcher](../../src/e2b.rs). Use the [SDK](../sdk.md) for Connect process streams and file transfers. Extension routes, console sessions and administrator endpoints are outside this specification.

## Run a short session

Run the block as a Bash script with curl, jq, an enrolled worker and a workspace key with lifecycle and execution access. Expect a stream containing 42, then the same ID in running state. The exit trap deletes the sandbox. Keep shell tracing off.

```bash
set -euo pipefail
api=${E2B_API_URL:-http://127.0.0.1:18789}
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
control() { curl -fsS -H "X-API-Key: $E2B_API_KEY" -H 'Content-Type: application/json' "$@"; }
control "$api/capabilities" | jq '.sandbox.create'
box=$(control -d '{"templateID":"base","timeout":300}' "$api/sandboxes")
sid=$(jq -er '.sandboxID' <<<"$box")
trap 'control -X DELETE "$api/sandboxes/$sid"' EXIT
token=$(jq -er '.envdAccessToken' <<<"$box")
curl -fsSN -H "E2B-Sandbox-ID: $sid" -H "X-Access-Token: $token" \
  -H 'Content-Type: application/json' -d '{"language":"python","code":"print(6*7)"}' "$api/execute"
control -d '{"mode":"full"}' "$api/sandboxes/$sid/pause"
control -d '{"timeout":300}' "$api/sandboxes/$sid/connect" | jq '{sandboxID,state}'
```

## Request conventions

- Use `X-API-Key` for control calls. Only the capabilities, operations, sandboxes, snapshots and templates families accept the optional `/v2` prefix. Send JSON objects. A 204 has no body.
- From `GET /health` onward in the table, send `E2B-Sandbox-ID` and `X-Access-Token` using the scoped `envdAccessToken` from creation or connection. Reading details does not issue credentials. Context calls except cancellation also accept `E2B-Traffic-Access-Token` in place of the access token.
- Synchronous creation returns 201. For asynchronous creation send `Prefer: respond-async` and a 1–128 byte `Idempotency-Key`. Keep the key and payload unchanged on retry. Follow the 202 Location and Retry-After headers. Replay can return 200. Poll until succeeded, then connect. A pending request can be cancelled. Check the result before retrying an unknown outcome.
- GET inputs are query parameters. For both lists, pass the response header `x-next-token` as `nextToken` with unchanged filters. Limit defaults to 100, maximum 1000 sandboxes or 100 snapshots. Sandbox state defaults to `running,paused`. Encode metadata as form data inside the query value. Metrics use Unix seconds, a default six-hour range and a 14-day maximum.
- Other inputs are JSON fields except Prefer and Idempotency-Key headers. Lease timeout is 1–604800 seconds, default 300 on creation. Use full or filesystem mode for pause and snapshot. Fork returns 1–8 individual outcomes. Inspect each for errors. Both deletion paths with a tag target a snapshot.
- Execution accepts up to 64 KiB of code and either language or context_id. Read newline-delimited JSON until EOF and inspect error events even on HTTP 200. For cancellation use the execution request’s `x-request-id` as execution_id. Workspace metrics return Prometheus text.

## Operations

| Method and path | Purpose | Common inputs | Success |
| --- | --- | --- | --- |
| `GET /capabilities` | Discover limits and placement | — | 200 |
| `GET /operations/{operationID}` | Poll creation | — | 200 |
| `DELETE /operations/{operationID}` | Cancel pending creation | — | 200/202 |
| `POST /sandboxes` | Create sandbox | Idempotency-Key, Prefer, templateID, timeout, metadata, cpuCount, memoryMB, diskSizeMB, visibility, envVars, autoPause, idleSeconds, protectBackground, pausedRetentionSeconds | 200/201/202 |
| `GET /sandboxes` | List sandboxes | state, template, metadata, limit, nextToken | 200 |
| `GET /sandboxes/{sandboxID}` | Inspect sandbox | — | 200 |
| `PATCH /sandboxes/{sandboxID}` | Replace metadata | metadata, expectedRevision | 200 |
| `DELETE /sandboxes/{sandboxID}` | Delete sandbox | — | 204 |
| `POST /sandboxes/{sandboxID}/connect` | Connect | timeout | 200 |
| `POST /sandboxes/{sandboxID}/resume` | Resume | timeout | 200 |
| `POST /sandboxes/{sandboxID}/pause` | Pause | mode, memory | 204 |
| `POST /sandboxes/{sandboxID}/timeout` | Renew lease | timeout | 204 |
| `GET /sandboxes/{sandboxID}/metrics` | Read samples | start, end, range | 200 |
| `GET /sandboxes/{sandboxID}/lineage` | Read sandbox and snapshot ancestry | — | 200 |
| `GET /sandboxes/{sandboxID}/activity` | Inspect activity | — | 200 |
| `GET /sandboxes/{sandboxID}/commands` | Inspect processes | — | 200 |
| `GET /sandboxes/{sandboxID}/commands/{pid}/logs` | Read process logs | stdoutOffset, stderrOffset | 200 |
| `POST /sandboxes/{sandboxID}/volume-mounts` | Attach or detach a volume | name, path, readOnly, action, expectedRevision | 200 |
| `POST /sandboxes/{sandboxID}/fc-volume-mounts` | Append named volumes | namedVolumeMounts | 204 |
| `PATCH /sandboxes/{sandboxID}/resources` | Resize sandbox | cpuCount, memoryMB, diskSizeMB | 200 |
| `GET /sandboxes/{sandboxID}/network` | Inspect egress | — | 200 |
| `PUT /sandboxes/{sandboxID}/network` | Replace egress policy | allowOut, transparent | 200 |
| `POST /sandboxes/{sandboxID}/snapshots` | Save snapshot | name, mode, memory, retentionSeconds, metadata | 201 |
| `POST /sandboxes/{sandboxID}/fork` | Fork and inspect each result | Idempotency-Key, count, mode, memory, timeout | 201 |
| `GET /snapshots` | List snapshots | sandboxID, name, nextToken, limit | 200 |
| `GET /snapshots/{tag}` | Inspect snapshot | — | 200 |
| `PATCH /snapshots/{tag}` | Edit snapshot | retentionSeconds, metadata | 200 |
| `DELETE /snapshots/{tag}` | Delete snapshot | — | 204 |
| `DELETE /templates/{tag}` | Delete snapshot | — | 204 |
| `GET /ops` | Workspace summary | — | 200 |
| `GET /metrics` | Workspace metrics | — | 200 |
| `GET /health` | Check running guest | — | 200 |
| `POST /execute` | Stream code events | language, context_id, seconds, code | 200 |
| `POST /contexts` | Create context | language, cwd | 201 |
| `GET /contexts` | List contexts | — | 200 |
| `DELETE /contexts/{ctx}` | Remove context | — | 204 |
| `POST /contexts/{ctx}/restart` | Restart context | — | 204 |
| `POST /contexts/{ctx}/cancel` | Cancel execution | execution_id | 200 |
| `POST /filesystem.Filesystem/Stat` | Stat | path, depth | 200 |
| `POST /filesystem.Filesystem/Remove` | Remove | path, depth | 200 |
| `POST /filesystem.Filesystem/MakeDir` | MakeDir | path, depth | 200 |
| `POST /filesystem.Filesystem/ListDir` | ListDir | path, depth | 200 |
| `POST /filesystem.Filesystem/Move` | Move | source, destination | 200 |

## Errors

Record `x-request-id`. Branch on JSON `code` and `reason`. Display `message` and inspect optional `metric` for the constrained quota.

| HTTP | Example reason | Action |
| --- | --- | --- |
| 400 | invalid | Correct the payload or range. |
| 401 | unauthorized | Refresh the credential. |
| 403 | forbidden | Check key permissions. |
| 404 | not_found | Verify workspace and resource visibility. |
| 409 | conflict | Re-read state and revision. |
| 429 | quota, team_quota | Free capacity at account or workspace level. |
| 503 | capacity, dependency, runtime, runtime_unavailable | Check workers and dependencies. Back off before retrying safe calls. |
