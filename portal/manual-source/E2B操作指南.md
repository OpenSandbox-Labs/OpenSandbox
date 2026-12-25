## 使用 E2B SDK 管理沙箱

通过官方 JavaScript / TypeScript 或 Python SDK，您可以从应用内创建沙箱、运行工具、保存任务进度并在下一轮恢复。下面的程序只依赖 `e2b`，无需登录控制台会话或编写 HTTP 请求。

### 步骤一：配置 SDK

请按[准备工作区和访问凭证](#prepare)设置 `OPENSANDBOX_URL` 和 `E2B_API_KEY`。本例使用 Node.js 22 或 Python 3.12，密钥需要查看元数据、管理生命周期、读写文件和执行命令权限。在项目目录执行以下命令。

```bash
npm install --save-exact e2b@2.55.0 @e2b/code-interpreter@2.8.3
```

将连接配置保存为 `e2b.mjs`（Node.js）或 `sandbox_config.py`（Python）。后续章节通过该文件复用连接参数。该文件只保存连接参数。每段代码都从官方包导入 `Sandbox`。管理请求和沙箱内的命令、文件请求都要发往您的 OpenSandbox 网关。

```js
const { OPENSANDBOX_URL: url, E2B_API_KEY: apiKey } = process.env
if (!url || !apiKey) throw new Error('请配置 OPENSANDBOX_URL 和 E2B_API_KEY')
export const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 240_000 }
```

### 步骤二：执行任务并恢复会话

将以下内容保存为同一目录下的 `session.mjs`，运行 `node session.mjs`。使用 Python 时，保存为 `session.py` 并运行 `python session.py`。示例使用一个临时实例，结束后自动释放。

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

输出包含 `条目数 2`、`暂停后 paused` 和 `恢复后 true apple,pear`。实际应用中，请将实例 ID 与任务关联保存，仅在任务结束后调用 `kill`。需要保留解释器中的变量时，请参见[多轮任务](#resume)。

### 步骤三：查询和连接已有实例

将以下代码保存为 `list.mjs`，运行 `node list.mjs`。使用 Python 时，保存为 `list.py` 并运行 `python list.py`。上一步创建的实例已释放。如果没有其他运行中的实例，列表为空。

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const pages = Sandbox.list({ ...opts, query: { state: ['running'] }, limit: 20 })
while (pages.hasNext) {
  for (const item of await pages.nextItems()) console.log(item.sandboxId, item.state)
}
```

后续章节中，若代码引用 `process.env.SANDBOX_ID`，请先设置 `export SANDBOX_ID=实际实例ID`。将以下代码保存为 `connect.mjs`，运行 `node connect.mjs`。使用 Python 时，保存为 `connect.py` 并运行 `python connect.py`。连接可能唤醒已暂停的实例，只查看状态时使用 `Sandbox.getInfo(id, opts)`。

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const id = process.env.SANDBOX_ID
if (!id) throw new Error('请设置 SANDBOX_ID')
const box = await Sandbox.connect(id, opts)
console.log('已连接', box.sandboxId, (await box.commands.run('pwd')).stdout.trim())
```

此脚本保留实例供下一轮使用。请在任务结束并取回文件后[释放沙箱](#delete)。

### 按任务查找 SDK 方法

如需查看参数类型和返回值，可参见 [E2B JavaScript / TypeScript SDK 参考](https://docs.e2b.dev/sdk-reference/js-sdk/v2.0.0/sandbox)。OpenSandbox 支持的参数范围请参见 [E2B 兼容说明](#compat)。

| 任务 | 官方 SDK 方法 | 操作说明 |
| --- | --- | --- |
| 创建、查询、续租 | `Sandbox.create`、`Sandbox.list`、`box.setTimeout` | [创建沙箱](#create) |
| 暂停、唤醒、释放 | `box.pause`、`Sandbox.connect`、`box.kill` | [暂停与恢复](#pause) · [释放](#delete) |
| 后台任务和终端 | `box.commands.run`、`box.commands.connect`、`box.pty.create` | [命令](#commands) |
| 上传、下载、列目录 | `box.files.write`、`box.files.read`、`box.files.list` | [文件](#files) |
| 连续执行代码 | 从 `@e2b/code-interpreter` 导入 `Sandbox` 后调用 `box.runCode` | [代码解释器](#code) |
| 保存和复用环境 | `box.createSnapshot`、`Sandbox.create` | [快照](#snapshot) |
| 查看资源用量 | `box.getMetrics` | [监控](#monitor) |
| 连接应用 | `box.getHost` 仅生成地址，需另行授权 | [预览](#preview) |

工作区邀请、配额审批、资源变配策略等管理操作没有对应的 E2B 方法。各操作页说明配置后能通过 SDK 完成的步骤。需要自动化管理时，再查阅 [OpenSandbox 扩展接口](#setup)。
