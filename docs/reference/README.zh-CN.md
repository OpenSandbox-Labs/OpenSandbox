# OpenSandbox 参考手册

[文档首页](../README.zh-CN.md) · [English](README.md)

| 任务 | 参考资料 |
| --- | --- |
| 用 curl 创建沙箱、执行代码并清理 | [HTTP API](rest.zh-CN.md) |
| 查请求字段、响应类型和鉴权方式 | [OpenAPI 3.1](openapi.json) |
| 按语言查看原生 SDK 示例 | [Python](../../sdk/python/README.zh-CN.md) · [TypeScript](../../sdk/typescript/README.zh-CN.md) · [Go](../topics/clients.zh-CN.md#go) · [Rust](../sdk.zh-CN.md) |
| 安装客户端 | [原生 SDK](../../sdk/README.zh-CN.md) · [opensandboxctl](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/opensandboxctl.html) |
| 配置沙箱、工作区或主机 | [配置速查](../configuration/README.zh-CN.md) |

## 连接配置

客户端使用 [API 网关地址](../configuration/sandbox.zh-CN.md#连接网关)。需要更换端口时，先核对[主机端口与健康检查](../configuration/host.zh-CN.md#端口与健康检查)。
