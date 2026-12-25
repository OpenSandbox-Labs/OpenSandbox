# OpenSandbox 项目工作约定

适用于整个仓库。开始任务前先确认当前检出的是 `OpenSandbox-Labs/OpenSandbox`，检查分支和未提交改动，保留用户已有工作。

## 产品定位

**OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.**

OpenSandbox 为编程、浏览器、数据分析等智能体提供通用运行基础设施。开发者应能在自己的机器上安全执行不受信任的代码，在等待期间释放计算资源，恢复后接续工作，并从同一执行点并行探索多个方案。

## 新需求放在哪一层

先查[核心能力](README.zh-CN.md)、[技术文档](docs/README.zh-CN.md)、[协议支持表](protocol-support.json)、当前源码和测试。区分已有能力、使用不便、缺少验证和能力缺失，避免重复建设。

1. **运行时与控制面**负责跨应用复用、需要平台保证的能力，包括隔离、调度、配额、网络、凭证注入、模板、存储、检查点、Fork、计量和诊断。安全与租户边界必须由服务端强制执行。
2. **SDK 与示例**负责组合已有 API。若用户用少量调用就能实现需求，优先提供示例。多语言反复需要的操作可沉淀为 SDK 方法，例如 Git 克隆、分支和补丁。
3. **上层应用**负责具体业务流程，例如 GitHub App 授权、仓库选择、创建 PR、模型选择和 Agent 编排。平台提供限定目标和权限的凭证注入，凭证不应暴露给沙箱进程、日志或快照。

如果现有 API 无法满足需求，先说明缺少哪项通用能力、哪些场景受益、如何验收，再决定是否扩展平台。

## 当前工程重点

| 方向 | 验收关注点 |
| --- | --- |
| 启动与 Fork 性能 | 分开测冷启动、预热、恢复和 Fork，记录创建完成与首条命令产生有效结果的时间，验证父子实例写入隔离 |
| 资源密度 | 在相同硬件、负载和延迟目标下比较单实例增量内存、磁盘占用、稳定并发和失败率 |
| Serverless | 区分进程冻结、完整检查点和仅恢复工作盘，实测释放的资源、唤醒耗时以及文件和内存能否接续 |

性能优化必须保持隔离、配额和数据正确性。按[压测说明](docs/benchmarks.zh-CN.md)记录硬件、版本、并发、缓存状态、样本数和失败样本。小样本结果不作为生产承诺。

## 开发与验收

- 运行时和控制面使用 Rust，默认执行底座为 Linux 上的 gVisor。推荐 Docker Compose 部署控制面，Worker 在宿主机运行。保持单机可用和多 Worker 扩展能力。
- 保持官方 E2B SDK 兼容。接口变更核对 Python、TypeScript、Go、Rust 原生 SDK，标明原生扩展和兼容范围。
- 关键逻辑用中文注释说明设计原因和权限边界。只改任务相关文件。面向用户的行为变化同步更新中英文文档，控制台手册链接到官网文档。
- 将可复现的验收脚本放在 `tests/`。先跑受影响的用例，大版本在隔离 Linux 环境执行 `./opensandbox test`。分别记录真实依赖、模拟、跳过和失败项。
- 使用中文规范提交。按任务授权提交 PR、合并和发版。合并前核对当前提交的 CI，发布后从公开渠道安装并验证产物。

常用检查入口如下，执行前按[快速开始](docs/quickstart.zh-CN.md)准备对应环境。

| 范围 | 命令 |
| --- | --- |
| 文档链接与示例语法 | `node tests/docs-check.mjs` |
| SDK 打包与安装 | `bash tests/sdk/packages.sh` |
| 官方 E2B SDK 与原生 SDK 实测 | `bash tests/accept.sh sdk`、`bash tests/accept.sh native-sdk` |
| 分叉与启动性能 | `bash tests/accept.sh fork`、`bash tests/accept.sh local-startup` |
