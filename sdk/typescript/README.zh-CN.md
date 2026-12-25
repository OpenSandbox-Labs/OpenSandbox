# OpenSandbox Labs for Node.js

使用 Node.js 22 或更高版本，在 ES 模块项目中执行 `npm install @opensandbox-labs/sdk`。

将服务地址和工作区密钥分别写入环境变量 `OPENSANDBOX_URL` 和 `E2B_API_KEY`。

```js
import { Client } from "@opensandbox-labs/sdk";

const box = await new Client().create("base", 300, {network: {allowOut: ["github.com:443"]}});
try {
  console.log((await box.run(["echo", "hello"])).stdout.toString());
} finally {
  await box.destroy();
}
```

## 原生 Git API（v1.3.0）

在上例的沙箱释放前运行。模板需要 Git 和访问 GitHub 的权限。私有仓库使用出口代理注入凭据，HTTPS 地址中不要写令牌。

```js
await box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git");
await box.git.branch("agent-review");
console.log(await box.git.log("repo", 3));
```
