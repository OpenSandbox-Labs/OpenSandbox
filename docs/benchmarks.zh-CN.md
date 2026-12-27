# 沙箱启动压测

[English](benchmarks.md)

## v1.7 性能回归

在已准备好依赖的独立 Linux 验收环境，从仓库根目录执行下列专项。报告默认写入 `.cache/`。

```bash
SAMPLES=100 bash tests/accept.sh startup-v16
bash tests/accept.sh startup-burst
BURST_PROVISION=1 bash tests/accept.sh startup-burst
DENSITY_WORKLOADS=base,python,node,browser DENSITY_STEPS=1,2,4,8,16,32 DENSITY_HOLD_SECONDS=10 bash tests/accept.sh density
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

- `startup-v16.json` 沿用上版的测试入口，分别记录 API 返回及结果校验的 P50、P95、P99。v1.7 中位目标为预热创建 20 ms、预热至首条命令 80 ms、本地镜像 250 ms、Fork 300 ms、暂停 80 ms、恢复 250 ms、浅休眠 15 ms、浅唤醒 80 ms。失败与跳过均不算达标。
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
