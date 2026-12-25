# 空闲后继续处理发票

需要 @e2b/code-interpreter 和支持完整检查点的 Worker。空闲策略设为 8 秒，最多等待两分钟发布检查点。重新连接后核对草稿文件和 JavaScript 变量。

使用 Node.js 22+ 和 npm，在仓库根目录用 Bash 执行。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/serverless/index.mjs
unset E2B_API_KEY
```

预期输出

```text
idle -> paused (full)
PASS resumed invoice, total = 42
```

脚本在 finally 中删除本次沙箱。
