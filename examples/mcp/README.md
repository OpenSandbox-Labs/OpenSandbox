# Total sales through MCP

Use the built-in fetch client with a workspace key allowing sandbox_create, file_write, command_run and sandbox_delete. The base image needs Node.js. The agent discovers tools over HTTP, uploads sales data and computes its sum.

Run from the repository root in Bash with Node.js 22+ and npm.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/mcp/index.mjs
unset E2B_API_KEY
```

Expected output

```text
PASS MCP sales total = 42
```

The script deletes its sandbox in finally.
