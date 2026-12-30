# 什么是 OpenSandbox？

OpenSandbox 为智能体提供执行命令、编辑文件和运行工具的 Linux 环境。智能体向网关发送请求，执行节点在 gVisor 中启动任务，通过 API 返回结果。可以先[跑一次任务](../guides/e2b.zh-CN.md)，体验从创建到释放的完整流程。

## 核心概念

- **工作区**管理成员、权限、API 密钥和配额。按任务所需权限创建密钥。
- **模板**提供初始运行环境。**沙箱**是从模板创建的实例，有自己的 ID 和可写工作盘。保存 ID 才能接续同一任务。
- **持久卷**可以独立于沙箱保留。**命名快照**复制 `/home/user`，保留 `/mnt` 下的卷引用。
- **执行节点**承载沙箱进程。管控副本共享调度信息，切换副本后仍能把请求路由到原执行节点。

## 为什么选择 OpenSandbox？

编程智能体可以在临时沙箱里执行测试，取回结果后直接释放。遇到人工审批时，可以[暂停并恢复](../guides/serverless.zh-CN.md)，省去重新准备工作区的时间。需要保留解释器变量时选择完整检查点。要在释放后保留重要产物，可以单独挂载持久卷。

迁移现有客户端前先核对 [E2B 兼容范围](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/compat.html)。自托管时请查看[部署边界](../deployment/README.zh-CN.md)与[故障恢复](../operations/README.zh-CN.md)。
