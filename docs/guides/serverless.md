# Pause between agent turns

[Guides](README.md) · [简体中文](serverless.zh-CN.md)

[Prepare the client](README.md) first. Use the bundled clients to save progress, pause, then recover using only the sandbox ID and workspace credentials. Save as turn.py or turn.mts in the repository root.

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

Expect an rl- ID and **step=2**. The example immediately resumes and deletes the sandbox. In a real workflow persist the ID with the task before pausing and defer deletion until the last turn.

## POST /sandboxes defaults for new sessions

| Field | Default | Effect |
|---|---|---|
| timeout | 300 s | Lease, 1–604800 s |
| autoPause | true | Pause on lease expiry |
| idleSeconds | 60 s | Deep pause threshold, 1–604800 s |
| lightSleepAfterSeconds | 0 | Disabled. If enabled keep below idleSeconds |
| pausedRetentionSeconds | 86400 s | Paused retention, 1–604800 s |

Light sleep freezes processes on the worker. Full pause uses a checkpoint. Filesystem-only recovery loses process memory. This example verifies files only. Run node tests/quickstart.mjs after [E2B setup](e2b.md) to check JavaScript state as well. If reconnect fails, check workspace, retention and deletion history before creating a replacement. A 400 on creation can mean the two idle thresholds are reversed.
