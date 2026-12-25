# 用 E2B 执行任务

[操作指南](README.zh-CN.md) · [English](e2b.md)

先[准备客户端](README.zh-CN.md)。任选一段保存到仓库根目录的 job.py 或 job.mts，执行对应命令。

::: code-group

```python [Python]
import os
from e2b_code_interpreter import Sandbox

url = os.environ["OPENSANDBOX_URL"]
box = Sandbox.create("code-interpreter-v1", timeout=120,
                     api_key=os.environ["E2B_API_KEY"],
                     api_url=url, sandbox_url=url)
try:
    box.files.write("items.txt", "120\n80\n60\n")
    box.commands.run("wc -l < items.txt > count.txt", timeout=15)
    print("count=" + box.files.read("count.txt").strip())
finally:
    box.kill()
```



```ts [TypeScript]
import { Sandbox } from "@e2b/code-interpreter"

const url = process.env.OPENSANDBOX_URL!
const box = await Sandbox.create("code-interpreter-v1", {
  apiKey: process.env.E2B_API_KEY, apiUrl: url, sandboxUrl: url,
  timeoutMs: 120_000,
})
try {
  await box.files.write("items.txt", "120\n80\n60\n")
  await box.commands.run("wc -l < items.txt > count.txt", { timeoutMs: 15_000 })
  console.log("count=" + (await box.files.read("count.txt")).trim())
} finally {
  await box.kill()
}
```

:::

::: code-group

```bash [Python]
python3 -m venv .venv
.venv/bin/python -m pip install e2b-code-interpreter==2.11.16 e2b==2.68.1
.venv/bin/python job.py
```



```bash [TypeScript]
npm ci --prefix tests --ignore-scripts
cp job.mts tests/job.mts
npx --yes tsx tests/job.mts
```

:::

应看到 **count=3**。命令失败也会执行删除。其他产物请在 kill() 前下载。

## 地址与超时

| Python / TypeScript | 示例值 | 省略时 |
|---|---|---|
| api_url / apiUrl | OPENSANDBOX_URL | 由 SDK 决定，建议显式指定 |
| sandbox_url / sandboxUrl | OPENSANDBOX_URL | SDK 推导数据面地址 |
| create timeout / timeoutMs | 120 s / 120000 ms | HTTP 请求未传时服务端默认 300 秒 |
| run timeout / timeoutMs | 15 s / 15000 ms | 取决于 SDK 版本 |

创建成功但读文件失败时，检查数据面地址和文件权限。401 先检查工作区密钥。发布检查通过 tests/release/guide-sdk.mjs 运行两种 SDK 示例。多轮任务见[暂停与恢复](serverless.zh-CN.md)。
