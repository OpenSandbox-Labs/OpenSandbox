# v1.9 节点内存压力管理

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](pressure-management.md)

资源池停止接单或空闲沙箱换了节点时，可按本文排查。**带状态迁移会暂停执行。** Worker 保存内存和工作盘，再由新节点用同一个沙箱 ID 恢复。客户端可能遇到短暂中断。操作结果不明确时，先查会话状态，再决定是否重试。

## 配置资源池

1. 在管理员控制台打开资源池，记录当前策略，查看各节点的压力阶段和可用内存。只有 root 管理员能修改策略，运维人员可查看。租户资源池列表不展示策略、节点详情或涉及其他工作区的事件标识。
2. 编辑「内存压力保护」，建议先选「仅观察」核对信号，再开启自动执行。**新策略默认使用 `auto`**。已有资源池可在已登录的管理员会话中按下例修改，请替换资源池 ID。

```http
PATCH /admin/api/pools/pool-local
Content-Type: application/json
X-OpenSandbox-Session: <admin-session>

{
  "reason": "启用迁移前观察内存压力",
  "pressurePolicy": {
    "mode": "observe",
    "triggerPercent": 85,
    "stopPercent": 75,
    "maxConcurrent": 1,
    "cooldownSeconds": 300,
    "pauseOnNoTarget": true
  }
}
```

3. 通过 `GET /admin/api/pools` 回读该池的 `pressurePolicy`。确认满足下文的迁入条件后，发送包含变更原因和 `"pressurePolicy":{"mode":"auto"}` 的 PATCH 请求。未提交的字段保持原值。需要停止新的自动处置时，切回 `observe` 并检查已开始的迁移。演练结束后恢复原策略。

| 字段 | 默认值 | 运维含义 |
| --- | --- | --- |
| `mode` | `auto` | `auto` 自动执行并记录压力阶段变化。`observe` 记录压力变化和告警，不自动减载。`off` 同时停用这些阶段事件和告警。三种模式都保留采样和调度安全检查。 |
| `triggerPercent` | 85 | 整数 70–90。预测可能提前触发迁移。达到 90% 时优先暂停。 |
| `stopPercent` | 75 | 整数，至少 50 且低于触发水位。降到该值以下且不再满足触发或预测条件后，退出迁移状态。 |
| `maxConcurrent` | 1 | 整数 1–16。每个源 Worker 单独限制并发减载任务数。每次新采样最多启动一个任务。 |
| `cooldownSeconds` | 300 | 整数 0–86400。迁移成功后，冷却期内不会再次迁移。水位达到 90% 时，仍可完整暂停允许自动暂停的空闲会话。 |
| `pauseOnNoTarget` | `true` | 找不到迁移目标时允许完整暂停，要求会话已开启自动暂停。设为 false 不会关闭独立的危急暂停阶段。 |

## 判断节点压力

查看资源池响应中的 `nodes[].health.memoryPressure`。Worker 约每两秒采样一次，结合宿主机 `MemAvailable`、内存 PSI 和 Worker 所在的 cgroup v2 层级，包括有限的 `memory.high` 和 `memory.max`。单个沙箱触及自身限额不会单独触发整机迁移。`usedPercent` 取各层最高使用率，`totalBytes` 和 `availableBytes` 分别取最小值，可能来自不同层级。判断水位请直接读取上报的使用率。

按表格从上到下判断，以首次命中的条件为准。阶段只反映处置决策，完成情况看事件。在 `auto` 模式下，节点受压时固定规格实例也能[回收冷文件页](memory-reclaim.zh-CN.md)。进入 `stop`、`migrate`、`pause` 或 `emergency` 后，还可释放尚未领取的预热实例。

| 阶段 | 触发信号 | 准入与自动处置 |
| --- | --- | --- |
| `emergency` | 新增 OOM 或 OOM-kill 事件、使用率 ≥ 95%，或预测剩余时间短于迁移 P95 | 停止新增负载，不再发起新的压力检查点。减少流入任务并补充容量。 |
| `pause` | 使用率 ≥ 90% | 停止新增负载。完整暂停符合条件且允许自动暂停的空闲会话。 |
| `migrate` | 达到触发水位、预测触发，或迁移已触发且尚未降到解除水位以下 | 停止新增负载。尝试迁到兼容节点，找不到目标时按策略决定是否暂停。 |
| `stop` | cgroup 的 max 事件增加、PSI full ≥ 2%、PSI some ≥ 10%，或使用率 ≥ 80% | 停止新增负载，不发起会话迁移。 |
| `reclaim` | cgroup 的 high 事件增加、PSI some ≥ 5%，或使用率 ≥ 70% | 仍可常规调度。内存超卖比例中超过 1 倍的部分最多保留一半，随水位上升逐步收紧，到 80% 时归零。禁止迁入。 |
| `normal` | 未命中以上条件 | 常规调度和迁入仍受容量及配额限制。 |

`psiSome10`、`psiFull10` 为十秒 PSI 均值。`eventDelta` 记录计数增量。扣除 5% 保留量后，若剩余空间连续两段下降，`growthBytesPerSec` 取两段中较慢的下降速率。未持续下降时，`secondsToReserve` 为 null。使用率 ≥ 70% 且该时间不超过 `migrationP95Seconds + 6` 秒时触发预测。P95 最多采用源节点最近 100 次成功迁移样本，无样本时按 15 秒预估。两者都不能代表客户端中断时间。

## 区分实例上限与节点压力

