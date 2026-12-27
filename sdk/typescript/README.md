# OpenSandbox Labs for Node.js

Install with `npm install @opensandbox-labs/sdk`. Use Node.js 22+ and ES modules.
Set `OPENSANDBOX_URL` to the API origin and `E2B_API_KEY` to your workspace key.

```js
import { Client } from "@opensandbox-labs/sdk";

const box = await new Client().create("base", 300, {network: {allowOut: ["github.com:443"]}});
try {
  console.log((await box.run(["echo", "hello"])).stdout.toString());
} finally {
  await box.destroy();
}
```

## Native Git API (v1.3.0)

Run before cleanup in the example above. The template needs Git and access to GitHub. For private repositories, inject credentials at the egress proxy and keep tokens out of HTTPS URLs.

```js
await box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git");
await box.git.branch("agent-review");
console.log(await box.git.log("repo", 3));
```

## Run the first command during creation

Starting in v1.7, use a key with lifecycle and execution permissions to create a sandbox and run an argument vector in one synchronous request. Command timeout ranges from 1 to 30000 ms. A failed command still leaves a live sandbox. Check the command error and exit code, then destroy the sandbox when done. If an older gateway ignores the command, the client reports unsupported and never replays it.

`const { sandbox, result } = await client.createAndRun(["/bin/echo", "ready"])`
