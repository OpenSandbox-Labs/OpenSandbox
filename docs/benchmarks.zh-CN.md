# 沙箱启动压测

[English](benchmarks.md)

## 发布数据生成

README、两张对照图、官网和发布说明共用[计时索引](benchmarks/measurements.json)。每一列保留实测毫秒值，按最近秩计算 P50 和 P95。原生单请求与 E2B 双请求分别计时。首次完整验收用于主表，复测按时间另列。失败、缺失或未清理的启动轮次会拒绝导入，失败证据须随验收报告归档。密度报告保留各档结果，包括未通过档。

在仓库根目录，将同一次启动测试生成的 `startup-v16.json` 与 `inline-startup.json` 放进同一目录。按时间指定首轮及其后各复测目录，安装包用 `package`，源码构建用 `source`。密度可单独导入，一次指定本批全部报告。以下变量分别表示实测版本、首轮、复测目录和密度报告路径。

```bash
node tests/render-benchmarks.mjs --import "$VERSION" package "$FIRST" "$REPEAT"
node tests/render-benchmarks.mjs --baseline "$OLD_VERSION" package "$BASELINE"
node tests/render-benchmarks.mjs --memory "$VERSION" "$MEMORY_REPORT_DIR"
node tests/render-benchmarks.mjs --migration "$VERSION" "$MIGRATION_REPORT"
node tests/render-benchmarks.mjs --density "$VERSION" "$DENSITY_REPORT"
node tests/render-benchmarks.mjs --check
node tests/render-benchmarks.mjs --verify-v19
node tests/render-benchmarks.mjs --release
node tests/render-benchmarks.mjs --release zh
```

`--baseline` 可选，使用同机同构建类型的旧版本首轮作为对照。`--migration` 只接收双机实测通过的 `pressure-physical.json`。同机机制演练单列，不能导入为跨机成绩。

`--memory` 从目录读取 `bash tests/accept.sh share-v19` 和 `bash tests/accept.sh pressure-guard` 生成的 `share-v19.json` 与 `pressure-reclaim.json`。

## v1.9 资源密度与迁移

在两台独立的 8 核、32 GiB Linux 主机分别运行下列两组命令，每组独占一个验收空间。超卖值是该次实验的配置上限。保留默认安全水位，按需设置独立的 `OPENSANDBOX_REPORT_DIR`。短测在干净的验收空间按负载分别递增。每一档都清理沙箱并复核配额。最高通过档只说明该配置下的实测下界。

```sh
DENSITY_TARGET=idle DENSITY_CPU_OVERCOMMIT=8 DENSITY_BATCH=2 bash tests/accept.sh density-v19
DENSITY_TARGET=light DENSITY_MEMORY_OVERCOMMIT=2 bash tests/accept.sh density-v19
DENSITY_STEPS=8,16,32,64 DENSITY_HOLD_SECONDS=30 bash tests/accept.sh density-v19
```

空闲组每十秒输出一次，轻载组每秒对 64 KiB 数据做 16 次 SHA-256 再输出。每五秒核对实例和 Worker 心跳、cgroup 内存与 OOM。连续无输出超过 25 秒或 6 秒分别判定失败。每个实例还要达到预期输出次数的 80%。每实例增量取保持期间整机 `MemAvailable` 相对本档开始前降幅的中位数除以实例数，包含控制面和其他宿主活动。首输出 P95 含按批创建和进程启动。单独测量的预热首命令不参与此列。迁移按[压力管理指南](pressure-management.zh-CN.md)复现。

<!-- benchmarks -->
| 启动路径 | v1.8.0 P95 (ms) | v1.9.0 P95 (ms) | Δ |
|---|---:|---:|---:|
| 预热创建，API 返回 | 22.09 | 19.67 | -11.0% |
| 预热 + 原生首命令 | 64.89 | 65.85 | 1.5% |
| 预热 + E2B 首命令 | 89.38 | 81.35 | -9.0% |
| 缓存镜像冷启 | 251.99 | 240.21 | -4.7% |

两版均为源码构建，各路径串行 100 轮。Δ 表示 P95 相对旧版的变化。

