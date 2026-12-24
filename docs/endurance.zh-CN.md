# 管控服务长时间并发测试

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](endurance.md)

在仓库根目录使用 Node.js 22 或更高版本。先运行 `node tests/endurance-check.mjs`，临时回环服务会让每第三次列表请求返回 503，验证分位数顺序、失败阈值和报告脱敏。这个自测没有访问真实沙箱。

## 本机双接口

沿用 `tests/soak.mjs` 所用的隔离进程，在它的测试环境内执行。保留本次启动器设置的 `OPENSANDBOX_STATE`、`OPENSANDBOX_NAMESPACE`、`OPENSANDBOX_URL`。脚本限制为随机测试 schema 和 IPv4 回环地址，核对实例标记后才读取 demo.key。不要将生产状态目录映射到测试目录。

```sh
ENDURANCE_SECONDS=86400 ENDURANCE_CLIENTS=16 ENDURANCE_INTERVAL_MS=100 \
  ENDURANCE_MIN_BPS=9990 bash tests/accept.sh endurance
```

每个客户端轮流访问 /readyz 和 /v2/sandboxes，前一次完成后再等指定毫秒数。响应越慢，实际吞吐越低。长时间测的是控制面查询，创建、执行、唤醒、释放和物理资源回收见 `tests/benchmark.mjs` 与 `tests/soak.mjs`。

## 报告

默认运行 3600 秒、4 客户端。最长 7 天，本机上限 128 客户端。预检不计入采样。每 30 秒及结束时原子更新 `OPENSANDBOX_REPORT_DIR`（默认 .cache）下的 endurance-*.json。保留运行时对应的 Git SHA、发布摘要、节点规格及报告以便复测。

- metrics.all 和各阶段接口按请求开始时间归组。availability 为成功数除以全部请求数，超时、HTTP 错误、无效内容、传输失败均进入分母。requestsPerSecond 包含失败。
- 成功延迟按最近秩计算 P50、P95、P99，直方图分辨率 1 毫秒，超过 8000 毫秒的成功样本归入末桶。maxMs 保留真实最大值，无成功样本时分位数为 null。
- ENDURANCE_MIN_BPS 按万分比设置总请求可用性门槛。默认 9990 即 99.90%。阈值未达、中断均非零退出。只有 complete 和 passed 同时为真才通过。

## 单机复现

[本轮数据](benchmarks/local.json)记录了 36 次创建与首条输出的原始时延，以及短时并发读的汇总。两项实验分别运行，不能用接口读延迟推算创建速度。复现前完成单机安装，在工程根目录执行以下命令。

```bash
bash tests/accept.sh local-startup
ENDURANCE_CLIENTS=8 ENDURANCE_INTERVAL_MS=120 ENDURANCE_SECONDS=120 bash tests/accept.sh endurance
```

单机 8 个客户端在 120 秒内交替请求就绪接口和实例列表，成功 7655 次，失败 0 次。成功请求 P50 为 5 ms，P95 为 16 ms，P99 为 28 ms。样本仅覆盖这两个读取接口，不能代表持续服务可用性。
