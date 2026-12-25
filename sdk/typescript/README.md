# OpenSandbox Labs for Node.js

Install with `npm install @opensandbox-labs/sdk`. Use Node.js 22+ and ES modules.
Set `OPENSANDBOX_URL` to the API origin and `E2B_API_KEY` to your workspace key.

```js
import { Client } from "@opensandbox-labs/sdk";

const box = await new Client().create();
try {
  console.log((await box.run(["echo", "hello"])).stdout.toString());
} finally {
  await box.destroy();
}
```