**只读共享与回收**。同模板的两个实例和 10 个 Fork 逐页读取两个 8 MiB 文件。按 1 − ΣPSS / ΣRSS 计算，两份映射各节约约 91.67% 物理内存。另向固定规格实例加载 64 MiB 干净文件缓存，注入 73% 水位后，实测该实例 cgroup 内存净下降 52.7 MiB。

<!-- /benchmarks -->

## v1.8 运行时实测

在一台共享的 Linux 主机上，使用 gVisor systrap、0.5 vCPU 模板和本地缓存镜像，每项串行执行 100 次。主机有 8 个逻辑 CPU（Intel(R) Xeon(R) 6982P-C）和 30.4 GiB 内存。客户端使用 Node.js v22.22.0 和 E2B Code Interpreter 2.8.3。各版本使用各自的镜像，宿主负载可能变化。表中的目标只适用于本次测试的 P50。

**首轮发布包测试达到 7/8 项 P50 目标。** 完整恢复从连接到校验命令输出耗时 209.99 ms，超过 200 ms 目标。源码构建在另一时段测得 174.26 ms，8 项均达标。两组各 800 次功能校验全部通过。E2B 预热首命令是补充读数，与预热创建共用同一批样本。

| 操作（毫秒） | v1.7 P50 | 源码 P50 | 发布包 P50 | 发布包 P95 | 发布包 P99 | P50 目标 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 预热创建，API 返回 | 43.94 | 9.91 | 11.87 | 21.05 | 25.38 | &lt; 20 |
| 预热创建并执行原生首命令 | 94.93 | 26.75 | 28.82 | 55.96 | 65.52 | &lt; 50 |
| 预热创建并执行 E2B 首命令 | 141.90 | 41.43 | 42.94 | 63.61 | 68.76 | — |
| 冷启动，已缓存镜像 | 388.98 | 140.03 | 167.59 | 231.29 | 244.79 | &lt; 200 |
| 在线分叉，单个子实例 | 707.96 | 233.21 | 260.65 | 343.20 | 364.37 | &lt; 300 |
| 完整暂停 | 126.43 | 64.94 | 56.16 | 82.05 | 96.56 | &lt; 80 |
| 完整恢复 | 363.94 | 174.26 | 209.99 | 275.25 | 297.51 | &lt; 200 |
| 浅休眠 | 21.23 | 6.59 | 8.27 | 19.51 | 24.33 | &lt; 10 |
| 浅休眠唤醒 | 97.12 | 24.62 | 32.74 | 60.14 | 76.93 | &lt; 50 |

预热创建只计到 API 返回，两种暂停均计到状态回读。其余项目都计到校验首条命令的输出。每组包含 700 次生命周期操作和 100 次原生首命令。计时不含镜像分发、预热补池和轮次之间的配额等待。配额等待在[源码测试](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json)中共 175.8 秒，在[发布包复测](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/installed-v1.8.0.json)中共 157.4 秒。源码数据的 `diagnostics.quota` 还保留了开发期间第 18 轮出现的 5 组限流及复测结果。

本版按运行时性能专项发布。完整清单的 1,325 项中有 1,267 项通过，[其余 58 项](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/unverified-v1.8.0.zh-CN.md)包括 72 小时长稳和跨物理机接管。

### 发布包复测与波动

同一台机器的不同测试时段，耗时波动明显。我们把源码构建和发布包各分成 10 批，每批 10 轮，交替测试。固定运行目录、gVisor 和控制程序，两组各使用配套的 Worker 和缓存镜像。再按下文命令从空目录搭建发布包环境，独立运行 100 轮。三组各 800 次功能校验全部通过。

| 操作（P50，毫秒） | 交错测试 · 源码 | 交错测试 · 发布包 | 全新安装 · 发布包 |
| --- | ---: | ---: | ---: |
| 预热创建，API 返回 | 15.18 | 14.62 | 10.71 |
| 预热创建并执行原生首命令 | 35.83 | 34.71 | 43.46 |
| 预热创建并执行 E2B 首命令 | 39.04 | 39.41 | 42.47 |
| 冷启动，已缓存镜像 | 204.40 | 194.67 | 145.08 |
| 在线分叉，单个子实例 | 289.40 | 294.18 | 257.57 |
| 完整暂停 | 52.33 | 53.00 | 57.54 |
| 完整恢复 | 242.68 | 233.25 | 192.73 |
| 浅休眠 | 10.47 | 10.01 | 7.01 |
| 浅休眠唤醒 | 27.63 | 28.40 | 37.94 |
| 达到的 P50 目标 | 5/8 | 6/8 | 8/8 |

