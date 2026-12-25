# OpenSandbox Labs for Node.js

使用 Node.js 22 或更高版本，在 ES 模块项目中执行 `npm install @opensandbox-labs/sdk`。

将服务地址和工作区密钥分别写入环境变量 `OPENSANDBOX_URL` 和 `E2B_API_KEY`。

```js
import { Client } from "@opensandbox-labs/sdk";

const box = await new Client().create();
try {
  console.log((await box.run(["echo", "hello"])).stdout.toString());
} finally {
  await box.destroy();
}
```
