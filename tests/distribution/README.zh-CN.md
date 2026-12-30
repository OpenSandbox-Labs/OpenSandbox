# 镜像分发专项验收

[English](README.md) · [运维与实现](../../docs/distribution.zh-CN.md) · [v2.0.0 原始样本](../../docs/benchmarks/distribution-v2.0.0.json)

以下用例会清空节点的镜像缓存、占满沙箱配额、停止测试服务。只在可销毁集群执行，使用独立数据库和制品桶。报告不要包含凭据、网络地址或宿主机管理脚本。

## 准备测试环境

- 准备一台 Ubuntu 24.04 x86-64 发布机、三台独立 gVisor Worker、一个节点池和专用网络。按运维文档安装，用 `npm ci --prefix tests` 安装测试依赖。以下命令默认以 root 在服务工作目录执行。发布机需要 Node.js 22 以上、jq、umoci、mkcomposefs，`.cache/oci/` 下保留签名基础镜像对应的 OCI 布局。建议每台至少留出 40 GiB 空间。
- 冷启动、节点互传和断点恢复测试要求**三台 Worker** 在安装和启动前均设置 `OPENSANDBOX_DISTRIBUTION_MODE=lazy`。在各节点加载服务环境后运行 `bash deploy/distribution.sh check`，检查 NBD 和 dm-clone。签名私钥只保留在发布机，接入的 Worker 只接收验签公钥。
- 在各主机执行脚本时，显式导出测试服务的 `OPENSANDBOX_STATE` 和 `OPENSANDBOX_DISTRIBUTION_DIR` 绝对路径，使用默认缓存目录时也需导出。发布机与 Worker 指向同一测试桶。
- 使用独立的测试命名空间，名称以 `opensandbox_test_` 开头，后接 12 个小写十六进制字符。按 [runtime.mjs](../runtime.mjs) 所需配置连接测试 API 和状态目录，准备 demo、other、admin、viewer 测试身份，保证前两个身份分属不同工作区。使用凭据前核对测试机身份。以下变量 A、B、C 分别填三台 Worker 的 ID。
- 编译 Linux 程序，运行 `cargo test --locked --bin opensandbox distribution::` 和 `cargo test --locked --test distribution-control`。再在有挂载权限的隔离主机上运行 `cargo test --locked --bin opensandbox distribution::build::tests -- --ignored --nocapture`，真实挂载文件系统并构建 100 个相似模板。
- 确认三台 Worker 已挂载已签名的公共基础包，管理台上同池开启 P2P 和上传，没有其他业务会话。

```bash
export OPENSANDBOX_DISTRIBUTION_TEST=disposable
export OPENSANDBOX_REPORT_DIR="$PWD/.cache/v20-results"
mkdir -p "$OPENSANDBOX_REPORT_DIR"
BIN=./target/debug/opensandbox
node tests/distribution/acceptance.mjs
node tests/distribution/private.mjs "$BIN"
make_image() {
  local hash
  hash=$(bash tests/distribution/large-image.sh "$1") || return 1
  "$BIN" distribution publish public "$hash" >&2 || return 1
  printf '%s\n' "$hash"
}
small=$(make_image 8)
bash tests/distribution/integrity.sh "$BIN" "$small"
image=$(make_image 10240)
template=$(node tests/distribution/benchmark.mjs prepare "$A" "$image")
```

在管理台确认 A 和 B 的两个内容包均已补齐。缺少副本时按摘要预热。**代理测试**使用三份新增包从未下载过的镜像。A 下载结束后脚本清掉它的完整副本，保留守护进程与种子的临时分片，检查 B 的回源量确实降低。完成后确认调度器和两个种子重新健康。

```bash
node tests/distribution/proxy.mjs "$A" "$B" "$(make_image 46)" "$(make_image 48)" "$(make_image 50)" "$PROXY_HOOK"
node tests/distribution/guard.mjs "$A" "$A_TUNNEL_IP" "$WORKER_HOOK"
```

三台都允许新建时，检查只留下 B 的完整副本时调度能否命中。此用例会清理 A 和 C 上的大镜像。完成后重新预热 A，**等 A 和 B 都补齐**再做冷启动测试。

```bash
node tests/distribution/placement.mjs "$A" "$B" "$C" "$image" "$template"
```

A 开始补齐大包后，在管理机执行 `node tests/distribution/throttle.mjs "$A" 5000`，把 5000 换成 A 配置的链路带宽（Mbit/s）。要求测试池没有其他流量、后台预算为默认的 30%、补齐剩余时间至少 40 秒。脚本会把整个池暂时调到 1%，恢复设置后等待 A 上报生效。

