# Run a job with E2B

[Guides](README.md) · [简体中文](e2b.zh-CN.md)

[Prepare the client](README.md) first. Save one example as job.py or job.mts in the repository root. Run only the matching commands.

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

Expect **count=3**. Both examples delete the sandbox even if the command fails. Download any other output before kill().

## Connection and timeouts

| Python / TypeScript | Example | If omitted |
|---|---|---|
| api_url / apiUrl | OPENSANDBOX_URL | SDK endpoint resolution, set explicitly |
| sandbox_url / sandboxUrl | OPENSANDBOX_URL | SDK computes the data endpoint |
| create timeout / timeoutMs | 120 s / 120000 ms | HTTP API defaults to 300 s if absent on the wire |
| run timeout / timeoutMs | 15 s / 15000 ms | SDK version dependent |

If creation works but file reads fail, check the data endpoint and file scope. For 401 check the workspace key. The release checks run both SDK examples with tests/release/guide-sdk.mjs. For longer workflows see [pause and resume](serverless.md).
