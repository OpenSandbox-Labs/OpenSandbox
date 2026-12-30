# 核心 HTTP API

[参考手册](README.zh-CN.md) · [English](rest.md) · [OpenAPI 3.1](openapi.json)

[存储卷示例](../volumes.zh-CN.md)介绍主干未发布的工作盘保留和在 `/home/user` 挂载已有项目两种用法。

这 43 项操作覆盖 [Rust 核心路由](../../src/e2b.rs)。Connect 进程流和文件传输见 [SDK](../sdk.zh-CN.md)。扩展路由、控制台会话和管理接口不在此规范内。

## 运行一次短会话

将下方代码保存为 Bash 脚本运行。需要 curl、jq、已注册的执行节点，以及有 `read`、`lifecycle` 和 `execute` 权限且未绑定已有实例的工作区密钥。预期事件流包含 42，随后同一沙箱恢复到 running 状态。脚本退出时自动删除沙箱。请关闭命令跟踪以免泄露令牌。

```bash
set -euo pipefail
api=${E2B_API_URL:-http://127.0.0.1:18789}
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
control() {
  printf 'X-API-Key: %s\n' "$E2B_API_KEY" | curl -fsS -H @- -H 'Content-Type: application/json' "$@"
}
control "$api/capabilities" | jq '.sandbox.create'
box=$(control -d '{"templateID":"base","timeout":300}' "$api/sandboxes")
sid=$(jq -er '.sandboxID' <<<"$box")
trap 'control -X DELETE "$api/sandboxes/$sid"' EXIT
token=$(jq -er '.envdAccessToken' <<<"$box")
printf 'X-Access-Token: %s\n' "$token" | curl -fsSN -H @- -H "E2B-Sandbox-ID: $sid" \
  -H 'Content-Type: application/json' -d '{"language":"python","code":"print(6*7)"}' "$api/execute"
control -d '{"mode":"full"}' "$api/sandboxes/$sid/pause"
control -d '{"timeout":300}' "$api/sandboxes/$sid/connect" | jq '{sandboxID,state}'
```

## 请求约定

- 管控接口使用 `X-API-Key`。仅 capabilities、operations、sandboxes、snapshots、templates 这五组支持可选前缀 `/v2`。请求体为 JSON 对象。204 无响应体。
- 从表格中的 `GET /health` 开始，传入 `E2B-Sandbox-ID` 和 `X-Access-Token`。后者使用创建或连接时按权限签发的 `envdAccessToken`，查询详情不会签发令牌。除取消执行外，上下文接口也接受 `E2B-Traffic-Access-Token` 代替访问令牌。
- 同步创建返回 201。异步创建同时传入 `Prefer: respond-async` 和 1–128 字节的 `Idempotency-Key`。重试时保持键和请求体不变。按 202 响应的 Location 和 Retry-After 轮询，重放可能返回 200。状态为 succeeded 后再连接。等待中的创建可以取消。状态为 unknown 时先核实结果再重试。
- GET 参数放在查询串中。两个列表都把响应头 `x-next-token` 作为下一页的 `nextToken`，保持筛选条件不变。默认每页 100 条，沙箱最多 1000 条，快照最多 100 条。沙箱状态默认 `running,paused`。metadata 先按表单编码，再作为查询参数值传入。指标时间使用 Unix 秒，默认最近 6 小时，最多 14 天。
- 其余参数除 Prefer、Idempotency-Key 请求头外均为 JSON 字段。租期 timeout 为 1–604800 秒，创建默认 300 秒。暂停和快照支持 `full` 或 `filesystem`。仅暂停支持 `mode: "light"`，此时省略 `memory`。分叉的 `count` 默认为 1，范围为 1–20，需逐项检查结果。两个带 tag 的删除路径均删除快照。
- 执行代码最多 64 KiB，language 与 context_id 二选一。逐行读取 JSON 到流结束，HTTP 200 仍需检查错误事件。取消执行时把执行请求的 `x-request-id` 作为 execution_id。工作区指标返回 Prometheus 文本。

## 接口清单

