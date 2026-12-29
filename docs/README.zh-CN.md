# OpenSandbox 技术文档

[项目首页](../README.zh-CN.md) · [English](README.md)

[配置镜像按需分发](distribution.zh-CN.md) · [了解文件共享和校验原理](implementation/distribution.zh-CN.md)

OpenSandbox 在你自己的 Linux 主机上为 Agent 提供隔离的执行环境。每个沙箱有独立的进程和工作目录。用工作区 API Key 创建沙箱，用沙箱 ID 在后续请求中重新连接。

[启动与分支性能测试](benchmarks.zh-CN.md)

## 第一次使用

1. [安装 OpenSandbox](quickstart.zh-CN.md)
2. [用 E2B 创建沙箱](guides/e2b.zh-CN.md)
3. [运行一个 Agent 示例](../examples/README.zh-CN.md)
4. [配置自动弹性](guides/serverless.zh-CN.md)
5. [查看 API 参考](reference/README.zh-CN.md)
6. [了解系统架构](architecture/README.zh-CN.md)

## 按任务选择手册

| 任务 | 从这里开始 | 验证重点 |
| --- | --- | --- |
| 部署新环境 | [部署手册](deployment/README.zh-CN.md) | 分别检查两个健康端点，再通过 E2B SDK 创建沙箱并读取文件。 |
| 维护运行中的环境 | [运维手册](operations/README.zh-CN.md) | 核对容量和告警投递，排空节点，升级前演练恢复。 |
| 处理故障 | [问题定位](troubleshooting/README.zh-CN.md) | 定位故障层级，保留排查证据，确认能否安全重试原操作。 |
| 理解代码 | [技术实现](implementation/README.zh-CN.md) | 从认证和选址开始，跟踪请求如何在沙箱中执行，以及失败后如何恢复。 |

推荐从 [Docker Compose 快速入门](quickstart.zh-CN.md) 开始。端口、存储与监控详见 [Compose 配置](compose.zh-CN.md)。

## 按问题查找专题

| 问题 | 相关文档 |
| --- | --- |
| 如何执行命令或连接编辑器？ | [SDK 示例](../sdk/README.zh-CN.md) · [Rust 客户端](sdk.zh-CN.md) · [VS Code](vscode.zh-CN.md) · [协议支持范围](../protocol-support.json) |
| 如何准备并分发模板？ | [导入 Docker 镜像](docker-images.zh-CN.md) · [从 Dockerfile 构建](templates.zh-CN.md) · [构建与校验](template-builds.zh-CN.md) · [Worker 如何加载镜像](lazy.zh-CN.md) · [签名镜像分发](distribution.zh-CN.md) |
| 沙箱写入的数据保存在哪里？ | [工作盘与暂停](implementation/runtime.zh-CN.md) · [挂载持久卷](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/volumes.html) · [创建快照](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/snapshot.html) |
| 沙箱会在哪台机器上运行？ | [多节点管理与身份认证](platform.zh-CN.md) · [调度与超卖](scheduling.zh-CN.md) · [节点内存压力与自动迁移](pressure-management.zh-CN.md) |
| Agent 两次调用之间如何管理资源？ | [会话运行机制与暂停模式](implementation/runtime.zh-CN.md) · [内存主动回收](memory-reclaim.zh-CN.md) |
| 出站凭证在哪里注入？ | [网络模式、出站策略与凭证](networking.zh-CN.md) |
| 如何排查运行中的沙箱？ | [实时诊断](diagnostics.zh-CN.md) · [故障排查步骤](troubleshooting/README.zh-CN.md) |
| 发生故障后能恢复哪些数据？ | [增量检查点与垃圾回收](incremental.zh-CN.md) · [API 多副本与数据库切换](ha.zh-CN.md) |
| 如何验证一个发布版本？ | [验收清单](../tests/release/README.zh-CN.md) |
| 如何按需压测并发请求？ | [并发负载与阈值](endurance.zh-CN.md) |

## 复现与反馈

请使用与部署版本对应的 Git 提交查看文档。除非另有说明，命令均从仓库根目录执行。具体产品操作和调用示例可在登录控制台后查看**用户手册**。提交问题时，请移除登录链接、API Key 和未经脱敏的日志。
