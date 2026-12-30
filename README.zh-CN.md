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

- **[只读镜像文件共享](docs/implementation/distribution.zh-CN.md)**。主干所有模板都使用[签名镜像分发](docs/distribution.zh-CN.md)。同一工作区的模板可复用内容相同、路径不同的文件。公共模板在独立的共享域内复用。
- **首条命令**。可[在创建请求中直接执行命令](docs/diagnostics.zh-CN.md)，设置超时并检查退出状态。
- **[镜像加载](docs/lazy.zh-CN.md)与启动**。单机默认挂载完整的本地内容包，接入对象存储的远端 Worker 默认按需读取缺块。Worker 按近期需求补充预热池，可在[控制台](docs/diagnostics.zh-CN.md)查看启动各阶段耗时。
- **并行分支**。通过 E2B `fork()` 从同一个执行点派生多个独立沙箱，按分支处理错误并查询来源。[复现启动与克隆测试](docs/benchmarks.zh-CN.md)。
- **模板内存共享**。同节点的沙箱和分支可映射同一份只读数据，局部修改使用私有窗口。[Python 示例与内存实测](docs/benchmarks.zh-CN.md#同节点的模板内存共享)。
- **环境复用**。[用 Dockerfile 构建模板](docs/template-builds.zh-CN.md)、[导入 Docker 镜像](docs/docker-images.zh-CN.md)或提供 [OCI 布局](docs/templates.zh-CN.md#直接导入)。导入默认开启。工作区策略允许时，工作区所有者或持有完整工作区权限 API 密钥的客户端可以导入兼容镜像。平台将标签固定到镜像摘要，执行配置的初始化命令，通过就绪检查后再发布模板。
- **[持久卷](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/volumes.html)**。每个沙箱有独立工作盘。要在删除实例后保留文件，请把文件写入挂载卷。镜像共享不处理这两类写入。
- **会话弹性**。Worker 在设定范围内调整 CPU 和内存。短暂等待时冻结进程，长时间暂停时将内存和工作盘写入加密检查点。
- **内存压力保护**。按节点池设置 CPU、内存和磁盘超卖上限。节点内存吃紧时，[自动迁移空闲沙箱](docs/pressure-management.zh-CN.md)到兼容节点。迁移通过检查点和恢复保留沙箱 ID、进程状态和工作盘，执行会短暂停顿。
- **网络与凭证**。[出站代理](docs/networking.zh-CN.md)仅向匹配规则的 HTTP(S) 请求注入凭证，智能体代码无需读取密钥即可调用 API。
- **开发与运维**。可使用 [E2B 兼容接口](docs/guides/e2b.zh-CN.md)或 [Python、TypeScript、Go、Rust 原生 SDK](sdk/README.zh-CN.md)。在控制台管理工作区配额，通过 Grafana 查看容量。

### 安装原生 SDK

[按语言选择一条命令，从公共包源安装，无需检出源码。](sdk/README.zh-CN.md)

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2@latest
cargo add opensandbox-sdk
```

[原生 Git API（v1.3.0）](sdk/README.zh-CN.md)使用沙箱内的 Git。下方 E2B 示例单独安装官方 SDK。

## 一条命令安装

下方命令安装已发布的 **v2.0.0**，该版本需手动启用签名分发。体验主干请[从源码构建](docs/compose.zh-CN.md)，使用旧模板前请先[迁移已有镜像](docs/distribution.zh-CN.md#升级已有资源池)。

准备一台启用 systemd 和 cgroup v2 的 Ubuntu 24.04 x86-64 专用服务器，预留 4 核 CPU、8 GiB 内存和 40 GiB 磁盘空间。安装器会启动 Docker Compose 服务和宿主机上的 gVisor Worker。

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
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

[技术文档](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/architecture/) · [用户手册](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/) · [配置速查](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/configuration/)

<img src="docs/diagrams/overview.zh-CN.svg" alt="OpenSandbox 运行时架构" width="900">

Rust 管控服务将会话调度到 Worker。Worker 通过 gVisor 隔离沙箱，每个沙箱拥有只读根文件系统和独立工作区。主干用 ComposeFS 将路径映射到 EROFS 内容包，读取时由 dm-verity 校验数据块。默认工作盘使用 tmpfs，删除沙箱前请导出重要文件。同池其他符合条件的 Worker 需要能访问检查点和恢复密钥，才能接管会话。

## 启动性能

<!-- distribution -->
**v2.0.0 按需启动**。同可用区的两台 Worker 已缓存镜像，每轮清空第三台的分发缓存。含 10 GiB 文件的模板，原生首命令验证文件大小并返回结果，10 次串行 P50 为 **898 ms**，P95 为 946 ms。返回前网卡接收量最高为 10 GiB 的 1.05%。另测完整补齐增量包，双节点直连使内容包与大校验树回源量减少 99.22%。 [测试方法与限制](tests/distribution/README.zh-CN.md) · [原始样本](docs/benchmarks/distribution-v2.0.0.json)
<!-- /distribution -->

<!-- benchmarks -->
![从发出请求到校验命令结果的中位耗时](site/benchmark.zh-CN.svg)

v1.9.0 源码构建首轮每项串行 100 次。计时单位为毫秒。除创建 API 和暂停状态确认外，均计至首条命令输出校验完成。原生接口一次请求，E2B 两次。预热准备和镜像传输不计入。对照为 v1.8.0 源码构建。 Linux 单机，8 个逻辑 CPU，30.4 GiB 内存。

| 操作 | v1.8.0 P50 | v1.8.0 P95 | v1.9.0 P50 | v1.9.0 P95 |
| --- | ---: | ---: | ---: | ---: |
| 预热创建，API 返回 | 14.98 | 22.09 | 15.62 | 19.67 |
| 预热 + 原生首命令 | 43.95 | 64.89 | 45.50 | 65.85 |
| 预热 + E2B 首命令 | 53.65 | 89.38 | 52.22 | 81.35 |
| 缓存镜像冷启 | 171.09 | 251.99 | 182.09 | 240.21 |
| 在线分叉，单个子实例 | 275.02 | 318.98 | 271.78 | 324.66 |
| 完整暂停 | 49.75 | 71.82 | 49.32 | 69.63 |
| 完整恢复 | 224.29 | 268.49 | 219.18 | 262.18 |
| 浅休眠 | 18.36 | 23.41 | 18.49 | 24.38 |
| 浅唤醒 | 33.78 | 44.79 | 33.29 | 42.94 |

**只读共享与回收**。同模板的两个实例和 10 个 Fork 逐页读取两个 8 MiB 文件。按 1 − ΣPSS / ΣRSS 计算，两份映射各节约约 91.67% 物理内存。另向固定规格实例加载 64 MiB 干净文件缓存，注入 73% 水位后，实测该实例 cgroup 内存净下降 52.7 MiB。

**v1.9.0 单机密度**。每档独立测试，按整机可用内存的中位变化估算单实例开销。短测不代表持续容量。

| 负载与开测时间 (UTC) | 核 / MiB | CPU / 内存上限倍率 | 创建批量 | 启动 / 通过 / 计划 | 保持秒数 | MiB / 实例 | 首输出 P95 (ms) | OOM Kill | 结果 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 轻载 Python · 12-28 10:52 | 0.25/128 | 3.13× / 2× | 4 | 100/100/100 | 3600 | 23.55 | 1018 | 0 | 通过 |
| 轻载 Python · 12-28 12:45 | 0.25/128 | 3.13× / 2× | 4 | 100/100/100 | 3600 | 21.01 | 859 | 0 | 通过 |
| 空闲 Python · 12-28 11:31 | 0.25/128 | 8× / 1× | 2 | 200/200/200 | 3600 | 24.25 | 954 | 0 | 通过 |

一小时测试期间，主机 CPU PSI some（十秒均值的中位数）为 轻载 Python · 12-28 10:52 53.6% / 轻载 Python · 12-28 12:45 44.29% / 空闲 Python · 12-28 11:31 68.39%。测试时出现 CPU 排队，以上容量仅适用于对应负载。

**双机压力迁移**。两台独立云主机，Worker 父级 cgroup 施加匿名内存负载，10 次交接。客户端成功响应间隔 P50 / P95 为 4402 / 4903 ms，迁移总耗时为 5332 / 5682 ms。每 50 ms 探测一次，间隔包含网络和采样开销。显式 SDK 重连 0 次。

共 970 次状态探测，249 次未确认实例可执行，其中 6 次请求出错。外部长连接可能需要重连。

[测试方法与历史结果](docs/benchmarks.zh-CN.md) · [计时样本](docs/benchmarks/measurements.json)
<!-- /benchmarks -->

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
