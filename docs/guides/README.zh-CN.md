# 操作指南

[English](README.md)

先用 [E2B](e2b.zh-CN.md) 跑通第一条命令，再按任务选择接入方式。

| 任务 | 验证结果 |
|---|---|
| [用 E2B 执行任务](e2b.zh-CN.md) | 读回结果文件并释放沙箱 |
| [多轮任务间暂停](serverless.zh-CN.md) | 用原 ID 重连并读取文件 |
| [接入智能体或编辑器](agents.zh-CN.md) | 发现 MCP 工具或打开远程终端 |

## 准备客户端

先完成[部署](../quickstart.zh-CN.md)。在客户端仓库根目录用 Bash 执行以下命令，准备 Python 3.10+ 或 Node.js 22+。远程访问用 HTTPS 或 SSH 隧道。SDK 示例使用有元数据、生命周期、文件和执行权限的工作区密钥。[MCP 示例](agents.zh-CN.md)单独使用工具白名单。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
curl -fsS "$OPENSANDBOX_URL/readyz"
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
```

后续命令都在这个终端运行。不要把工作区密钥传给沙箱内的命令或模型提示词。
