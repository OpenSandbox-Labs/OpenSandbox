# 增量检查点与共享块盘点

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](incremental.md)

在负责上传的进程设置 `OPENSANDBOX_INCREMENTAL=1`，同时启用 S3 制品存储。所有恢复节点须先升级。关掉开关只影响新写入，已发布索引仍按数据库中的 `blocksV1` 自动读取。旧二进制无法读取新索引。

本地仍写完整 v4。远端按 1 MiB 归档流分块，相同密钥、同一来源实例、同类部件的相同明文块共享密封对象。对象存储可观察该范围内的重复关系。每次仍完整归档并读取本地密文，偏移改变和密钥轮换会降低复用率。部件的 `blocks` 和 `reused` 是总块数和 HEAD 命中数，包含认证末块。HEAD 不验证内容，恢复时才验证对象摘要和认证标签。

这里盘点的是检查点和命名快照使用的数据块。[签名镜像分发](distribution.zh-CN.md)在同一范围内按不可变文件内容复用，镜像内容包不在本次盘点范围内。

## 离线垃圾回收

仅用于**一个数据库命名空间独占一个制品桶**的部署。共用桶、有独立备份或旧版本依赖该桶、数据库从旧备份恢复后尚未核对引用、对象存储不支持强一致列表或无法保证独占写入时，禁止执行。工具无法发现其他部署或备份持有的外部引用。禁止对共享块前缀单独配置过期策略。

1. 停止 API、Worker、后台任务和所有直接写桶的程序，排空上传并等待最后一次节点心跳超过 120 秒。保持 PostgreSQL 和对象存储在线。使用与部署一致的 OPENSANDBOX_DATABASE_URL、OPENSANDBOX_NAMESPACE、OPENSANDBOX_ARTIFACT_ENDPOINT、OPENSANDBOX_ARTIFACT_BUCKET 和制品凭据。在同版本源码构建目录或发行版目录下运行服务二进制文件。命令使用 PostgreSQL 排他表锁，盘点期间不提供在线读写。
2. 核对桶名与数据库命名空间后，明确声明独占范围。下例使用默认桶和命名空间。先只读盘点并检查输出的 objects、count 和 bytes。

```sh
export OPENSANDBOX_GC_EXCLUSIVE=opensandbox/opensandbox
./target/debug/opensandbox artifact gc
```

3. 确认清单后将输出中的 plan 摘要传给执行命令。它会重新锁表、读取全部会话与命名快照、验证索引摘要和长度、完整分页列举对象，再核对计划。只有无引用且最后修改超过 24 小时的归档部件、清单和 blocks/v1 块进入候选。未知对象名不删除。

```sh
./target/debug/opensandbox artifact gc --apply "$PLAN_SHA256"
./target/debug/opensandbox artifact gc
```

活跃节点、正在创建的命名快照、在用对象缺失、索引损坏或计划变化都会阻止执行。删除前先用 HEAD 比对 ETag，删除请求同时携带 If-Match。部分 MinIO 版本会忽略条件删除头，须确保整个回收期间没有外部写入。删除中断不会回滚已完成的对象操作，排障后重新盘点。版本桶的历史版本与删除标记不在回收范围。单代删除只移除索引和清单，未运行离线回收前须为共享块预留容量。
