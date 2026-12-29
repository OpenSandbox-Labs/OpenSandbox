# OpenSandbox 参考手册

[文档首页](../README.zh-CN.md) · [English](README.md)

| 任务 | 参考资料 |
| --- | --- |
| 用 curl 创建沙箱、执行代码并清理 | [HTTP API](rest.zh-CN.md) |
| 查请求字段、响应类型和鉴权方式 | [OpenAPI 3.1](openapi.json) |
| 使用 SDK 或命令行客户端 | [SDK](../sdk.zh-CN.md) · [opensandboxctl](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/opensandboxctl.html) |
| 配置管控服务与执行节点 | [Compose](../compose.zh-CN.md) · [部署](../deployment/README.zh-CN.md) · [签名镜像分发](../distribution.zh-CN.md) |

## 连接配置

发行版使用 `/etc/opensandbox/opensandbox.env`。源码部署修改端口前先看 [compose.yaml](../../compose.yaml)。API 使用 `OPENSANDBOX_PORT`（18789），执行节点使用 `OPENSANDBOX_WORKER_PORT`（18790），Grafana 使用 `OPENSANDBOX_GRAFANA_PORT`（13000）。客户端只连接 API 端口，执行节点保留在内网，远程访问使用 TLS。

在仓库根目录执行 `node tests/docs-api.mjs` 可比对 Rust 路由、接口定义和双语表格。该静态检查不会启动沙箱。
