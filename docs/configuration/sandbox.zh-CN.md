# SDK 连接与沙箱配置

[配置索引](README.zh-CN.md) · [English](sandbox.md) · [E2B 操作手册](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/e2b.html)

## 连接网关

在 Bash 中设置[工作区密钥](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/keys.html)，示例需要 `read`、`lifecycle` 和 `execute` 权限。远程连接用 HTTPS 网关地址，省略控制台路径和 `/v2`。`18790` 是 Worker 内网端口。

```bash
set +x
unset E2B_DEBUG
export OPENSANDBOX_URL=http://127.0.0.1:18789
curl -fsS "$OPENSANDBOX_URL/readyz"
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
```

创建和续租用 `api_url` / `apiUrl`，命令和文件用 `sandbox_url` / `sandboxUrl`。两组参数都显式传入上面的网关地址。`/readyz` 只检查服务是否就绪。

## 创建沙箱并运行命令

任选一种，在同一终端运行。预期输出 `csv`，随后释放实例。

- Python 在虚拟环境中执行 `python -m pip install e2b==2.68.1`，保存为 `job.py` 后运行 `python job.py`。
- TypeScript 使用 Node.js 22.19+，执行 `npm install e2b@2.55.0`，保存为 `job.mts` 后运行 `node job.mts`。

::: code-group

```python [Python]
import os
from e2b import Sandbox

url = os.environ["OPENSANDBOX_URL"]
opts = dict(api_key=os.environ["E2B_API_KEY"], api_url=url, sandbox_url=url,
            request_timeout=30)
box = Sandbox.create("base", **opts, timeout=300, metadata={"task": "report"},
                     envs={"REPORT_FORMAT": "csv"},
                     lifecycle={"on_timeout": "pause", "auto_resume": True})
try:
    result = box.commands.run('echo "$REPORT_FORMAT"', cwd="/home/user", timeout=15)
    print(result.stdout.strip())
finally:
    box.kill()
```

```ts [TypeScript]
import { Sandbox } from "e2b"

const url = process.env.OPENSANDBOX_URL
if (!url) throw new Error("Set OPENSANDBOX_URL")
const opts = { apiKey: process.env.E2B_API_KEY, apiUrl: url, sandboxUrl: url,
               requestTimeoutMs: 30_000 }
const box = await Sandbox.create("base", {
  ...opts, timeoutMs: 300_000, metadata: { task: "report" },
  envs: { REPORT_FORMAT: "csv" },
  lifecycle: { onTimeout: "pause", autoResume: true }
})
try {
  const result = await box.commands.run('echo "$REPORT_FORMAT"', {
    cwd: "/home/user", timeoutMs: 15_000
  })
  console.log(result.stdout.trim())
} finally {
  await box.kill()
}
```

:::

- **模板**。`e2b` 默认用 `base`，代码解释器 SDK 默认用 `code-interpreter-v1`。将首个参数换成已就绪的模板 ID 即可切换。
- **变量和标签**。`create` 的 `envs` 覆盖模板同名变量，合并后最多 32 个。`commands.run` 的 `envs` 只影响本次命令。`metadata` 最多 16 对字符串，供查询筛选。两处都不要放工作区密钥。

## 调整超时与到期行为

| 想调整什么 | E2B Python（秒） | E2B TypeScript（毫秒） |
| --- | --- | --- |
| 单次管理请求等待时间 | `request_timeout=30` | `requestTimeoutMs: 30_000` |
| 创建或重连后的租期 | `timeout=300` | `timeoutMs: 300_000` |
| 单条 `commands.run` 命令时限 | `timeout=15` | `timeoutMs: 15_000` |
| 从现在起重新设置租期 | `box.set_timeout(600)` | `await box.setTimeout(600_000)` |

创建时服务端默认租期 300 秒，允许 1–604800 秒。续租后用 `box.get_info().end_at` 或 `(await box.getInfo()).endAt` 核对。延长租期不会推迟空闲暂停。

- **跨轮保留**。沿用示例的 `pause` 和自动唤醒设置。将 `finally` 中的 `kill()` 换为 `pause()`，先记下 `box.sandbox_id` / `box.sandboxId`。下轮用 `Sandbox.connect(sid, **opts)` / `await Sandbox.connect(sid, opts)` 恢复，最后一轮再释放。[验证暂停与恢复](../guides/serverless.zh-CN.md)
- **到期删除**。将 `on_timeout` / `onTimeout` 改为 `"kill"` 并移除自动唤醒字段。到期后默认私有卷随实例删除。保留方式见[存储卷](../volumes.zh-CN.md)。

## 覆盖单个实例的规格和空闲策略

`base` 默认 1 vCPU、256 MiB 内存、64 MiB 工作盘。其他模板沿用各自规格。E2B Python 2.68.1 的 `create` 可传 `cpu_count=2, memory_mb=512`。E2B TypeScript 2.55.0 调整规格，或任一语言设置工作盘和空闲策略，请用[原生 SDK](../../sdk/README.zh-CN.md) 或 [HTTP API](../reference/rest.zh-CN.md)。

安装 `python -m pip install opensandbox-labs` 后运行下例。原生 `create` 的租期用秒，`run` 的时限用毫秒。输出沙箱 ID 和工作目录后自动释放。

```python
from opensandbox import Client

with Client().create("base", 300, cpuCount=2, memoryMB=512, diskSizeMB=128,
                     lightSleepAfterSeconds=30, idleSeconds=90) as box:
    print(box.id, box.run(["pwd"], timeout_ms=15_000)["stdout"].decode().strip())
```

原生 TypeScript 用 `await client.create("base", 300, { memoryMB: 512, idleSeconds: 90 })`。两种原生 SDK 都保留 HTTP 字段名。以下是从模板新建时的服务端默认值。

| 配置 | 默认值 | 怎么调 |
| --- | --- | --- |
| `cpuCount`、`memoryMB`、`diskSizeMB` | 继承模板 | CPU 为 0.25–16 核，步长 0.25。内存 128–32768 MiB，工作盘 16–204800 MiB。 |
| `autoPause`、`autoResume` | 均为 `true` | 前者控制空闲或到期暂停，后者允许请求唤醒。 |
| `lightSleepAfterSeconds`、`idleSeconds` | 0、60 秒 | 0 关闭浅休眠。启用时浅休眠阈值要小于完整暂停阈值。 |
| `pausedRetentionSeconds` | 86400 秒 | 从暂停起保留 1–604800 秒。`maxLifetimeSeconds` 非零时，续租和暂停均不能延后强制释放。 |

实例释放前用 `GET /sandboxes/{id}` 核对生效值。

## 快速排查

- **创建失败**。400 检查超时单位和空闲阈值顺序，401 检查密钥，403 检查权限，429 看 `metric` 指向的配额。
- **创建成功但命令失败**。检查 `sandbox_url` / `sandboxUrl` 和 `execute` 权限。请求超时后先查实例状态，再决定是否重试。[更多错误处理](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/errors.html)