交错测试中，发布包和源码的完整恢复耗时分别为 233.25 和 242.68 ms。分时测试的差距没有稳定复现。同一发布包在全新安装后完整恢复为 192.73 ms，三分支 Fork 的 6 轮中位数为 584.42 ms。共享主机还有其他负载，这些结果不足以把差异归因于打包方式。[分批对照和全新安装原始数据](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/comparison-v1.8.0.json)包含每批次的时间、CPU 等待和原始结果。

### 分叉与暂停

源码构建中，单分支 Fork 的服务端中位耗时分为捕获 55、恢复 126、收尾 3 毫秒。分段分位数不能直接相加。另做 6 轮三分支测试，父实例有 32 MiB Python 数据，计时至三个子实例全部返回正确结果。v1.7 中位耗时 921.98 毫秒，v1.8 源码构建为 544.71 毫秒，发布包为 687.15 毫秒。测试逐一核对父子内存与文件，详见[分叉实现](implementation/runtime.zh-CN.md#从运行中的实例分叉)。

为定位完整暂停退化，分别用 v1.6、v1.7 的发布包在首条命令后立即暂停 16 次，中位耗时为 74.49 和 106.23 毫秒。在 v1.7 上让实例先空闲 140 毫秒再开始计时，中位耗时降为 75.36 毫秒。另一组跟踪中 v1.7 的 8 次完整暂停都观察到 cgroup CPU 限流。可用 CPU 时间影响了检查点耗时。空闲对照只用于定位，正式样本没有这段等待。

### 同机交错对照

v1.7 基线与 v1.8 源码构建的百轮测试时段不同。另按 v1.7、v1.8、v1.8、v1.7 的顺序重复两组，每批 6 轮，各 24 轮。下表列出这次对照的 P50。完整分布见 [v1.8 数据](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json)的 `comparison` 和 [v1.7 历史基线](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.7.0/runtime-v1.7.0.json)。

| 操作（毫秒） | v1.7 | v1.8 |
| --- | ---: | ---: |
| 预热创建，API 返回 | 27.24 | 11.17 |
| 预热创建并执行 E2B 首命令 | 88.01 | 43.23 |
| 冷启动，已缓存镜像 | 310.70 | 155.07 |
| 在线分叉，单个子实例 | 586.31 | 232.90 |
| 完整暂停 | 112.98 | 63.93 |
| 完整恢复 | 282.18 | 161.59 |
| 浅休眠 | 16.20 | 6.93 |
| 浅休眠唤醒 | 94.70 | 20.62 |

### 并发命令

在两个工作区分别测试 4 个和 26 个常驻沙箱，每种规模共发出 10、50、100 三批请求，下表列出最后一批。每个沙箱同时最多受理四条命令。429 表示请求被拒绝，延迟只统计输出正确的请求。

| 实例数 | 请求 | 成功 | 429 | 其他错误 | 成功 P95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 100 | 17 | 83 | 0 | 138.11 |
| 26 | 100 | 100 | 0 | 0 | 333.29 |

## 复现实测

要复测 v1.8.0 公开安装包，在独立的 Ubuntu 24.04 amd64 测试机上准备一份全新检出的 `v1.8.0` 源码，安装 Docker Compose、Node.js 22、curl、libpython3.12 和 umoci。用 root 从仓库根目录执行以下命令，校验 Worker，展开它自带的 OCI 镜像并启动测试依赖。

```bash
set -eu
archive=opensandbox-worker-linux-amd64.tar.gz
curl -fL --retry 3 -o "$archive" "https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/$archive"
echo "855866ec0d9238737f3eea268a452269901126da54cb55a3b42178878c7c3bbe  $archive" | sha256sum -c -
tar -xzf "$archive" --wildcards .cache/runsc .cache/runsc-control .cache/image '.cache/oci/*' target/debug/opensandbox
image=$(cat .cache/image)
mkdir -p .cache/images
umoci unpack --image "$PWD/.cache/oci/$image:runtime" .cache/benchmark-bundle
mv .cache/benchmark-bundle/rootfs ".cache/images/$image"
npm ci --prefix tests --ignore-scripts
bash deploy/deps.sh up
```

请保留发布包中 `.cache/runsc` 的执行权限（0755），以便非特权进程运行它。为便于对照，压测沿用 v1.8.0 测试锁文件中的依赖版本。新接入的客户端请按[快速开始](quickstart.zh-CN.md)安装。

接着跳至下方的 `SAMPLES=100` 命令。前三项分别复测生命周期、原生首命令和三分支 Fork。

若从源码复现 v1.8，请在独立的 Ubuntu 24.04 amd64 测试目录里准备依赖，启动 PostgreSQL 和 Redis，再按下列方式构建。测试脚本固定从 `target/debug` 启动服务，这一步会将该目录中的可执行文件替换为发布构建。gVisor 控制程序需要 Go 1.26.3 或更高版本，预编译 Worker 已包含它。

```bash
export PYO3_PYTHON=/usr/bin/python3.12 CARGO_PROFILE_RELEASE_LTO=false CARGO_INCREMENTAL=0
bash deploy/build-control.sh
bash deploy/build-guest.sh --release
export OPENSANDBOX_GUEST="$PWD/guest/target/release/opensandbox-guest"
OPENSANDBOX_TOOLCHAINS=1 OPENSANDBOX_BROWSER=1 bash deploy/rootfs.sh
cargo build --locked --release --bin opensandbox
install -Dm755 target/release/opensandbox target/debug/opensandbox
```

在已准备好依赖的独立 Linux 验收环境，从仓库根目录执行下列专项。报告默认写入 `.cache/`。

```bash
SAMPLES=100 bash tests/accept.sh startup-v16
SAMPLES=100 bash tests/accept.sh inline-startup
SAMPLES=6 bash tests/accept.sh fork-batch
OPENSANDBOX_REPORT_DIR="$PWD/.cache/burst-4" bash tests/accept.sh startup-burst
OPENSANDBOX_REPORT_DIR="$PWD/.cache/burst-26" BURST_PROVISION=1 bash tests/accept.sh startup-burst
DENSITY_WORKLOADS=base,python,node,browser DENSITY_STEPS=1,2,4,8,16,32 DENSITY_HOLD_SECONDS=10 bash tests/accept.sh density
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

- `startup-v16.json` 保留套件旧名。每轮依次验证已缓存镜像冷启、预热、单分叉、完整暂停与恢复、浅休眠与唤醒。创建和恢复记录两次读数，先记 API 返回时间，再记首条命令校验成功的总耗时。暂停从发请求计至 GET 确认状态。表格按成功样本的最近秩计算，失败、清理错误和跳过须单列。
- 默认每分钟允许新增 60 核。开始新一轮前为最多 8 次 0.5 核准入留足余量，配额等待时间单独记入 `admission.quotaWaitMs`。单次请求不暂停计时，不重试失败样本。
- `inline-startup.json` 单测原生 `firstCommand`。一次 POST 完成预热创建并返回输出。E2B 的 `create` 和 `commands.run` 是两次调用，独立统计。
- `fork-batch.json` 使用已在 Python 中写入 32 MiB 数据的父实例。每轮并行派生 3 个子实例，计时至三条命令全部返回正确结果，再分别改写并核对四个实例的内存和文件。
- `startup-burst.json` 使用两个工作区、四个常驻沙箱，分别同时发出 10、50、100 个命令请求。成功延迟、429 和其他错误分开计数。每轮结束后逐个校验实例。
- 设置 `BURST_PROVISION=1` 后在隔离空间申请配额，用 26 个 0.25 核、192 MiB 实例分担请求，要求所有请求成功。单实例最多同时受理四个请求。
- `density.json` 逐级增加运行中的实例。以保持期宿主 MemAvailable 降幅中位数估算总增量，再将相邻档增量之差除以新增实例数，得到 `marginalPhysicalBytes`。其他进程及页缓存会引入噪声，负值保留。最高通过档仅代表该硬件、负载和保持期的实测下界，触及宿主或节点限制时停测。
- `lazy-sdk.json` 在同机 MinIO 上逐轮重新挂载，`network` 记录首条命令完成前镜像正文的实际传输字节。需要 rclone 和 mkfs.erofs。

PR 和发布流水线用安装包执行 12 轮串行生命周期测试，保留 `startup.json`。与最近其他稳定版本的 CPU、架构、核数、运行时、模板及采样条件匹配时，任一阶段 P50 同时增加超过 35% 和 50 ms 将阻断镜像、Worker 和 SDK 发布。环境不匹配时只报告结果。托管机器的 P95 和 P99 仅展示，以上专项在独立主机运行。

## v1.6 单机对照

在同一台共享 Linux 主机上，用相同镜像依次运行 v1.5.1 和 v1.6.0 的优化构建。每项串行 12 轮，P99 为样本最大值。计时从 E2B SDK 请求发出到首条命令返回并校验内容，暂停计至状态查询确认。恢复校验文件连续性。同期有其他测试负载，结果仅供复现。

| 路径 | v1.5.1 P50 / P99 (ms) | v1.6.0 P50 / P99 (ms) |
|---|---:|---:|
| 本地镜像 | 446.64 / 609.65 | 422.70 / 505.48 |
| 预热池命中 | 165.74 / 341.96 | 170.97 / 298.40 |
| Fork | 839.59 / 1008.64 | 777.37 / 906.05 |
| 完整暂停 | 119.90 / 145.36 | 99.54 / 134.50 |
| 完整恢复 | 474.73 / 595.17 | 430.91 / 531.40 |
| 浅休眠 | 32.93 / 44.08 | 27.59 / 32.02 |
| 浅唤醒 | 123.71 / 253.82 | 111.24 / 220.41 |

预热创建接口 P50 从 48.10 ms 降至 44.66 ms，但首条命令 P50 上升了 5.23 ms。完整暂停和恢复、Fork 与两种启动路径都未同时达到 P50 和 P99 目标。

另做 10 轮同机 MinIO + rclone 只读挂载测试，每轮重新挂载。586 MiB EROFS 镜像在首条命令完成前最多传输 103.4 MiB 镜像正文，P50 为 1576 ms，P99 为 1838 ms。未达到 500 ms 中位目标。此测试不包含首次制镜，也不能代表跨机网络。

[原始样本](benchmarks/startup-v16.json) · `SAMPLES=100 bash tests/accept.sh startup-v16` · `LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh`

先按[快速开始](quickstart.md)启动服务。在独立测试工作区准备允许创建、执行、暂停、连接、分叉和删除的密钥。每个并发客户端至少预留两个沙箱名额。压测会占用配额，可能产生费用。在仓库根目录使用 Bash 和 Node.js 22 或以上版本执行。

```bash
npm ci --prefix tests
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" OPENSANDBOX_URL=http://127.0.0.1:18789 \
  TEMPLATE=base SAMPLES=10 CONCURRENCY=1 node tests/startup-benchmark.mjs > startup.json
unset E2B_API_KEY
cat startup.json
```

远程运行使用可信 HTTPS 地址。清除密钥变量前查看 Node 退出码。任一步失败返回 1，逐行检查失败阶段和清理错误。超时或中断后到工作区检查残留实例。公开报告前清除清理错误中的实例 ID。

## 统计口径

- 每个客户端完成一轮才开始下一轮。SAMPLES 为所有客户端合计轮数，保留首轮。记录 Git 版本、服务端与执行节点硬件、运行时、预热池配置、模板摘要、缓存状态、配额和网络路径。同配置重复运行，用服务端命中记录区分冷启动与预热样本，分组报告。
- 按客户端实际耗时计毫秒。创建计至 SDK 返回，首条命令写入并读回随机标记，createToResult 从创建开始计至命令完成且结果通过校验。暂停采用 SDK 默认配置。恢复测量 connect，分叉测量从恢复后的父实例创建一个子实例。分别另计读回标记的时间。文件接续无法单独证明内存恢复。
- 各阶段独立统计成功调用，后续失败仍保留前序成功样本。升序排列后，p50、p99 取样本数乘对应分位数向上取整的名次。没有成功样本的阶段不显示。10 轮只适合冒烟检查，少于 100 个样本时 p99 即最大值。比较尾延迟建议采集数百至数千个样本并披露失败情况。
- cyclesPerSecond 用成功且清理完成的轮数除以总秒数，耗时包含失败和清理。该指标反映混合工作负载吞吐量。在配额内分批提高并发，观察饱和点。
- clientHost 记录压测机整机平均繁忙 CPU 核数、起始与峰值已用内存字节数。每 250 毫秒采样一次内存，包含缓存及其他进程，可能遗漏短时峰值。服务端资源归因需另采执行节点和管控层指标。

## 对比启动路径

在已安装本地 Worker 和测试依赖的专用 Linux 测试机上执行 `sudo bash tests/accept.sh local-startup`。脚本交替测试本地镜像、预热进程、文件系统快照三条路径各 12 轮，核对预热实例 ID 和快照文件。结果保存在 `.cache/local-startup.json`。计时截止到首次收到标准输出，不含预热准备时间，与上面完整命令执行的口径不同。

对于周期性流量，在模板预热设置中配置需求窗口和预测周期。例如窗口为 60 秒、周期为 3600 秒时，系统统计过去三个小时中对应未来一分钟的创建量，取中位数。预测值与近期用量取较大值，再按 minIdle 和 maxIdle 限制。周期不得短于窗口的两倍，最长一天。手动调整后停止预测。

## 分支与恢复

`POST /sandboxes/{id}/fork` 只制作一次快照，并行派生最多 20 个子实例。每个分支独立检查配额，使用前逐项检查 SDK 返回结果。创建结束后临时快照会回收。需要反复回到同一执行点时，请先创建具名快照。

OpenSandbox 扩展接口 `GET /sandboxes/{id}/lineage` 返回 `nodes`，各节点包含 id、kind、parentID、state 和创建时间。已删除的分叉点只保留来源关系，无法用于恢复。绑定单实例或单模板的密钥不能查询整棵树。设置了权限范围的密钥需要同时具备 read 和 snapshots 权限。历史实例可能缺失已删除的分叉点。

检查点校验和解密完成后，支持的 runsc 可在后台加载未压缩内存页。在 Worker 设置 `OPENSANDBOX_LAZY_RESTORE=0` 可切回同步加载。文件系统支持时使用写时复制，tmpfs 工作盘仍需复制。镜像按需读取另需配置[共享存储](lazy.zh-CN.md)。

## v1.4 单机实测

在同一台共享 Linux 主机上先运行 v1.3.0，再运行 v1.4.0。主机有 8 个逻辑 CPU、约 30.4 GiB 内存，使用 gVisor，每组串行 12 轮。[启动原始数据](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/local.json)包含两个版本各 36 条记录。

| 路径 | 创建 P50（ms） | 首输出 P50（ms） | 创建 P95（ms） |
| --- | ---: | ---: | ---: |
| 预热池 | 45.6 → 42.9 | 132.6 → 100 | 61.7 → 74.7 |
| 已缓存镜像 | 252.9 → 215.4 | 431.1 → 386.8 | 382.5 → 276.3 |
| 文件系统快照 | 272.3 → 233.5 | 412.4 → 374.4 | 315.6 → 273.3 |

非交互命令启动时，客体最多用 4 ms 等待首段输出，命中后随进程标识一起返回。旧镜像仍可通过日志游标续读。共享主机负载会变化，12 个样本的 P95 就是最大值。这次预热创建 P95 上升，不能据此承诺尾延迟改善。

### 资源密度

在配置好依赖的独立 Linux 测试目录中以 root 运行。需要 cgroup v2、PSI 和带 Chromium 的镜像。测试会在临时命名空间调整并发槽位并审批测试配额。

```bash
DENSITY_WORKLOADS=base,python,node,browser DENSITY_STEPS=1,4,8,16,24,32 DENSITY_HOLD_SECONDS=5 bash tests/accept.sh density
STATE_COST_FORKS=10 bash tests/accept.sh state-cost
```

| 负载 | 通过的最高档 | 每实例内存 P50（MiB） | 每秒就绪数 |
| --- | ---: | ---: | ---: |
| Shell | 24 | 32.7 | 2.56 |
| Python | 24 | 35.6 | 2.49 |
| Node.js | 24 | 39.9 | 1.80 |
| Chromium | 8 | 61.7 | 3.27 |

[密度原始数据](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/density.json)按最多四路启动，写入 1 MiB 工作文件，收到心跳后保持整档 5 秒，逐秒采集实例 cgroup 的 `memory.current`，包含缓存和 tmpfs。该值不能代表整机增量或纯空闲开销。每秒就绪数包含启动业务和等待心跳，浏览器检查进程存活和 Shell 心跳，不含网页渲染。不同负载的心跳启动时间不同。每档核验配额和实例目录回收。

另用 `DENSITY_WORKLOADS=python DENSITY_STEPS=24 DENSITY_HOLD_SECONDS=60 bash tests/accept.sh density` 复测。24 个实例保持 60 秒并回收，1440 个内存采样的 P50 为 36.5 MiB，P95 为 40.2 MiB。见原始数据中的 `sustained`。

测试节点内存预算为 6144 MiB，普通实例预留 256 MiB，浏览器预留 768 MiB。普通组 32 档和浏览器 16 档在启动前触及限制。表中数据只能证明短时并发，不能外推单机物理极限。

### 暂停、恢复与分叉

[状态实测](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/state-cost.json)每档一次。Python 写入指定大小的字节数组，重连后核对内存和文件。首次结果从发起连接计至 Python 返回校验值。

| 模式 | 额外负载（MiB） | 暂停（ms） | 连接（ms） | 首次结果（ms） |
| --- | ---: | ---: | ---: | ---: |
| 浅休眠 | 1 | 42 | 36 | 144 |
| 完整检查点 | 1 | 254 | 593 | 780 |
| 完整检查点 | 16 | 294 | 641 | 821 |
| 完整检查点 | 64 | 647 | 895 | 990 |

从 1 MiB 负载的父实例派生 10 个分支耗时 6679 ms，父子 cgroup 合计增加 398.2 MiB。逐个修改分支的文件和解释器变量，核对相邻分支及父实例保持原值。

正式版在 GitHub Actions 上从安装包运行 12 轮串行测试，并将 `startup.json` 附到 Release。该测试以首条命令完成并校验结果为准，与上面的首输出口径不同。仅在上版环境和测试参数一致时展示 P50 差异。

## 同节点的模板内存共享

Worker 按顺序核对 OCI 层描述和根文件系统摘要列表。配置不同但文件树相同的版本可在同一文件系统上硬链接只读文件，分别保留镜像配置。按需挂载的镜像不作为硬链接来源。索引失效或不能链接时重新解包。已有的重复目录不会就地改写。

在新版内置 Python 模板中，把不含秘密的静态资料放入应用制品的 `/app` 或 `/deps`。假设 `/deps/table.bin` 至少一页，下面的代码读取共享数据，并为本实例单独修改第一页。

```python
import mmap
from opensandbox_memory import open_asset

path = "/deps/table.bin"
with open_asset(path) as table:
    original = table[0]
    with open_asset(path, copy_on_write=True, offset=0, length=mmap.PAGESIZE) as patch:
        patch[0] = original ^ 1
        assert table[0] == original
        assert patch[0] != original
```

默认只读，`offset` 按页对齐，`length=0` 映射到文件末尾。修改仅在私有视图内可见，关闭即丢弃。要保留结果请另写工作盘。处理大块数据可用 `memoryview`，在关闭映射前先释放视图。整段切片、`read()` 和反序列化都会产生独立副本。旧模板要用新基础镜像重建。此能力不合并用户堆、密钥、工作盘或不同节点的物理内存，不降低实例配额。

在独立 Linux Worker 上运行 `SHARING_FORKS=10 bash tests/accept.sh sharing`。需要能读取宿主机的 `/proc/*/smaps`。另用 `node tests/incremental-image.mjs` 验证换版文件复用和失效回退。

[原始样本](benchmarks/sharing.json)来自两个同模板实例和其中一个实例的十个分支。每个实例读满 16 MiB，按实例取一次目标文件映射，避免重复统计 systrap 共享地址空间的任务。12 个映射的 RSS 相加为 192 MiB，按共享比例分摊的 PSS 合计约 16 MiB。修改一个字节并完整暂停恢复后，整文件私有映射仍共享 14 MiB，单页私有窗口方案保留完整的 16 MiB 共享视图。另将文件读入每个 Python 堆，12 个 cgroup 的 `memory.current` 合计增加 194.3 MiB，包含运行时开销。这是单次文件映射实验，不能按同样比例推算整机容量。
