# 双 API 与 PostgreSQL 自动接管

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](ha.md)

这套独立 Compose 只部署管控层。它不读取默认部署的状态，不发布宿主端口。三台 PostgreSQL 15 各有独立数据卷，Patroni 通过三个 etcd 成员选主。严格同步复制要求至少一台同步备库确认提交。HAProxy 的数据库入口只转发到 Patroni `/primary` 返回 200 的节点，原主失去资格时断开旧连接。两个 API 副本使用相同的只读密钥和数据库地址，HAProxy 通过 `/controlz` 判断管控可用性。

## 部署

在仓库根目录使用有 Docker Compose v2 的 Linux 主机。指定专用项目名，保留环境变量供后续操作使用。

```sh
docker build -t opensandbox:ha-local .
export OPENSANDBOX_IMAGE=opensandbox:ha-local
export COMPOSE_PROJECT_NAME=osha-lab
export HA_TOOL_IMAGE=osha-lab:patroni
bash deploy/ha/up.sh
docker compose -f deploy/ha/compose.yaml exec -T proxy curl -fs localhost:8080/controlz
docker compose -f deploy/ha/compose.yaml exec -T pg1 patronictl -c /tmp/patroni.yml list
```

启动脚本首次构建依赖镜像、初始化独立密钥卷并等待两台备库开始回放日志。临时迁移容器用应用数据库角色建表后退出，两个常驻 API 均以无状态模式运行。统一入口为内部网络的 `proxy:8080`，数据库入口为 `proxy:55433`。示例中的 `node-local → worker` 是预留路由，未部署执行进程时 `workers=0`，`/readyz` 应返回不可用。停止时执行 `docker compose -f deploy/ha/compose.yaml down` 保留数据和密钥卷。

## 隔离演练

```sh
OPENSANDBOX_IMAGE=opensandbox:ha-local bash tests/ha.sh
```

脚本随机创建独立项目并在退出时删除该项目的数据卷。先比较两个 API 身份，通过数据库代理提交一行测试数据，停止 API 1 后要求统一入口连续四次命中 API 2。随后向当前主库容器发送 SIGKILL，要求另一台节点自动成为唯一主库、API 2 恢复数据库访问、原记录可读且新事务可提交。探测只重试读取，不自动重放写事务。故障窗口内请求可能超时，调用方应按请求标识核对写入结果。

## 使用边界

同一 Docker 主机上的容器故障无法验证机房、物理机或网络分区故障。单个 HAProxy、Redis 与宿主仍是单点。etcd 和 Patroni 管理接口仅适用于可信隔离网络。跨机部署应先配置双向 TLS、访问控制、独立故障域、冗余负载均衡和高可用 Redis，单独备份数据库、WAL 与密钥。同步备库全部失联时写入会等待，不能用临时关闭同步复制的方式声称无损恢复。工作进程接管需另跑 `tests/worker-takeover.sh`。

## 2026-12-24 演练记录

在 occ-node 的独立 Docker 网络使用该机已有的 `opensandbox:osfinal` 镜像。首次把 API 摘除时间固定为 3 秒，期间仍有连接超时，未通过。改为有界轮询连续命中后重新创建环境，停止 API 1 后 5 秒内完成四次验证。强制终止 pg1 后 pg3 自动晋升，22 秒内通过 API 健康检查、旧记录读取和新事务提交。这是单次观测，未对当前源码重新构建的镜像或持续业务负载做保证。
