# 通过 MCP 汇总销售额

使用内置 fetch，工作区密钥需允许 sandbox_create、file_write、command_run 和 sandbox_delete。base 镜像需有 Node.js。Agent 通过 HTTP 发现工具、上传销售数据并求和。

使用 Node.js 22+ 和 npm，在仓库根目录用 Bash 执行。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/mcp/index.mjs
unset E2B_API_KEY
```

预期输出

```text
PASS MCP sales total = 42
```

脚本在 finally 中删除本次沙箱。
