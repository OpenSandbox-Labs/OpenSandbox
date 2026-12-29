# 本机 Serverless 主动内存回收

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](memory-reclaim.md)

节点池压力策略为 `auto` 时，Worker 按以下条件尝试回收空闲实例的文件缓存。`observe`、`off`、心跳过期或压力未知时不执行。回收与业务操作共用实例锁，跳过执行中、活跃流、受保护后台任务、浅休眠和处于扩容保持期的实例。当前 CPU 使用率须不超过 5%，实例自身不能有明显 CPU 或内存 PSI 压力。

| 宿主阶段 | 适用范围 | 空闲时间 | 保留冷页 | 单次请求 | 冷却时间 |
| --- | --- | --- | --- | --- | --- |
| `normal` | 自动伸缩实例 | ≥ 15 秒 | 16 MiB | 4–32 MiB | 30 秒 |
| `reclaim`、`stop`、`migrate`、`pause`、`emergency` | 含固定规格 | ≥ 5 秒 | 8 MiB | 4–64 MiB | 10 秒 |

Worker 从实例 cgroup v2 的 `memory.stat` 读取 `inactive_file` 和文件缓存，后者扣除共享内存、映射页、脏页和正在写回的页。两者的较小值作为可回收量估计。扣完保留量后才向 `memory.reclaim` 写入请求。冷却标记保存在实例目录，重启后仍有效。

同一节点上的相同模板和 Fork 可以复用只读文件页。新内置镜像对只读应用挂载点 `/app` 和 `/deps` 各保留最多 64 个目录项，旧镜像和可写挂载沿用原设置。Worker 从宿主 `smaps` 选择每个实例一个代表性地址空间，只计指定模板路径下无匿名页的只读文件映射。共享收益 `sharedBytes` 估算为这些映射的 RSS 减 PSS。其他映射者也影响比例分摊，不能将它等同于停止实例后可释放的内存。`privateBytes` 用 cgroup 的 `anon + shmem` 估算实例私有内存，不改变计费或准入。[镜像文件复用](implementation/distribution.zh-CN.md)应单独测量，磁盘中缓存的内容包字节数不能代表驻留内存页。

优先指定 `swappiness=0`。内核不支持参数时仅在 `memory.swap.max=0` 下尝试旧接口。缺少回收能力时保留原有伸缩策略。内核自行选择回收页，可能只完成部分请求。日志记录请求量。压力事件中的回收净值为该 cgroup 操作前后的 `memory.current` 差值，同时有其他分配时可为负。

主动回收不下调硬上限。实际缩容仍需连续三次内存使用率不超过 30%，挂起客体后重新测量，并为运行时保留至少 32 MiB。无法满足下界就拒绝缩容。业务突发分配超过硬上限仍可能触发 OOM。

在支持 cgroup v2 memory 控制器的 Linux 测试机上，以 root 从磁盘文件系统中的仓库根目录执行：

```sh
bash tests/memory-reclaim.sh
bash tests/accept.sh share-v19
```

首个脚本创建临时子 cgroup，限制 256 MiB，写入并同步 96 MiB 文件。运行真实回收函数，检查净回收量是否达到初始可回收量的 50%，还检查连续调用冷却、硬上限未变化、进程存活、文件完整以及 oom 和 oom_kill 均为零。退出码 77 表示环境缺少能力。完整服务伸缩和业务心跳验证沿用 `tests/local-elastic.mjs`。

第二项验收在独立单节点启动两个实例和十个 Fork。分别检查模型文件和依赖的设备号、inode、PSS 与 90% 共享率目标，再验证写时复制、堆隔离和暂停恢复。
