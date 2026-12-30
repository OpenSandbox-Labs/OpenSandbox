## Manage sandboxes with the E2B SDK

New here? [Run your first sandbox](#sdk). For examples that import `opts`, complete step 1.

### Step 1. Configure the SDK

[Set `OPENSANDBOX_URL` and `E2B_API_KEY` locally](#prepare). The key needs metadata, lifecycle, file and execution permissions.

Install the packages once in your project directory with Node.js 22 or Python 3.12.

```bash
npm install --save-exact e2b@2.55.0 @e2b/code-interpreter@2.8.3
```

Keep the configuration and scripts in one directory. `opts` uses one gateway for all requests and reads the key from the environment.

| Language | Save as | Import in later scripts |
| --- | --- | --- |
| Node.js | `e2b.mjs` | `import { opts } from './e2b.mjs'` |
| Python | `sandbox_config.py` | `from sandbox_config import opts` |

```js
const { OPENSANDBOX_URL: url, E2B_API_KEY: apiKey } = process.env
if (!url || !apiKey) throw new Error('Set OPENSANDBOX_URL and E2B_API_KEY')
export const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 240_000 }
```

### Step 2. Run a task and resume the session

Save as `session.mjs` and run `node session.mjs`. For Python, save as `session.py` and run `python session.py`.

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'

const box = await Sandbox.create('base', { ...opts, timeoutMs: 300_000 })
const id = box.sandboxId
try {
  await box.files.write('/home/user/items.txt', 'apple\npear\n')
  const result = await box.commands.run('wc -l < /home/user/items.txt')
  console.log('Items', result.stdout.trim())
  await box.setTimeout(600_000)
  console.log('Expires', (await box.getInfo()).endAt.toISOString())
  await box.pause()
  console.log('After pause', (await Sandbox.getInfo(id, opts)).state)
  const next = await Sandbox.connect(id, { ...opts, timeoutMs: 300_000 })
  const text = await next.files.read('/home/user/items.txt')
  console.log('After resume', next.sandboxId === id, text.trim().split('\n').join(','))
} finally {
  await Sandbox.kill(id, opts)
}
```

Expect two items and a paused state. `After resume true apple,pear` (`Restored True apple,pear` in Python) confirms the same sandbox still has the file.

`finally` releases the instance. For [multi-turn tasks](#resume), save the sandbox ID and call `kill` when finished.

### Step 3. Find and connect to an existing instance

The previous script released its sandbox. An empty list means no running instances are visible. [Create one that stays running](#new) if needed.

| Order | Node.js | Python |
| --- | --- | --- |
| List | `list.mjs` → `node list.mjs` | `list.py` → `python list.py` |
| Connect | `connect.mjs` → `node connect.mjs` | `connect.py` → `python connect.py` |

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const pages = Sandbox.list({ ...opts, query: { state: ['running'] }, limit: 20 })
while (pages.hasNext) {
  for (const item of await pages.nextItems()) console.log(item.sandboxId, item.state)
}
```

Copy an ID from the list or **Sandbox instances**. Run `export SANDBOX_ID='your-instance-id'` before the connection script.

> Connecting can wake a paused sandbox. To check status only, use `Sandbox.getInfo(id, opts)` or `Sandbox.get_info(id, **opts)` in Python.

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const id = process.env.SANDBOX_ID
if (!id) throw new Error('Set SANDBOX_ID')
const box = await Sandbox.connect(id, opts)
console.log('Connected', box.sandboxId, (await box.commands.run('pwd')).stdout.trim())
```

Expect the ID and working directory. The sandbox keeps running. Retrieve your files and [release it](#delete).

### Find SDK methods by task

| Task | JavaScript methods |
| --- | --- |
| [Create, list and renew](#create) | `Sandbox.create`, `Sandbox.list`, `box.setTimeout` |
| [Pause, wake](#pause) and [release](#delete) | `box.pause`, `Sandbox.connect`, `box.kill` |
| [Background jobs and terminals](#commands) | `box.commands.run`, `box.commands.connect`, `box.pty.create` |
| [Read and write files](#files) | `box.files.write`, `box.files.read`, `box.files.list` |
| [Run code](#code) | Use `Sandbox` from `@e2b/code-interpreter` for `box.runCode` |
| [Reuse snapshots](#snapshot) | `box.createSnapshot`, `Sandbox.create` |
| [Monitor usage](#monitor) | `box.getMetrics` |
| [Preview an app](#preview) | `box.getHost` generates an address. Access requires separate authorization. |

[SDK parameters](https://docs.e2b.dev/sdk-reference/js-sdk/v2.0.0/sandbox) · [Compatibility](#compat) · [Extensions for members and quotas](#setup)
