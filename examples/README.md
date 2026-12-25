# Agent examples

[简体中文](README.zh-CN.md)

Run the tool calls behind an agent without a model provider. Get a workspace key from the [quickstart](../docs/quickstart.md). Use Node.js 22 and Bash from the repository root.

```bash
npm ci --prefix examples --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
node examples/coding/index.mjs
unset E2B_API_KEY
```

Choose a script below. Recovery stops and starts test workers and requires a disposable lab. Use only the generated random marker for the credential example.

| Scenario | What you will verify |
| --- | --- |
| [Coding agent](coding/README.md) | Clone a local Git fixture, edit a file and run tests |
| [Data analysis](data/README.md) | Analyze a dataset with Python and export the report |
| [Browser automation](browser/README.md) | Navigate a local page in Chromium and capture a screenshot |
| [Long-running jobs](long-running/README.md) | Reconnect to a background process and read its output |
| [Parallel agents](multi-agent/README.md) | Isolate two tasks with identical file paths |
| [Credential injection](credentials/README.md) | Send a disposable marker to an external echo service through the proxy |
| [Serverless sessions](serverless/README.md) | Set resource bounds, wait for idle pause and wake the sandbox |
| [Persistent storage](persistence/README.md) | Read the same volume from a new sandbox |
| [Worker recovery](recovery/README.md) | Recover on another worker in an isolated two-process lab |
| [MCP tools](mcp/README.md) | Call tools through the MCP endpoint |