| 方法与路径 | 用途 | 常用参数 | 成功状态 |
| --- | --- | --- | --- |
| `GET /capabilities` | 查询限制与调度能力 | — | 200 |
| `GET /operations/{operationID}` | 查询创建进度 | — | 200 |
| `DELETE /operations/{operationID}` | 取消等待中的创建 | — | 200/202 |
| `POST /sandboxes` | 创建沙箱 | Idempotency-Key, Prefer, templateID, timeout, metadata, cpuCount, memoryMB, diskSizeMB, poolID, keepWorkspace, volumeMounts, visibility, envVars, autoPause, autoResume, idleSeconds, lightSleepAfterSeconds, protectBackground, pausedRetentionSeconds | 200/201/202 |
| `GET /sandboxes` | 列出沙箱 | state, template, metadata, limit, nextToken | 200 |
| `GET /sandboxes/{sandboxID}` | 查询详情 | — | 200 |
| `PATCH /sandboxes/{sandboxID}` | 替换元数据 | metadata, expectedRevision | 200 |
| `DELETE /sandboxes/{sandboxID}` | 删除沙箱 | — | 204 |
| `POST /sandboxes/{sandboxID}/connect` | 连接 | timeout | 200 |
| `POST /sandboxes/{sandboxID}/resume` | 恢复 | timeout | 200 |
| `POST /sandboxes/{sandboxID}/pause` | 暂停 | mode, memory | 204 |
| `POST /sandboxes/{sandboxID}/timeout` | 续期 | timeout | 204 |
| `GET /sandboxes/{sandboxID}/metrics` | 读取采样数据 | start, end, range | 200 |
| `GET /sandboxes/{sandboxID}/lineage` | 查询沙箱与快照的派生关系 | — | 200 |
| `GET /sandboxes/{sandboxID}/activity` | 查询活动 | — | 200 |
| `GET /sandboxes/{sandboxID}/commands` | 查询进程 | — | 200 |
| `GET /sandboxes/{sandboxID}/commands/{pid}/logs` | 读取进程日志 | stdoutOffset, stderrOffset | 200 |
| `POST /sandboxes/{sandboxID}/volume-mounts` | 挂载或卸载卷 | name, path, readOnly, subPath, action, expectedRevision | 200 |
| `POST /sandboxes/{sandboxID}/fc-volume-mounts` | 追加命名卷 | namedVolumeMounts | 204 |
| `PATCH /sandboxes/{sandboxID}/resources` | 调整规格 | cpuCount, memoryMB, diskSizeMB | 200 |
| `GET /sandboxes/{sandboxID}/network` | 查询出网策略 | — | 200 |
| `PUT /sandboxes/{sandboxID}/network` | 替换出网策略 | allowOut, transparent | 200 |
| `POST /sandboxes/{sandboxID}/snapshots` | 创建快照 | name, mode, memory, retentionSeconds, metadata | 201 |
| `POST /sandboxes/{sandboxID}/fork` | 分叉并逐项检查结果 | Idempotency-Key, count, mode, memory, timeout | 201 |
| `GET /snapshots` | 列出快照 | sandboxID, name, nextToken, limit | 200 |
| `GET /snapshots/{tag}` | 查看快照 | — | 200 |
| `PATCH /snapshots/{tag}` | 修改快照 | retentionSeconds, metadata | 200 |
| `DELETE /snapshots/{tag}` | 删除快照 | — | 204 |
| `DELETE /templates/{tag}` | 删除快照 | — | 204 |
| `GET /ops` | 工作区概览 | — | 200 |
| `GET /metrics` | 工作区指标 | — | 200 |
| `GET /health` | 检查运行状态 | — | 200 |
| `POST /execute` | 流式执行代码 | language, context_id, seconds, code | 200 |
| `POST /contexts` | 创建上下文 | language, cwd | 201 |
| `GET /contexts` | 列出上下文 | — | 200 |
| `DELETE /contexts/{ctx}` | 删除上下文 | — | 204 |
| `POST /contexts/{ctx}/restart` | 重启上下文 | — | 204 |
| `POST /contexts/{ctx}/cancel` | 取消执行 | execution_id | 200 |
| `POST /filesystem.Filesystem/Stat` | 查询属性 | path, depth | 200 |
| `POST /filesystem.Filesystem/Remove` | 删除路径 | path, depth | 200 |
| `POST /filesystem.Filesystem/MakeDir` | 创建目录 | path, depth | 200 |
| `POST /filesystem.Filesystem/ListDir` | 列出目录 | path, depth | 200 |
| `POST /filesystem.Filesystem/Move` | 移动路径 | source, destination | 200 |

## 错误处理

记录 `x-request-id`。按 JSON 中的 `code` 和 `reason` 分支处理，展示 `message`，从可选的 `metric` 定位受限配额。

| HTTP | reason 示例 | 处理方式 |
| --- | --- | --- |
| 400 | invalid | 修正请求体或取值范围。 |
| 401 | unauthorized | 更新凭据。 |
| 403 | forbidden | 检查密钥权限。 |
| 404 | not_found | 检查工作区与资源可见性。 |
| 409 | conflict | 重新获取状态和版本。 |
| 429 | quota, team_quota | 释放账号或工作区额度。 |
| 503 | capacity, dependency, runtime, runtime_unavailable | 检查执行节点与依赖，退避后重试可安全重放的请求。 |
