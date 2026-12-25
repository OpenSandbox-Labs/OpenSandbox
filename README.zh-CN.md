<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.

[English](README.md) · 简体中文 · [快速入门](docs/quickstart.zh-CN.md) · [技术文档](docs/README.zh-CN.md) · [官网](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK 兼容性](protocol-support.json)

在自己的 Linux 主机上使用 gVisor 隔离运行智能体代码。Rust 管控服务负责调度会话，Worker 根据本机负载动态调整每个会话的 CPU 和内存。

推荐在一台 Ubuntu 主机上使用 Docker Compose 部署控制面，本机运行 gVisor Worker，无需 KVM。

## 核心特性

| 能力 | 工作方式 |
| --- | --- |
| [OCI 模板](docs/template-builds.zh-CN.md) | 从 Dockerfile 构建或从镜像仓库导入，按模板预热空白沙箱。 |
| [启动性能](docs/implementation/runtime.zh-CN.md) | 单机 gVisor 连续 12 轮，预热池创建 P50 为 **30.9 ms**，从发起创建到收到首条输出 P50 为 **90 ms**。 |
| [Serverless 弹性](docs/implementation/runtime.zh-CN.md) | 设定 CPU 和内存上下限，Worker 根据本机负载自动调整资源。空闲时可暂停，下一次访问时唤醒。 |
| [暂停与恢复](docs/platform.zh-CN.md) | 浅暂停冻结进程，深暂停将内存和工作盘保存为加密检查点并释放计算资源。若检查点和恢复密钥可共享，同池符合条件的其他主机可按原 ID 恢复会话。 |
| [隔离与凭证注入](docs/networking.zh-CN.md) | gVisor 隔离执行环境，无需 KVM。Worker 仅向匹配规则的 HTTP(S) 请求注入凭证，沙箱代码无需持有密钥。 |
| [E2B 兼容](docs/sdk.zh-CN.md) | 使用 E2B SDK 执行命令、读写文件并重连。另提供 [Python、TypeScript、Go 和 Rust SDK](sdk/README.zh-CN.md)。 |
| [存储与运维](docs/operations/README.zh-CN.md) | Compose 自带 MinIO，存储模板与快照。通过控制台管理节点、工作区和配额，通过 Prometheus 与 Grafana 观测运行状态。 |

[启动测试](tests/local-startup.mjs)使用 E2B SDK。预热池创建 P95 为 44.3 ms，首条输出 P95 为 104.7 ms。已缓存镜像按需创建 P50 为 255.4 ms，从工作盘快照创建为 255.6 ms。计时不含预热和镜像分发，结果取决于宿主机和负载。[查看 36 次采样](docs/benchmarks/local.json)。

## 使用 Docker Compose 快速入门

**推荐使用 Docker Compose 部署。** Compose 启动 API、用户控制台、管理控制台、PostgreSQL、Redis、MinIO 和监控组件。同一台 Linux 主机上的 gVisor Worker 负责执行沙箱任务。

在已安装 Docker Engine 和 Compose v2.40 或更高版本的 Ubuntu 24.04 x86-64 主机上，打开终端 1。

```bash
git clone --branch v1.0 --depth 1 https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
echo 'OPENSANDBOX_IMAGE=opensandboxlabs/opensandbox:v1.0' >> .env
docker pull opensandboxlabs/opensandbox:v1.0
docker compose up -d --no-build --wait
curl -fsS http://127.0.0.1:18789/controlz
```

在同一台主机的终端 2 启动 Worker，保持终端开启。

```bash
cd OpenSandbox
sudo bash install.sh compose-worker
```

回到终端 1，确认 Worker 就绪后打开登录链接。

```bash
curl -fsS http://127.0.0.1:18789/readyz
docker compose exec api opensandbox link
```

[快速入门与 SSH 访问](docs/quickstart.zh-CN.md) · [Compose 配置](docs/compose.zh-CN.md) · [原生安装与远程节点](docs/deployment/README.zh-CN.md#b-原生安装)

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

执行 `node tests/protocol.mjs` 可离线检查协议契约。完整回归会启动服务并模拟故障，请在已安装平台的独立 Ubuntu 测试机上执行 `sudo ./opensandbox test`。详见[原生安装](docs/deployment/README.zh-CN.md#b-原生安装)。

[发布验收清单与报告生成工具](tests/release/README.zh-CN.md)

## 许可证

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) 对 Anthropic 等特定主体的使用作出限制。第三方组件沿用[各自的许可证](web/THIRD_PARTY.txt)。
