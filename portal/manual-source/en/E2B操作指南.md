## Manage sandboxes with the E2B SDK

Use the official JavaScript / TypeScript or Python SDK to create sandboxes, run tools, save progress and resume a task in a later session. This example requires only `e2b`. You can run it without signing in to the console or writing HTTP requests.

### Step 1. Configure the SDK

Follow [Set up a workspace and credentials](#prepare) to set `OPENSANDBOX_URL` and `E2B_API_KEY`. Use Node.js 22 or Python 3.12. Your key must allow metadata reads, lifecycle management, file reads and writes, and command execution. Run the following in your project directory.

```bash
npm install --save-exact e2b@2.55.0 @e2b/code-interpreter@2.8.3
```

Save the configuration as `e2b.mjs` (Node.js) or `sandbox_config.py` (Python). Later examples reuse this file for connection settings only. Each script imports `Sandbox` from the official package. Route management requests, commands and file operations through your OpenSandbox gateway.

```js
const { OPENSANDBOX_URL: url, E2B_API_KEY: apiKey } = process.env
if (!url || !apiKey) throw new Error('Set OPENSANDBOX_URL and E2B_API_KEY')
export const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 240_000 }
```

### Step 2. Run a task and resume the session

Save the following as `session.mjs` in the same directory and run `node session.mjs`. For Python save it as `session.py` and run `python session.py`. The script automatically releases the temporary instance when it finishes.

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

Look for `Items 2`, `After pause paused` and `After resume true apple,pear`. In your application, store the instance ID with the task and call `kill` only when the task ends. To preserve interpreter variables, see [Multi-turn tasks](#resume).

### Step 3. Find and connect to an existing instance

Save this code as `list.mjs` and run `node list.mjs`. For Python save it as `list.py` and run `python list.py`. The previous script released its instance. The list will be empty unless other instances are running.

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const pages = Sandbox.list({ ...opts, query: { state: ['running'] }, limit: 20 })
while (pages.hasNext) {
  for (const item of await pages.nextItems()) console.log(item.sandboxId, item.state)
}
```

For examples that use `process.env.SANDBOX_ID`, run `export SANDBOX_ID=your-instance-id` first. Save the following as `connect.mjs` and run `node connect.mjs`. For Python save it as `connect.py` and run `python connect.py`. Connecting can wake a paused instance. Use `Sandbox.getInfo(id, opts)` to check its status without waking it.

```js
import { Sandbox } from 'e2b'
import { opts } from './e2b.mjs'
const id = process.env.SANDBOX_ID
if (!id) throw new Error('Set SANDBOX_ID')
const box = await Sandbox.connect(id, opts)
console.log('Connected', box.sandboxId, (await box.commands.run('pwd')).stdout.trim())
```

This script keeps the instance for the next turn. After you finish the task and retrieve your files, [release the sandbox](#delete).

### Find SDK methods by task

For parameter types and return values, see the [E2B JavaScript / TypeScript SDK reference](https://docs.e2b.dev/sdk-reference/js-sdk/v2.0.0/sandbox). For supported options, see [E2B compatibility](#compat).

| Task | Official SDK methods | Guide |
| --- | --- | --- |
| Create, list and renew | `Sandbox.create`, `Sandbox.list`, `box.setTimeout` | [Create a sandbox](#create) |
| Pause, wake and release | `box.pause`, `Sandbox.connect`, `box.kill` | [Pause and resume](#pause) · [Release](#delete) |
| Background jobs and terminals | `box.commands.run`, `box.commands.connect`, `box.pty.create` | [Commands](#commands) |
| Upload, download and list files | `box.files.write`, `box.files.read`, `box.files.list` | [Files](#files) |
| Run successive code cells | Import `Sandbox` from `@e2b/code-interpreter` and call `box.runCode` | [Code interpreter](#code) |
| Save and reuse environments | `box.createSnapshot`, `Sandbox.create` | [Snapshots](#snapshot) |
| Check resource usage | `box.getMetrics` | [Monitoring](#monitor) |
| Connect to an app | `box.getHost` generates an address only. Authorize access separately. | [Preview](#preview) |

E2B has no methods for workspace invitations, quota approvals or resource scaling policies. Each guide covers the SDK operations available after configuration. To automate administration, see [OpenSandbox extensions](#setup).
