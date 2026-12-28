<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.

[![CI](https://github.com/OpenSandbox-Labs/OpenSandbox/actions/workflows/ci.yml/badge.svg)](https://github.com/OpenSandbox-Labs/OpenSandbox/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/OpenSandbox-Labs/OpenSandbox)](https://github.com/OpenSandbox-Labs/OpenSandbox/releases)
[![License](https://img.shields.io/badge/license-MITNC--1.0-blue)](LICENSE)
[![Stars](https://img.shields.io/github/stars/OpenSandbox-Labs/OpenSandbox)](https://github.com/OpenSandbox-Labs/OpenSandbox/stargazers)
[![Docker pulls](https://img.shields.io/docker/pulls/opensandboxlabs/opensandbox)](https://hub.docker.com/r/opensandboxlabs/opensandbox)

[English](README.md) · 简体中文 · [官网](https://opensandbox-labs.github.io/OpenSandbox/) · [文档](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/) · [示例](examples/README.md) · [E2B 兼容性](protocol-support.json)

给每个智能体一个独立的 Linux 工作区，用来执行代码、修改文件和操作 Chromium。单台 Ubuntu 主机即可启动，无需 KVM。并发增加时可加入更多 Worker。

![OpenSandbox 操作演示](site/demo.gif)

## 为什么选择 OpenSandbox？

编程智能体跑测试可能只要几秒，等待人工确认却要几分钟。一直保留进程会占用内存，重新创建环境又会丢失解释器变量。OpenSandbox 可以把会话保存为检查点，释放计算资源，等用户确认后沿用原沙箱 ID 继续运行。代码在哪执行、检查点存在哪，都由你决定。

## 核心能力

- **首条命令**。可[在创建请求中直接执行命令](docs/diagnostics.zh-CN.md)，设置超时并检查退出状态。
- **启动与分发**。按历史创建频率补充预热池，在[控制台](docs/diagnostics.zh-CN.md)查看启动各阶段耗时。可配置 [EROFS 按需读取和跨 Worker 缓存](docs/lazy.zh-CN.md)。
- **并行分支**。通过 E2B `fork()` 从同一个执行点派生多个独立沙箱，按分支处理错误并查询来源。[复现启动与克隆测试](docs/benchmarks.zh-CN.md)。
- **模板内存共享**。同节点的沙箱和分支可映射同一份只读数据，局部修改使用私有窗口。[Python 示例与内存实测](docs/benchmarks.zh-CN.md#同节点的模板内存共享)。
- **环境复用**。从 Dockerfile 构建 [OCI 模板](docs/template-builds.zh-CN.md)，或[导入 Docker 镜像](docs/docker-images.zh-CN.md)。导入默认开启。工作区策略允许时，工作区所有者或持有完整工作区权限 API 密钥的客户端可以导入兼容镜像。平台将标签固定到镜像摘要，执行配置的初始化命令，通过就绪检查后再发布模板。
- **会话弹性**。Worker 在设定范围内调整 CPU 和内存。短暂等待时冻结进程，长时间暂停时将内存和工作盘写入加密检查点。
- **网络与凭证**。[出站代理](docs/networking.zh-CN.md)仅向匹配规则的 HTTP(S) 请求注入凭证，智能体代码无需读取密钥即可调用 API。
- **开发与运维**。可使用 [E2B 兼容接口](docs/guides/e2b.zh-CN.md)或 [Python、TypeScript、Go、Rust 原生 SDK](sdk/README.zh-CN.md)。在控制台管理工作区配额，通过 Grafana 查看容量。

### 安装原生 SDK

[按语言选择一条命令，从公共包源安装，无需检出源码。](sdk/README.zh-CN.md)

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go@latest
cargo add opensandbox-sdk
```

[原生 Git API（v1.3.0）](sdk/README.zh-CN.md)使用沙箱内的 Git。下方 E2B 示例单独安装官方 SDK。

## 一条命令安装

准备一台启用 systemd 和 cgroup v2 的 Ubuntu 24.04 x86-64 专用服务器，预留 4 核 CPU、8 GiB 内存和 40 GiB 磁盘空间。安装器会启动 Docker Compose 服务和宿主机上的 gVisor Worker。

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v1.8.0/deploy/install-release.sh | sudo bash -s -- install v1.8.0
```

在服务器执行 `sudo opensandbox-release admin`，打开返回的私密链接，创建工作区并保存工作区 API Key。远程访问时先[建立 SSH 隧道](docs/quickstart.zh-CN.md)。

## 用 E2B 执行任务

在空目录中使用 Bash 和 Node.js 22.19 或更高版本执行以下命令。示例写入文件、统计行数，输出 `count=3` 后释放沙箱。

```bash
npm install --prefix . --ignore-scripts --save-exact e2b@2.68.0
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node --input-type=module <<'JS'
import { Sandbox } from 'e2b'

const url = 'http://127.0.0.1:18789'
const box = await Sandbox.create('node', {
  apiKey: process.env.E2B_API_KEY, apiUrl: url, sandboxUrl: url
})
try {
  await box.files.write('items.txt', '120\n80\n60\n')
  const result = await box.commands.run('wc -l < items.txt')
  console.log('count=' + result.stdout.trim())
} finally {
  await box.kill()
}
JS
unset E2B_API_KEY
```

运行[暂停与重连示例](tests/quickstart.mjs)，验证暂停后能否继续读取文件和解释器变量。

## 系统架构

[技术文档](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/architecture/) · [用户手册](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/prepare.html)

<img src="docs/diagrams/overview.zh-CN.svg" alt="OpenSandbox 运行时架构" width="900">

Rust 管控服务将会话调度到 Worker。Worker 通过 gVisor 隔离沙箱，每个沙箱拥有只读根文件系统和独立工作区。默认工作盘使用 tmpfs，删除沙箱前请导出重要文件。同池其他符合条件的 Worker 需要能访问检查点和恢复密钥，才能接管会话。

## 启动性能

![从发出请求到校验命令结果的中位耗时](site/benchmark.zh-CN.svg)

下表使用 v1.8.0 公开发布的 Worker 和配套镜像。各版本在同一台共享 Linux 主机（8 个逻辑 CPU）上分时测试，每项串行测 100 轮，单位为毫秒。除创建 API 和两种暂停外，均计时到首条命令执行完成并校验输出。原生 `firstCommand` 用一次请求，E2B 用两次。预热准备和镜像分发在计时前完成。

| 操作 | v1.7 P50 | v1.8 P50 | v1.8 P95 |
| --- | ---: | ---: | ---: |
| 预热创建，API 返回 | 43.94 | 11.87 | 21.05 |
| 预热创建并执行原生首命令 | 94.93 | 28.82 | 55.96 |
| 预热创建并执行 E2B 首命令 | 141.90 | 42.94 | 63.61 |
| 冷启动，已缓存镜像 | 388.98 | 167.59 | 231.29 |
| 在线分叉，单个子实例 | 707.96 | 260.65 | 343.20 |
| 完整暂停 | 126.43 | 56.16 | 82.05 |
| 完整恢复 | 363.94 | 209.99 | 275.25 |
| 浅休眠 | 21.23 | 8.27 | 19.51 |
| 浅休眠唤醒 | 97.12 | 32.74 | 60.14 |

首轮发布包达到 7/8 项 P50 目标。完整恢复耗时 209.99 ms，超过 200 ms 目标。[交错对照和全新安装](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/comparison-v1.8.0.json)分别达到 6/8 和 8/8，完整恢复分别为 233.25 和 192.73 ms。

本版按运行时性能专项发布。完整清单的 1,325 项中有 1,267 项通过，[其余 58 项](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/unverified-v1.8.0.zh-CN.md)包括 72 小时长稳和跨物理机接管。

[测试方法、P99 与目标达成情况](docs/benchmarks.zh-CN.md) · [安装包样本](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/installed-v1.8.0.json) · [源码构建样本](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json) · [v1.7 原始样本](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.7.0/runtime-v1.7.0.json)

[资源密度与状态成本](docs/benchmarks.zh-CN.md)覆盖四种负载、浅休眠、完整检查点和 10 路分叉。Python 组最高实测 24 个实例同时运行 60 秒，下一档超过配置的内存预算。

**管控面并发**。在较早的一轮独立测试中，8 个客户端交替请求 `/readyz` 和 `/v2/sandboxes`，持续 120 秒。7,655 次请求全部成功，P95 为 16 ms，P99 为 28 ms。此结果只涵盖[健康检查和列表查询](docs/endurance.zh-CN.md)。

在完成原生安装的专用测试机上运行 `sudo ./opensandbox benchmark`，测量[暂停、唤醒后的首次执行和并发限流](tests/benchmark.mjs)。另见[内存回收验证步骤](docs/memory-reclaim.zh-CN.md)。

## 应用场景

- [编程智能体](examples/coding_agent.py) — 修改模块，读取测试失败信息，修复后再次验证。
- [浏览器自动化](examples/browser_agent.py) — 操作沙箱内的测试页面并保存截图。
- [自定义工具链](examples/build_template.py) — 把项目依赖打包成可复用的模板。

## 文档

[文档中心](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/) · [部署](docs/deployment/README.zh-CN.md) · [运维](docs/operations/README.zh-CN.md) · [故障排查](docs/troubleshooting/README.zh-CN.md) · [实现原理](docs/implementation/README.zh-CN.md)

## 参与贡献

提交 [Issue](https://github.com/OpenSandbox-Labs/OpenSandbox/issues) 时请附上复现示例。修改运行时时，在 [tests/](tests/) 补充回归用例。可运行 `node tests/protocol.mjs` 离线检查协议。在专用 Ubuntu 测试机上执行 `sudo ./opensandbox test` 可运行完整回归，期间会启动服务并模拟故障恢复。

## 许可证

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) 限制 Anthropic 及其他被排除主体使用。第三方组件沿用[各自的许可证](web/THIRD_PARTY.txt)。
