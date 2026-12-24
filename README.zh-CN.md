<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox

[English](README.md) · 简体中文 · [快速入门](docs/quickstart.zh-CN.md) · [技术文档](docs/README.zh-CN.md) · [官网](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK 兼容性](protocol-support.json) · [路线图](#路线图)

控制台和内置手册支持简体中文与英文。浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。

OpenSandbox 是面向 AI 智能体的自部署沙箱平台。每个会话都在 gVisor 中执行命令和代码，拥有独立工作目录。智能体可以暂停沙箱，稍后通过同一个沙箱 ID 接着工作。管控服务和 Worker 均使用 Rust 编写。

一台 Ubuntu 服务器即可运行。默认安装方式在本机运行 gVisor，使用 Docker Compose 启动 PostgreSQL 和 Redis，无需 KVM。

## 核心特性

| 能力 | 工作方式 |
| --- | --- |
| **启动性能** | 单机 gVisor 连续 12 轮，预热池创建 P50 为 **30.9 ms**，从发起创建到收到首条输出 P50 为 **90 ms**。 |
| **Serverless 弹性** | 设定 CPU 和内存上下限，Worker 根据本机负载自动调整资源。空闲时可暂停，下一次访问时唤醒。 |
| **暂停与恢复** | 浅暂停冻结进程，深暂停将内存和工作盘保存为加密检查点并释放计算资源。通过原沙箱 ID 恢复会话。 |
| **隔离与凭证注入** | gVisor 隔离执行环境，无需 KVM。Worker 仅向匹配规则的 HTTP(S) 请求注入凭证，沙箱代码无需持有密钥。 |
| **E2B 兼容** | 使用 E2B SDK 执行命令、读写文件、运行代码并重连会话。 |
| **存储与运维** | Compose 自带 MinIO，存储模板与快照。通过控制台管理节点、工作区和配额，通过 Prometheus 与 Grafana 观测运行状态。 |

[启动测试](tests/local-startup.mjs)使用 E2B SDK。预热池创建 P95 为 44.3 ms，首条输出 P95 为 104.7 ms。已缓存镜像按需创建 P50 为 255.4 ms，从工作盘快照创建为 255.6 ms。计时不含预热和镜像分发，结果取决于宿主机和负载。[查看 36 次采样](docs/benchmarks/local.json)。

[原生 SDK](sdk/README.zh-CN.md) · [运行与部署](docs/platform.zh-CN.md) · [网络策略](docs/networking.zh-CN.md) · [模板构建](docs/template-builds.zh-CN.md)

## Docker Compose

在安装了 Docker Engine 和 Compose v2 的 x86-64 Linux 主机上，从仓库根目录执行以下命令，启动 API、用户和管理控制台、PostgreSQL、Redis、MinIO、两个 Exporter、Prometheus、Alertmanager 和 Grafana。Worker 独立运行，控制面容器无需特权。

```bash
docker compose up -d --build --wait
docker compose exec api opensandbox link
docker compose exec api opensandbox admin
```

Compose 从当前代码构建镜像。Worker 将 OCI 模板和加密的会话检查点写入 MinIO 私有桶。要执行沙箱，请在同一台 Ubuntu 24.04 主机另开终端运行 `sudo bash install.sh compose-worker`。监控、参数和升级步骤见 [Compose 指南](docs/compose.zh-CN.md)。同一台主机请选择一种安装方式。

## 快速入门

准备一台启用 cgroup v2、可访问公网的全新 Ubuntu 24.04 服务器。建议使用 x86-64、4 核 CPU、8 GiB 内存和 40 GiB 可用磁盘。安装脚本以 root 身份安装依赖、编译运行时、启动服务并执行冒烟测试。

```bash
git clone https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
sudo bash install.sh
sudo ./opensandbox link
```

打开最后一条命令输出的一次性链接。使用远程服务器时，先在本机[建立 SSH 隧道](docs/quickstart.zh-CN.md#从本机访问控制台)。运行 `sudo ./opensandbox admin` 可单独生成管理员链接。请妥善保管这两类链接。

## 使用 E2B SDK 执行任务

在控制台[创建工作区 API Key](docs/quickstart.zh-CN.md#运行-sdk-示例)，随后在客户端的仓库根目录安装锁定版本的 SDK。示例会写入文件、执行 Shell 命令并在 JavaScript 解释器中保存变量。暂停后，脚本通过原 ID 重新连接，核对文件内容和变量值。

```bash
npm ci --prefix tests --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp '工作区 API Key：' E2B_API_KEY && echo
export E2B_API_KEY
node tests/quickstart.mjs
unset E2B_API_KEY
```

预期输出为 `count=3`。[示例脚本](tests/quickstart.mjs) 会在 `finally` 中释放沙箱。具体支持范围和限制请查阅 [E2B 兼容性矩阵](protocol-support.json)。

## 路线图

勾选项已合入 `main`。版本号为后续规划，已发布版本请查看 [Releases](https://github.com/OpenSandbox-Labs/OpenSandbox/releases)。

- [x] E2B SDK、CLI、gVisor 隔离、终端、文件操作与有状态代码解释器
- [x] OCI 模板、节点缓存、实例预热池与 MinIO 加密检查点
- [x] Serverless CPU 与内存自动伸缩、闲时暂停与按需唤醒
- [x] HTTP(S) 出站规则、凭证注入和端口授权预览
- [x] Worker 纳管、工作区配额、事件审计、Prometheus 与 Grafana
- [x] **v0.2** 透明出网、TCP/UDP 策略与 DNS 管控
- [x] **v0.2** 连接池、HTTP/2、WebSocket、长连接 SSE 和流式上传
- [x] **v0.2** 带宽限制、流量计量与单会话网络诊断
- [x] **v0.3** 支持 Dockerfile 构建，从 Docker Hub 和 OCI Registry 导入镜像
- [x] **v0.3** [Rust SDK](docs/sdk.zh-CN.md)、CLI 和 [VS Code 远程开发](docs/vscode.zh-CN.md)
- [x] **v0.4** 同池 Worker 失联后按需接管已暂停的远端检查点
- [x] **v0.4** [资源池独立超卖、分片调度与压实](docs/scheduling.zh-CN.md)，[多副本控制面和数据库切换](docs/ha.zh-CN.md)
- [x] **v0.5** [按需挂载与增量分发](docs/lazy.zh-CN.md)、[增量快照、块级去重与离线回收](docs/incremental.zh-CN.md)
- [x] **v0.5** [冷页主动回收与弹性冷却](docs/memory-reclaim.zh-CN.md)
- [x] **v0.6** 混合出网、按域名过滤 DNS、在线更新 TCP 和 UDP 规则、工作区私有 HTTP 服务
- [x] **v0.7** 隔离构建与扫描签名、OCI 根文件系统、社区配方、模板灰度、Python、TypeScript、Go 和 Rust SDK
- [x] **v0.8** 定时检查点、历史恢复、维护迁移、JuiceFS 挂载与快照容量配额
- [x] **v0.9** 位图调度、压力感知超卖、资源池预测与弹性用量分析
- [x] **v1.0** Worker 双向 TLS、事件跨库迁移与回滚
- [ ] **v1.0** 跨物理主机故障演练与 72 小时持续负载

## [技术文档](docs/README.zh-CN.md)

| 模块 | 内容 |
| --- | --- |
| [部署](docs/deployment/README.zh-CN.md) | 选择单机或 Compose 方案，接入 SSH Worker，用 E2B 验证运行环境。 |
| [运维](docs/operations/README.zh-CN.md) | 监控告警、容量巡检、节点排空、数据备份与升级回滚。 |
| [问题定位](docs/troubleshooting/README.zh-CN.md) | 从健康检查、请求 ID、日志和指标定位创建失败、执行卡顿和存储异常。 |
| [技术实现](docs/implementation/README.zh-CN.md) | 跟踪 API 到 gVisor 的请求路径，了解配额预留、调度和[会话弹性与恢复](docs/implementation/runtime.zh-CN.md)。 |

## 系统架构

```text
E2B SDK / CLI / 控制台
           │
       Rust 网关 ───── PostgreSQL + Redis
           │
      Worker 资源池 ── HTTP(S) 出站代理
           │
      gVisor 沙箱
      只读根目录 + 独立工作盘
```

默认通过 HTTP(S) 代理访问获准的目标。启用[原生网络](docs/networking.zh-CN.md)后，可按规则直连 TCP 和 UDP 服务。直连流量不经过凭证注入代理。默认工作盘采用 tmpfs，删除沙箱前请将需要长期保存的结果写入持久化存储。

## 开发与测试

| 目录 | 内容 |
| --- | --- |
| [src/](src/) | API、调度器、Worker、网络代理和生命周期管理 |
| [guest/](guest/) | 沙箱内部的命令、文件和解释器服务 |
| [client/](client/) | Rust 客户端及 `opensandboxctl` |
| [web/](web/) | 用户控制台、管理员控制台和内置帮助 |
| [deploy/](deploy/) | 节点部署、监控和服务管理 |
| [tests/](tests/) | SDK、浏览器、集成和故障恢复测试 |

执行 `node tests/protocol.mjs` 可离线检查协议契约。完整回归会启动服务并模拟故障，请在已安装平台的独立 Ubuntu 测试机上执行 `sudo ./opensandbox test`。详见[日常操作与排障](docs/quickstart.zh-CN.md#日常操作与排障)。

[发布验收清单与报告生成工具](tests/release/README.zh-CN.md)

## 许可证

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) 对 Anthropic 等特定主体的使用作出限制。第三方组件沿用[各自的许可证](web/THIRD_PARTY.txt)。
