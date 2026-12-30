# 配置速查

[文档](../README.zh-CN.md) · [English](README.md)

[SDK 参数与示例](sandbox.zh-CN.md) · [控制台权限与菜单](console.zh-CN.md) · [部署变量与默认值](host.zh-CN.md)

## 单个沙箱与 SDK

| 要改什么 | 参数或入口 |
| --- | --- |
| [工作盘与数据卷](../volumes.zh-CN.md) | `keepWorkspace` `volumeMounts` `type` `shareable` `readOnly` |
| [网关地址与工作区密钥](sandbox.zh-CN.md#连接网关) | `OPENSANDBOX_URL` `E2B_API_KEY` `apiUrl` `sandboxUrl` |
| [环境变量与标签](sandbox.zh-CN.md#创建沙箱并运行命令) | `envs` `metadata` |
| [请求、租期和命令超时](sandbox.zh-CN.md#调整超时与到期行为) | `request_timeout` `timeout` `requestTimeoutMs` `timeoutMs` |
| [到期暂停与自动唤醒](sandbox.zh-CN.md#调整超时与到期行为) | `on_timeout` `onTimeout` `autoResume` |
| [CPU、内存和工作盘](sandbox.zh-CN.md#覆盖单个实例的规格和空闲策略) | `cpuCount` `memoryMB` `diskSizeMB` |
| [空闲休眠、暂停与保留时间](sandbox.zh-CN.md#覆盖单个实例的规格和空闲策略) | `autoPause` `lightSleepAfterSeconds` `idleSeconds` `pausedRetentionSeconds` `maxLifetimeSeconds` |

## 控制台

| 要改什么 | 参数或入口 |
| --- | --- |
| [模板与实例规格](console.zh-CN.md#工作区所有者和协作者) | 沙箱模板 · 沙箱实例 |
| [自动弹性](console.zh-CN.md#试用自动弹性) | 创建沙箱 · CPU 和内存上下限 |
| [出网规则、凭证注入和端口预览](console.zh-CN.md#工作区所有者和协作者) | 网络管理 · 沙箱实例 |
| [自定义域名与 DNS](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/domains.html) | 网络管理 · 域名管理 |
| [持久卷挂载路径与只读权限](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/append-volume.html) | 沙箱实例 · 挂载存储卷 |
| [模板运行日志采集](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/log-config.html) | 监控告警 · 运行日志 |
| [告警阈值](console.zh-CN.md#工作区所有者和协作者) | 监控告警 |
| [成员、密钥权限和密文](console.zh-CN.md#仅工作区所有者) | 工作区成员 · API Keys |
| [镜像预热与申请配额](console.zh-CN.md#仅工作区所有者) | 沙箱模板 · 配额管理 |
| [登录验证码、邮箱与 SMTP](console.zh-CN.md#平台管理员) | 邮件服务 |
| [默认配额与镜像导入限制](console.zh-CN.md#平台管理员) | 租户与配额 |
| [超卖、内存保护和自动迁移](console.zh-CN.md#平台管理员) | 资源池与节点 |

## 主机与部署

| 要改什么 | 参数或入口 |
| --- | --- |
| [安装方式、配置文件与重启](host.zh-CN.md#改哪个文件) | `opensandbox.env` `.env` |
| [API、控制台与 Worker 端口](host.zh-CN.md#端口与健康检查) | `OPENSANDBOX_PORT` `OPENSANDBOX_WORKER_PORT` `OPENSANDBOX_TLS_PORT` |
| [数据库、对象存储和监控端口](host.zh-CN.md#端口与健康检查) | `OPENSANDBOX_PG_PORT` `OPENSANDBOX_REDIS_PORT` `OPENSANDBOX_ARTIFACT_PORT` `OPENSANDBOX_PROMETHEUS_PORT` `OPENSANDBOX_ALERTMANAGER_PORT` `OPENSANDBOX_EXPORTER_PORT` `OPENSANDBOX_NODE_EXPORTER_PORT` |
| [修改 Grafana 端口](host.zh-CN.md#修改发行版的-grafana-端口) | `OPENSANDBOX_GRAFANA_PORT` |
| [状态目录与持久卷](host.zh-CN.md#存储与外部依赖) | `OPENSANDBOX_STATE` `OPENSANDBOX_JUICEFS_ROOT` |
| [MinIO 或 S3 对象存储](host.zh-CN.md#存储与外部依赖) | `OPENSANDBOX_ARTIFACT_ENDPOINT` `OPENSANDBOX_ARTIFACT_BUCKET` `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` |
| [外部 PostgreSQL 和 Redis](host.zh-CN.md#存储与外部依赖) | `OPENSANDBOX_DATABASE_URL` `OPENSANDBOX_REDIS_URL` `OPENSANDBOX_CONFIG_DIR` |
| [管理员登录与邮件](host.zh-CN.md#登录与邮件设置) | 安装选项与控制台 |
| [镜像仓库与导入开关](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_REGISTRIES` `OPENSANDBOX_IMAGE_IMPORT` |
| [透明网络与出口网卡](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_TRANSPARENT` `OPENSANDBOX_UPLINK` |
| [跨节点恢复与检查点间隔](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_RECOVERY_KEY_FILE` `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS` |
| [检查点归档、增量上传与按需恢复](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` `OPENSANDBOX_INCREMENTAL` `OPENSANDBOX_LAZY_RESTORE` |
| [镜像加载模式与缓存](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_DISTRIBUTION_MODE` `OPENSANDBOX_DISTRIBUTION_DIR` |
| [镜像验签与发布](host.zh-CN.md#worker-常用开关) | `OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY` `OPENSANDBOX_DISTRIBUTION_SIGNING_KEY` |
| [镜像按需加载与 P2P 限速](../distribution.zh-CN.md#管理资源池) | 镜像分发 · 资源池策略 |
