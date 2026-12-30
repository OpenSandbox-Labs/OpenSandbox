# SDK connections and sandbox settings

[Configuration index](README.md) · [简体中文](sandbox.zh-CN.md) · [E2B manual](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/e2b.html)

## Connect to the gateway

In Bash, use a [workspace key](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/keys.html) with `read`, `lifecycle` and `execute` permissions. For remote access, use the HTTPS gateway origin without a console path or `/v2`. Port `18790` is internal to the Worker.

```bash
set +x
unset E2B_DEBUG
export OPENSANDBOX_URL=http://127.0.0.1:18789
curl -fsS "$OPENSANDBOX_URL/readyz"
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
```

Set both SDK URLs to the gateway above. Creation and renewal use `api_url` / `apiUrl`. Commands and files use `sandbox_url` / `sandboxUrl`. The `/readyz` check only confirms service readiness.

## Create a sandbox and run a command

Choose one example and run it in the same terminal. It prints `csv` and releases the sandbox.

- For Python, run `python -m pip install e2b==2.68.1` in a virtual environment. Save the example as `job.py` and run `python job.py`.
- For TypeScript, use Node.js 22.19+ and run `npm install e2b@2.55.0`. Save the example as `job.mts` and run `node job.mts`.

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

- **Template**. The `e2b` package defaults to `base`. The Code Interpreter SDK defaults to `code-interpreter-v1`. Pass the ID of another ready template as the first argument to switch.
- **Variables and labels**. The `envs` in `create` override matching template variables, with a limit of 32 after merging. The `envs` in `commands.run` apply to that command only. Use up to 16 string pairs in `metadata` for filtering. Keep the workspace key out of both fields.

## Set timeouts and expiry behavior

| What to change | E2B Python (seconds) | E2B TypeScript (milliseconds) |
| --- | --- | --- |
| Wait for a single control request | `request_timeout=30` | `requestTimeoutMs: 30_000` |
| Lease on creation or reconnect | `timeout=300` | `timeoutMs: 300_000` |
| One `commands.run` call | `timeout=15` | `timeoutMs: 15_000` |
| Reset the lease from now | `box.set_timeout(600)` | `await box.setTimeout(600_000)` |

The server defaults to a 300-second lease on creation and accepts 1–604800 seconds. After renewal, check `box.get_info().end_at` or `(await box.getInfo()).endAt`. A longer lease leaves the idle timer unchanged.

- **Keep work between turns**. Keep the example’s `pause` and auto-resume settings. Save `box.sandbox_id` / `box.sandboxId` and replace `kill()` in `finally` with `pause()`. Next turn, resume with `Sandbox.connect(sid, **opts)` / `await Sandbox.connect(sid, opts)`. Release after the last turn. [Test pause and resume](../guides/serverless.md)
- **Delete on expiry**. Set `on_timeout` / `onTimeout` to `"kill"` and omit the auto-resume field. Expiry deletes the sandbox and its default private volume. See [retention settings](../volumes.md).

## Override resources and idle policy for one sandbox

The `base` template provides 1 vCPU, 256 MiB of memory and a 64 MiB working disk. Other templates supply their own defaults. E2B Python 2.68.1 accepts `cpu_count=2, memory_mb=512` in `create`. For sizing in E2B TypeScript 2.55.0 or for disk and idle settings in either language, use the [native SDK](../../sdk/README.md) or [HTTP API](../reference/rest.md).

Run `python -m pip install opensandbox-labs` first. Native `create` takes a lease in seconds and `run` takes a timeout in milliseconds. This example prints the ID and working directory, then releases the sandbox.

```python
from opensandbox import Client

with Client().create("base", 300, cpuCount=2, memoryMB=512, diskSizeMB=128,
                     lightSleepAfterSeconds=30, idleSeconds=90) as box:
    print(box.id, box.run(["pwd"], timeout_ms=15_000)["stdout"].decode().strip())
```

In native TypeScript, use `await client.create("base", 300, { memoryMB: 512, idleSeconds: 90 })`. Both native SDKs keep the HTTP field names. These server defaults apply to new sandboxes created from templates.

| Setting | Default | How to adjust it |
| --- | --- | --- |
| `cpuCount`, `memoryMB`, `diskSizeMB` | From template | CPU 0.25–16 cores in steps of 0.25, memory 128–32768 MiB, working disk 16–204800 MiB. |
| `autoPause`, `autoResume` | Both `true` | Pause on idle or expiry. Allow requests to wake the sandbox. |
| `lightSleepAfterSeconds`, `idleSeconds` | 0, 60 seconds | 0 disables light sleep. Otherwise set light sleep below the full pause threshold. |
| `pausedRetentionSeconds` | 86400 seconds | Keep the sandbox for 1–604800 seconds after pause. A nonzero `maxLifetimeSeconds` sets a hard deadline across pauses and renewals. |

Check effective values with `GET /sandboxes/{id}` before releasing the sandbox.

## Troubleshooting

- **Creation failed**. Check time units and idle threshold order for 400, the key for 401, permissions for 403 and the quota in `metric` for 429.
- **Creation succeeded but commands failed**. Check `sandbox_url` / `sandboxUrl` and the `execute` permission. After a request timeout, check sandbox state before retrying. [More error handling](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/errors.html)
