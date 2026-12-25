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

## 技术文档索引

[请求路由与并发控制](../implementation/README.zh-CN.md) · [弹性与休眠](../implementation/runtime.zh-CN.md) · [镜像分发](../lazy.zh-CN.md) · [资源池与调度](../scheduling.zh-CN.md)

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

## 出站代理如何注入凭证

能执行命令的智能体也能打印环境变量。将上游凭证配置在网关策略中，沙箱内的应用只发送普通请求或占位符。Worker 在宿主机上构造带认证信息的上游请求。

```mermaid
flowchart LR
    G[沙箱内的请求] --> D{允许访问目标吗}
    D -->|否| X[拒绝请求]
    D -->|是| H[核对主机和端口]
    H --> T[改写请求头]
    P[目标凭证规则] --> T
    T --> U[上游服务]
```

[出站代理](../../src/outbound/proxy.rs)核对请求地址和目标主机、端口，清理逐跳请求头，再应用[凭证规则](../../src/outbound/policy.rs)。规则可以替换请求头中的占位符，也可以覆盖整个字段。同一主机下，指定端口的规则优先。配置凭证不会自动放行出站流量。

如果上游回显请求头，沙箱仍可能从响应中读到凭证。请限定凭证权限，开启 HTTPS 证书校验，并排除调试和回显端点。代理与透明网络的区别见[网络模式](../networking.zh-CN.md)。

## Worker 失联后如何接管

[恢复控制器](../../src/recovery.rs)先暂停符合条件的会话，保存检查点，再恢复运行。客体中有后台任务时会推迟采集。每个恢复点记录代次、校验值和资源规格，每个会话最多保留三个恢复点。

```mermaid
flowchart LR
    A[原 Worker] -->|加密检查点| S[(对象存储)]
    A -->|代次和校验值| P[(PostgreSQL)]
    R[恢复控制器] -->|检查心跳和归属| P
    R -->|重新调度| B[接管 Worker]
    S -->|校验和恢复| B
```

Worker 心跳中断 15 秒后，控制器筛选有恢复点、没有在途请求的运行中会话。调度器先裁决会话归属，再向接管节点发送连接任务。两台主机需要兼容的运行时制品、共享对象存储和相同的恢复密钥域。15 秒仅是触发检测的阈值，选址、传输和恢复都需要额外时间。

恢复点之后的写入可能丢失。平台不会重放结果未知的命令。重试前先核对外部系统中的写入结果。参见[检查点存储](../incremental.zh-CN.md)和[自动接管测试](../../tests/auto-takeover.mjs)。

## 从单次请求到监控大盘

[Exporter](../../src/exporter.rs)按状态统计会话数，按执行结果统计请求数，并从请求记录中提取各阶段耗时，分别计算 P95。Prometheus 定期抓取指标，Grafana 展示变化趋势。

排查延迟时，先对比 `opensandbox_request_stage_ms` 中的排队（`queue`）、启动（`startup`）、唤醒（`wake`）和执行（`execute`）。排队变慢时检查调度和可用容量，唤醒变慢时检查检查点传输与恢复。各阶段 P95 可能来自不同请求，不能相加当作端到端 P95。再按请求 ID [定位单次请求](../diagnostics.zh-CN.md)，并[核对告警投递](../operations/README.zh-CN.md)。
