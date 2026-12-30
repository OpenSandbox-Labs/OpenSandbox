## 使用 E2B SDK 管理沙箱

首次使用可直接[创建第一个沙箱](#sdk)。示例导入 `opts` 时，先按第一步保存配置。

### 步骤一：配置 SDK

在本机[设置 `OPENSANDBOX_URL` 和 `E2B_API_KEY`](#prepare)。密钥需有元数据、生命周期、文件和执行权限。

在项目目录用 Node.js 22 或 Python 3.12 安装依赖。已安装可跳过。

```bash
npm install --save-exact e2b@2.55.0 @e2b/code-interpreter@2.8.3
```

将配置与脚本保存在同一目录。`opts` 让所有请求走同一网关，密钥只从环境变量读取。

| 语言 | 保存为 | 后续脚本如何引用 |
| --- | --- | --- |
| Node.js | `e2b.mjs` | `import { opts } from './e2b.mjs'` |
| Python | `sandbox_config.py` | `from sandbox_config import opts` |

```js
const { OPENSANDBOX_URL: url, E2B_API_KEY: apiKey } = process.env
if (!url || !apiKey) throw new Error('请配置 OPENSANDBOX_URL 和 E2B_API_KEY')
export const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 240_000 }
```

### 步骤二：执行任务并恢复会话

保存为 `session.mjs`，运行 `node session.mjs`。Python 则保存为 `session.py`，运行 `python session.py`。

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'

const box = await Sandbox.create('base', { ...opts, timeoutMs: 300_000 })
const id = box.sandboxId
try {
  await box.files.write('/home/user/items.txt', 'apple\npear\n')
  const result = await box.commands.run('wc -l < /home/user/items.txt')
  console.log('条目数', result.stdout.trim())
  await box.setTimeout(600_000)
  console.log('到期时间', (await box.getInfo()).endAt.toISOString())
  await box.pause()
  console.log('暂停后', (await Sandbox.getInfo(id, opts)).state)
  const next = await Sandbox.connect(id, { ...opts, timeoutMs: 300_000 })
  const text = await next.files.read('/home/user/items.txt')
  console.log('恢复后', next.sandboxId === id, text.trim().split('\n').join(','))
} finally {
  await Sandbox.kill(id, opts)
}
```

先看到 2 条记录和暂停状态。`恢复后 true apple,pear`（Python 为 `Restored True apple,pear`）表示原沙箱和文件都已恢复。

`finally` 自动释放实例。[多轮任务](#resume)请保存沙箱 ID，结束后再 `kill`。

### 步骤三：查询和连接已有实例

上一步已释放沙箱。列表没有输出表示无可见的运行实例，可先[创建并保留一个沙箱](#new)。

| 运行顺序 | Node.js | Python |
| --- | --- | --- |
| 列表脚本 | `list.mjs` → `node list.mjs` | `list.py` → `python list.py` |
| 连接脚本 | `connect.mjs` → `node connect.mjs` | `connect.py` → `python connect.py` |

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const pages = Sandbox.list({ ...opts, query: { state: ['running'] }, limit: 20 })
while (pages.hasNext) {
  for (const item of await pages.nextItems()) console.log(item.sandboxId, item.state)
}
```

从列表或控制台 **沙箱实例** 复制 ID。执行 `export SANDBOX_ID='目标ID'` 后运行连接脚本。

> 连接可能唤醒已暂停的实例。只查状态用 `Sandbox.getInfo(id, opts)` 或 Python 的 `Sandbox.get_info(id, **opts)`。

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const id = process.env.SANDBOX_ID
if (!id) throw new Error('请设置 SANDBOX_ID')
const box = await Sandbox.connect(id, opts)
console.log('已连接', box.sandboxId, (await box.commands.run('pwd')).stdout.trim())
```

成功时输出 ID 和工作目录，实例继续运行。取回文件后[释放沙箱](#delete)。

### 按任务查找 SDK 方法

| 任务 | JavaScript 方法 |
| --- | --- |
| [创建、查询、续租](#create) | `Sandbox.create`、`Sandbox.list`、`box.setTimeout` |
| [暂停、唤醒](#pause)、[释放](#delete) | `box.pause`、`Sandbox.connect`、`box.kill` |
| [后台命令和终端](#commands) | `box.commands.run`、`box.commands.connect`、`box.pty.create` |
| [读写文件](#files) | `box.files.write`、`box.files.read`、`box.files.list` |
| [执行代码](#code) | 用 `@e2b/code-interpreter` 的 `Sandbox` 调用 `box.runCode` |
| [复用快照](#snapshot) | `box.createSnapshot`、`Sandbox.create` |
| [监控](#monitor) | `box.getMetrics` |
| [预览应用](#preview) | `box.getHost` 只生成地址，仍需授权 |

[SDK 参数](https://docs.e2b.dev/sdk-reference/js-sdk/v2.0.0/sandbox) · [兼容范围](#compat) · [成员、配额等扩展接口](#setup)
