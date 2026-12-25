# 在两轮任务之间暂停沙箱

[操作指南](README.zh-CN.md) · [English](serverless.md)

先[准备客户端](README.zh-CN.md)。用仓库自带客户端写入进度、暂停，再凭沙箱 ID 和工作区凭据恢复。保存到仓库根目录的 turn.py 或 turn.mts。

::: code-group

```python [Python]
from opensandbox import Client

client = Client()
with client.create("base", 300, idleSeconds=90) as box:
    box.write("progress.txt", b"step=2")
    sid = box.id
    print(sid)
    box.pause()
    resumed = client.resume(sid)
    print(resumed.read("progress.txt").decode())
```



```ts [TypeScript]
import { Client } from "./sdk/typescript/index.mts"

const client = new Client()
const box = await client.create("base", 300, { idleSeconds: 90 })
try {
  await box.write("progress.txt", Buffer.from("step=2"))
  console.log(box.id)
  await box.pause()
  const resumed = await client.resume(box.id)
  console.log((await resumed.read("progress.txt")).toString())
} finally {
  await box.destroy()
}
```

:::

::: code-group

```bash [Python]
PYTHONPATH=sdk/python python3 turn.py
```



```bash [TypeScript]
npx --yes tsx turn.mts
```

:::

应看到 rl- 开头的 ID 和 **step=2**。示例立即恢复并释放沙箱。真实任务应在暂停前把 ID 存入任务记录，最后一轮再释放。

## POST /sandboxes 新会话默认值

| 字段 | 默认值 | 作用 |
|---|---|---|
| timeout | 300 s | 租期，1–604800 秒 |
| autoPause | true | 租期到期暂停 |
| idleSeconds | 60 s | 深度暂停阈值，1–604800 秒 |
| lightSleepAfterSeconds | 0 | 关闭。启用时必须小于 idleSeconds |
| pausedRetentionSeconds | 86400 s | 暂停保留期，1–604800 秒 |

浅休眠在工作节点上冻结进程，完整暂停依赖检查点，只盘恢复会丢失进程内存。此例只验证文件。按 [E2B 指南](e2b.zh-CN.md) 安装 Node 依赖后执行 node tests/quickstart.mjs 可额外验证 JavaScript 变量。重连失败先核对工作区、保留期和删除记录，再决定是否重建。创建报 400 时检查两个空闲阈值的顺序。
