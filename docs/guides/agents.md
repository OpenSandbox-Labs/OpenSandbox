# Connect agents and editors

[Guides](README.md) · [简体中文](agents.zh-CN.md)

[Prepare the client](README.md) with an MCP key in `E2B_API_KEY`. The gateway rejects keys with an SDK action policy on `/mcp`. For the example, allow `sandbox_create`, `file_write`, `command_run`, `command_wait`, `sandbox_pause`, `sandbox_connect`, `file_read` and `sandbox_delete`. MCP tool keys only work on `/mcp`. Switch back to the SDK key for ordinary API calls and VS Code.

Run the repository MCP client before configuring a model. It creates a sandbox, runs a background command, reconnects and deletes the sandbox.

```bash
export OPENSANDBOX_MCP_URL="$OPENSANDBOX_URL/mcp"
npm ci --prefix tests --ignore-scripts
node tests/mcp-example.mjs
```

Look for sandbox_create, **42** and the original check.js content. HTTP uses Bearer authentication. The default URL is http://127.0.0.1:18789/mcp. Set OPENSANDBOX_BIN to the absolute CLI path to exercise stdio instead. The following third-party setups need manual verification.

## LangChain

Discover tools without sending a prompt. Install the [MCP adapter](https://docs.langchain.com/oss/python/langchain/mcp) in a host virtual environment.

```bash
python3 -m pip install langchain-mcp-adapters
python3 - <<'PY'
import asyncio, os
from langchain_mcp_adapters.client import MultiServerMCPClient

async def main():
    client = MultiServerMCPClient({"sandbox": {
        "transport": "http", "url": os.environ["OPENSANDBOX_MCP_URL"],
        "headers": {"Authorization": "Bearer " + os.environ["E2B_API_KEY"]},
    }})
    tools = await client.get_tools()
    print([tool.name for tool in tools])

asyncio.run(main())
PY
```

## Codex

Start Codex from the same shell and inspect /mcp. Remove the saved entry afterwards with codex mcp remove opensandbox.

```bash
codex mcp add opensandbox --url "$OPENSANDBOX_MCP_URL" --bearer-token-env-var E2B_API_KEY
codex mcp list
```

## Claude Code

Merge this entry into the project's [.mcp.json](https://code.claude.com/docs/en/mcp). Launch Claude Code from the configured shell, approve the server and inspect /mcp.

```json
{
  "mcpServers": {
    "opensandbox": {
      "type": "http",
      "url": "${OPENSANDBOX_MCP_URL}",
      "headers": { "Authorization": "Bearer ${E2B_API_KEY}" }
    }
  }
}
```

For either agent, ask it to use sandbox_create, run pwd with command_run, report the sandbox ID and output, then call sandbox_delete. Check the tool trace. Registering MCP leaves the agent's built-in local shell available. If discovery returns 401, restart the client with both variables exported. For 403, verify tool permissions.

## VS Code

Use a running sandbox. [Install the extension](../vscode.md), run **OpenSandbox: Connect to Sandbox**, supply the API origin without /mcp, ID and key, then use **OpenSandbox: Open Terminal**. Run pwd and compare with Explorer. Disconnect leaves the sandbox running. The repository simulates editor events, so check the desktop manually.