单个沙箱用到内存硬限制的 90% 时，弹性实例可在已授权的上限内优先扩容。节点传感器失效、处于紧急状态或物理余量不足时禁止扩容。固定规格、已经到顶或持续未扩容的实例会产生 `sandbox_memory_limit` 告警。实例停止运行或告警后的新样本低于 80% 才会自动解除。单实例超限无法靠同规格迁移解决。

`headroomBytes` 取宿主机和各级 cgroup 分别扣除 5% 预留后的最小余量。`snapshotReserveBytes` 是节点检查点磁盘预算，小规格按每个实例的完整副本和最多 16 路并行捕获的临时空间计算。迁入预留和大规格仍按峰值估算。实际捕获前会再次检查物理剩余空间。

## 核查迁移

- 核对两个 Worker 和所在资源池均为就绪状态。两端必须同池、`hostId` 摘要非空且不同、恢复密钥域相同，且 `restoreProfile` 一致，涉及 CPU 特性、运行时版本和 runsc 二进制。配置[共享制品与恢复密钥](platform.zh-CN.md)，确保两端可访问远端镜像和同一制品桶。同一宿主机上的两个 Worker 进程不符合迁移条件。
- 目标节点必须有新鲜的 `normal` 采样，扣除预留后容量充足，并通过租户准入检查。优先选择已缓存镜像、可用内存更多的节点。源端只考虑至少空闲三秒的运行中会话，并在持锁后再次检查活动。活跃流、运行中的作业、在途请求、规格调整、试用或预热实例、挂载、本地输入、子任务绑定均可能阻止入选。自动暂停开关控制无目标时的降级和危急暂停，迁移本身不要求开启此开关。
- 目标先预留资源 180 秒，再探测共享对象并准备镜像。源端暂停前复查活动和归属。目标校验加密检查点、重做准入检查，提交归属变更后才恢复。只有带签名的内部 Worker 操作可以完成交接。重连后核对归属节点、代次、运行状态和应用数据。

## 定位故障

| 现象 | 排查与处理 |
| --- | --- |
| 仍有余量但调度失败 | 对照 `observedAt`、心跳、`stage`、`migrating` 和节点的 `blockedBy`。降到触发水位以下时仍可能处于迁移状态。新版样本为 `unknown`、超过 15 秒或领先当前时间超过两秒都会阻止准入。检查时钟同步。遇到 `sampling_failed` 检查 cgroup 和 PSI 读取权限，遇到 `policy_unavailable` 检查 PostgreSQL 和池策略。缺少该字段的旧 Worker 沿用原准入检查，不能自动迁入。 |
| 收到 `node_memory_pressure` 但没有迁移 | 检查模式、候选会话活动和冷却期。迁移决策要求源端八秒内的新鲜读数、有效租约和连续出现的可处置阶段。首次切换阶段时可能先告警。核对目标身份、恢复兼容性和可用容量。`no_target` 表示无目标时降级暂停。源端忙碌时可能没有可安全迁移的会话。 |
| 出现 `pressure_transfer_failed` 或超时 | 核对最新归属、代次、检查点和预留，再查 Worker 连通性、桶权限与镜像可用性。只有会话仍归源端且通过唤醒准入时，源端才会尝试恢复运行。会话可能保留在暂停状态。补足容量后，在到期前通过 API 重连。禁止同时启动两份副本或重放结果未明的写请求。 |

节点详情的 `pressureEvents` 展示最近十条记录。按 `sid`、`action`、`result`、`reason`、`target` 和 `durationMs` 核对。`pressure` 事件记录阶段变化。确认迁移或暂停完成时，查找结果为 `ok` 的 `migrate` 或 `pause` 事件。近 24 小时 `reclaimedBytes` 汇总该时段所有已记录事件。缓存回收记录 cgroup 内存实际下降量，可为负数。迁移或暂停成功且源端进程清空后，按源端私有内存估算释放量，未扣除目标开销。缺失值表示未知。`sharedBytes` 另行估算共享映射节省量。`remaining` 已考虑承诺量和迁入预留。`estimatedSlots` 按单实例 0.25 核、128 MiB 内存、16 MiB 磁盘估算，不保证实际准入成功。

## 在隔离测试机复现

使用可销毁的 Linux gVisor 测试机，初始化 `.state`，准备调试构建、测试依赖和 Docker Compose，并启动 PostgreSQL 和 Redis。在仓库根目录执行。测试会改变测试数据库行为，禁止指向生产环境。

```sh
bash tests/accept.sh pool-pressure
bash tests/accept.sh pressure-admission
bash tests/accept.sh pressure-guard
bash tests/accept.sh sandbox-memory-limit
bash tests/registry-minio.sh pressure
PRESSURE_ROUNDS=2 bash tests/registry-minio.sh pressure-live
```

前四组覆盖权限、准入、单节点保护和沙箱硬限制。`pressure` 在同机启动两个真实 Worker 和 MinIO，注入压力和第二个宿主身份，验证预留失败、清单上传受阻、交接回滚、交接后恢复失败、用户写入或删除、策略变更、冷却与降级暂停。`pressure-live` 仅模拟第二个宿主身份，在临时 cgroup 逐级分配匿名内存，先对照观察模式，再验证自动交接。测试不修改其他进程的内存上限。

跨机测试使用[物理机演练输入](../tests/release/README.zh-CN.md)和同一镜像缓存。在独立目标主机执行 `PRESSURE_ROUNDS=10 bash tests/physical-takeover.sh pressure`，两个宿主使用真实身份。为测量双向切换，测试池临时将冷却时间设为零。逐次记录相同沙箱 ID 的 Python 序号、工作盘校验值、运行计量、源端释放量、目标峰值和成功探测间隔。`bash tests/physical-takeover.sh` 另测断电后的检查点接管，需要外部核对启停。常规迁移无须关机。
