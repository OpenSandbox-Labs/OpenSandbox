# Agent 示例

[English](README.md)

这些示例直接运行 Agent 的工具调用，不依赖模型服务。先按[快速入门](../docs/quickstart.zh-CN.md)获取工作区密钥。在客户端使用 Node.js 22 和 Bash，从仓库根目录执行。

```bash
npm ci --prefix examples --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
node examples/coding/index.mjs
unset E2B_API_KEY
```

按各示例说明替换脚本路径。故障恢复会停启独立测试 Worker，仅限专用测试环境。出站凭证示例只允许使用脚本生成的随机值。

| 场景 | 验证内容 |
| --- | --- |
| [代码开发](coding/README.zh-CN.md) | 克隆本地 Git 仓库、修改文件并运行测试 |
| [数据分析](data/README.zh-CN.md) | 用 Python 分析数据并导出报告 |
| [浏览器操作](browser/README.zh-CN.md) | 让 Chromium 打开本地页面并截图 |
| [长任务](long-running/README.zh-CN.md) | 重新连接后台进程并读取输出 |
| [多智能体](multi-agent/README.zh-CN.md) | 验证并行任务的同名文件互不影响 |
| [出站凭证](credentials/README.zh-CN.md) | 通过代理向外部回显服务发送一次性测试标记 |
| [自动弹性](serverless/README.zh-CN.md) | 设置资源边界，等待空闲暂停并唤醒沙箱 |
| [持久化存储](persistence/README.zh-CN.md) | 在新建沙箱中读取原存储卷 |
| [故障恢复](recovery/README.zh-CN.md) | 在隔离的双进程环境中验证 Worker 接管和回迁 |
| [MCP 工具](mcp/README.zh-CN.md) | 使用 MCP 端点调用工具 |
