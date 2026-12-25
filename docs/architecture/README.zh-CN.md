# 沙箱架构

[文档](../README.zh-CN.md) · [English](README.md)

两次命令可以由不同的 API 副本处理。后一个副本从 PostgreSQL 查到会话归属，把命令发给同一台 Worker。如果失去的是 Worker，换机恢复就取决于哪些状态已经保存在主机之外。

```mermaid
flowchart TB
    C[SDK] --> A[API replicas]
    subgraph Control
        A --> S[Scheduler]
        A --> R[(Redis)]
        A --> P[(PostgreSQL)]
        S --> P
    end
    A -->|Job| W[Worker]
    W -->|Heartbeat and state| P
    subgraph Linux
        W --> E[runsc / systrap]
        E --> G[Guest]
        G --> D[(Work disk)]
        G --> V[(Mounted volume)]
    end
    W -->|Optional checkpoint upload| B[(S3)]
```

[网关](../../src/gateway.rs)和 [E2B 适配层](../../src/e2b.rs)处理请求，调度器运行在服务内部。PostgreSQL 保存资源预留和会话归属，Redis 保存一次性凭证等短期数据。[Worker](../../src/worker.rs) 管理运行中的进程。[单机部署](../quickstart.zh-CN.md)也沿用这些职责划分。

## 创建与重试

```mermaid
sequenceDiagram
    participant C as SDK
    participant A as API
    participant S as Scheduler
    participant P as PostgreSQL
    participant W as Worker
    C->>A: POST /sandboxes + Idempotency-Key
    A->>S: Resolve template and request placement
    S->>P: Lock team and key, check fingerprint
    alt Matching retry
        P-->>S: Existing session
        S-->>A: Reuse after permission checks
    else New cold start
        S->>P: Check quota and lock eligible node
        S->>P: Commit reservation, starting session and scheduled event
        S-->>A: Owner and session ID
        A->>W: start
        W->>W: Prepare mounts and start guest
        W->>P: Record running on success
        W-->>A: Job result
    end
    A-->>C: Session details or error
```

图中采用带幂等键的同步创建。相同键换请求体会返回冲突。新请求进入[调度器](../../src/scheduler.rs)后，优先尝试认领匹配的预热实例。常规调度检查账号和工作区额度、资源池条件及存储亲和性。[目录服务](../../src/catalog.rs)在事务提交后才派发启动任务，避免准备镜像时长时间占用调度锁。此时请求超时，资源可能已经预留，重试时应沿用原键和请求体。

详见[资源池配置](../scheduling.zh-CN.md)、[请求异常处理](../implementation/README.zh-CN.md)和[镜像分发](../lazy.zh-CN.md)。

## Worker 与隔离边界

[执行引擎](../../src/engine.rs)清空子进程环境，调用指定的 gVisor `runsc`，通过 `--platform=systrap` 运行客体，无需 KVM。引擎设置 `--directfs=false` 和 `--gofer-network-namespace=new`，让文件系统代理在独立网络命名空间中运行。如果运行时缺失，操作直接失败，宿主机不会代为执行客体命令。

## 弹性容量与恢复

调度器按 CPU 和内存上限预留资源。[Worker](../../src/resize.rs) 根据压力和利用率采样，在预留范围内调整实际限制。浅休眠原地冻结进程，继续占用预留容量。要释放运行容量，需要完成深度暂停。

```mermaid
sequenceDiagram
    participant A as API
    participant W as Worker
    participant P as PostgreSQL
    participant D as Checkpoint storage
    A->>W: Pause
    W->>P: pausing
    W->>D: Persist work disk and optional execution state
    W->>P: paused
    A->>P: Reacquire capacity on connect
    A->>W: Resume
    W->>D: Load and verify checkpoint
    alt Full
        W->>W: Restore guest execution
    else Filesystem
        W->>W: Start fresh processes on restored disk
    end
    W->>P: running on success
```

[暂停](../../src/lifecycle.rs)后恢复会沿用原会话。[命名快照](../../src/storage.rs)可以创建**新会话**。从快照启动失败时，Worker 清理创建到一半的分支，保留源快照。挂载卷拥有独立生命周期。验收时分别核对工作盘文件、解释器变量和卷内写入，恢复后重新建立外部流连接。

主机失联后，接管前需核对共享制品、恢复密钥和原节点隔离状态。[增量存储](../incremental.zh-CN.md)复用远端数据块，本地仍保留完整归档。详见[运行模式](../implementation/runtime.zh-CN.md)、[内存回收](../memory-reclaim.zh-CN.md)和[集群恢复](../platform.zh-CN.md)。

## 端口访问与出站网络

```mermaid
flowchart LR
    C[Client] --> A[Port gateway]
    A --> W[Worker]
    W -->|exec pipes in network=none| L[Guest loopback]
    G[Guest] -->|HTTP proxy mode| H[Worker proxy]
    H -->|Policy and pinned address| U[Upstream]
    G -->|Transparent IPv4 mode| N[Worker network rules]
    N --> U
```

默认的 `--network=none` 仅保留回环网络。Worker 可以通过客体 exec 管道转发已授权的端口流量，这不会开放出站访问。HTTP 出站由[代理](../../src/outbound/proxy.rs)执行[访问策略](../../src/outbound/policy.rs)。透明 IPv4 在已配置的 Worker 上使用 `--network=sandbox`，跳过种子恢复，也不支持完整内存检查点。设计恢复流程前先确定[网络模式](../networking.zh-CN.md)。
