# 接入智能体和编辑器

[操作指南](README.zh-CN.md) · [English](agents.md)

[准备客户端](README.zh-CN.md)时，将 `E2B_API_KEY` 设为 MCP 工具密钥。`/mcp` 会拒绝设置了 SDK 操作权限策略的密钥。示例需放行 `sandbox_create`、`file_write`、`command_run`、`command_wait`、`sandbox_pause`、`sandbox_connect`、`file_read` 和 `sandbox_delete`。MCP 工具密钥仅可访问 `/mcp`，调用常规 API 和使用 VS Code 时请换回 SDK 密钥。

先用仓库的 MCP 客户端验证连接。它会创建沙箱、执行后台任务、重连并删除沙箱。

```bash
export OPENSANDBOX_MCP_URL="$OPENSANDBOX_URL/mcp"
npm ci --prefix tests --ignore-scripts
node tests/mcp-example.mjs
```

应看到 sandbox_create、**42** 和 check.js 原文。HTTP 使用 Bearer 认证，默认地址为 http://127.0.0.1:18789/mcp。设置 OPENSANDBOX_BIN 为 CLI 绝对路径可改测 stdio。以下第三方客户端配置需手动验证。

## LangChain

在宿主机虚拟环境安装 [MCP 适配器](https://docs.langchain.com/oss/python/langchain/mcp)，无需调用模型即可列出工具。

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

从当前终端启动 Codex，在 /mcp 检查连接。用完可执行 codex mcp remove opensandbox 移除配置。

```bash
codex mcp add opensandbox --url "$OPENSANDBOX_MCP_URL" --bearer-token-env-var E2B_API_KEY
codex mcp list
```

## Claude Code

将此配置合并进项目的 [.mcp.json](https://code.claude.com/docs/en/mcp)。在已设置环境变量的终端启动 Claude Code，批准服务器后用 /mcp 检查。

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

可让两个客户端分别调用 sandbox_create，再通过 command_run 执行 pwd，返回沙箱 ID 和输出，最后调用 sandbox_delete。核对工具调用记录。注册 MCP 后客户端仍可用本地终端。发现工具报 401 时检查两个环境变量并重启客户端，403 时核对工具权限。

## VS Code

选一个运行中的沙箱。[安装扩展](../vscode.zh-CN.md)后执行 **OpenSandbox: Connect to Sandbox**，输入不含 /mcp 的 API 地址、ID 和密钥，再用 **OpenSandbox: Open Terminal** 执行 pwd，对照资源管理器检查。断开后沙箱仍在运行。仓库测试模拟编辑器事件，桌面窗口需手动验证。
