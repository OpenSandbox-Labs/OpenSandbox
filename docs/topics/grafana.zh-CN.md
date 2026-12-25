# Grafana

原生部署通过内网访问宿主机的 13000 端口，容器部署先核对 [Compose 端口映射](../compose.zh-CN.md)。查看图表前，在 19090 端口检查 Prometheus 采集目标。Exporter 缺少样本时，用量未知。

## 排查启动慢

1. 在[沙箱与服务健康](../../deploy/monitor/runtime.json)对照近五分钟的生命周期 P95 和运行中、暂停、失败的实例数。
2. 在[资源池与节点水位](../../deploy/monitor/capacity.json)对照资源池分配比例、可用内存与根盘剩余空间，核查受影响的执行节点。
3. 在[租户配额与数据库](../../deploy/monitor/tenants.json)检查限流与并发占用。记录时间范围和请求 ID，再核查[告警](../operations/README.zh-CN.md)。
