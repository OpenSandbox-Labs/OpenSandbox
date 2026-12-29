# Task guides

[简体中文](README.zh-CN.md)

Start with [E2B](e2b.md) to run a command, then choose how your agent will use the sandbox.

| Task | Check |
|---|---|
| [Run a job with E2B](e2b.md) | Read a result file and release the sandbox |
| [Pause between turns](serverless.md) | Read the same file after reconnecting by ID |
| [Connect an agent or editor](agents.md) | Discover MCP tools or open a remote terminal |

## Prepare the client

From the repository root, run these commands in Bash on your client machine. Use Python 3.10+ or Node.js 22+. Complete [setup](../quickstart.md) first. Use HTTPS for remote hosts or forward the port over SSH. For SDK examples use a workspace key with metadata, lifecycle, file and execution permissions. The [MCP example](agents.md) uses a separate tool allowlist.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
curl -fsS "$OPENSANDBOX_URL/readyz"
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
```

Keep this shell open. Never pass the workspace key to guest commands or model prompts.