另用一份从未分发的 64 MiB 增量包验证临时空间回收。发布机执行 `probe=$(make_image 64)`，用 `jq -r '.manifest.packs[] | select(.bytes == 67112960) | .id' "$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public/manifests/$probe.json"` 获取 PACK。先在 B 运行 `bash tests/distribution/peer-cache.sh "$PACK"`，立即通过管理台只在 B 预热 probe。脚本比较内容摘要，等待代理副本消失，再验证 Worker 的长期副本。要求 B 走代理，观测期间不要重启代理或继续请求此包。

## 测试目标节点冷启动

把 A 和 B 的 active 上限设为 0，只禁止新增实例，保持它们处于 ready 以便供数。只有 C 接受新会话。测试工作区至少允许 105 个活跃实例、30 核申请量、14,000 MiB 内存、6,200 MiB 工作盘和 128 个并发请求。C 上保留单独的基础镜像用于自身健康检查。每轮空缓存测试都会清空 C 上的整个分发缓存，请使用可销毁的节点。

```bash
export OPENSANDBOX_RX_COUNTER="$RX_HOOK"
run() { node tests/distribution/benchmark.mjs "$1" "$C" "$image" "$template" "${2:-}"; }
run empty 10
# 第一组缺两个包。第二组会先固定基础镜像，再清理新增包。
run concurrent-empty 100
run concurrent 100
# 趁大包尚未补齐，立即开始前台延迟对照。
node tests/distribution/latency.mjs "$C" "$template"
# 等待最终校验完成，cachedBytes 等于 bytes。
run offline
node tests/distribution/sharing.mjs "$C" "$template" "$SAMPLER"
node tests/distribution/offline.mjs "$C" "$template" "$ORIGIN_HOOK"
node tests/distribution/origin.mjs "$C" "$image"
# 独立报告目录保留上面的百并发样本。短时禁用整个池的互传和回源。
OPENSANDBOX_REPORT_DIR="$PWD/.cache/partial" run concurrent 1
node tests/distribution/partial.mjs "$C" "$template"
```

另起一轮 `run concurrent 100` 注入故障。趁剩余量超过 1 GiB，在 C 上使用相同测试环境和命名空间，执行 `bash tests/distribution/recovery.sh "$PACK" "$TEST_UNIT"`。PACK 填大 EROFS 包的摘要。脚本会校验 NBD 进程身份，并核对重启前后的续传位置。回到管理机运行 `run read` 验证四处内容。完成后恢复节点池配置并释放测试资源。

### 环境适配脚本

变量填本机可执行文件的绝对路径。每个脚本仅能操作本轮测试机，使用运维身份执行，不能放入沙箱。

| 变量 | 脚本约定 |
| --- | --- |
| RX_HOOK | 接收 C 的 ID，输出其物理网卡 rx_bytes 计数。不要重复计算隧道流量。 |
| SAMPLER | 接收两个沙箱 ID，在 C 上以 CAP_SYS_ADMIN 权限执行 `node tests/distribution/sample.mjs "$1" "$2"`，只返回 JSON 汇总。 |
| ORIGIN_HOOK | 接收 down、check、up，依次停止独立镜像源、检查已停止、恢复源站。 |
| PROXY_HOOK | 接收 seed-down、scheduler-down、up，先停一个种子，再停调度器，最后恢复两者。 |
| WORKER_HOOK | 接收 stop、daemon-alive、start，停止 A 的 Worker，确认本机 dfdaemon 仍在工作，再启动 Worker。 |

## 如何读结果

冷启动命令检查合成的 10 GiB 非稀疏文件大小并返回固定字符串。客户端计时包含 API、调度、挂载、启动、执行及输出校验，没有加载完整模型。**冷的是目标节点的分发缓存**，两个供数节点有完整镜像，目标节点另有健康检查用的基础镜像，控制面在线，机器间使用内网。网卡读数含元数据、心跳及其他同期流量。

两组并发各核对 100 个不同的沙箱 ID 和首命令结果。空缓存组需要两个后台任务，每个缺失包一个。第二组预热 `.cache/image` 指定的基础镜像，只需为新增包启动一个任务。延迟用例按 ABBA BAAB 交替测量 8 组，每组 100 次前台命令，每条命令校验 8 MiB 数据的摘要。回源对照比较同一新增包的两次完整下载，统计内容包和大校验树的有效载荷，不含小元数据、协议和底层重传。另设代理复用测试。只读文件页共享不代表匿名堆共享。

原始样本顶层保留首轮结果。`workerGcRetest` 是缩短普通节点分片保留时间后的复测，覆盖启动、两种并发、页共享、前台延迟和代理故障。首命令复测 P50 为 870 ms，P95 为 989 ms。64 MiB 增量包的临时副本在 92 秒后被回收，长期副本仍能完整读取并通过校验。

分位数取向上取整的样本序号。保留原始样本、主机配置及调优前的失败记录。`node tests/distribution/report.mjs --check` 检查公开数字，`--render` 更新 README 和官网，`--release zh` 或 `--release en` 生成发布说明中的实测段落。小集群结果不构成服务承诺。
