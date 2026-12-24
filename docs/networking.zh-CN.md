# 沙箱网络

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](networking.md)

默认情况下，客体只能访问回环地址。创建沙箱时选择出站模式。

## HTTP 代理

使用 E2B 的 network.allowOut、denyOut 和 rules 授权 HTTP(S) 目标并注入请求头。Worker 按租户、会话、固定地址和 TLS 策略复用连接。客体使用 HTTP/1.1，Worker 可与上游协商 HTTP/2，转发 WebSocket 升级，支持流式上传和 SSE。上游读取超时为 150 秒，桥接连接最长保留一小时。请求重新签名最多缓冲 16 MiB。

将 network.uploadBytesPerSecond 和 network.downloadBytesPerSecond 设为正整数，设为零取消限制。同一会话中的代理连接共享额度。诊断按已提交的载荷字节数统计，包含随后取消的传输。见[实时诊断](diagnostics.zh-CN.md)。

## 透明 IPv4 网络

使用专用 Linux gVisor Worker，安装 iproute2、nftables 和 conntrack，启用 IPv4 转发，预留未使用的 198.18.0.0/15 网段。设置 OPENSANDBOX_TRANSPARENT=1，并将 OPENSANDBOX_UPLINK 设为出口网卡。若 Docker 主机默认丢弃 FORWARD 流量，可用 OPENSANDBOX_DOCKER_FORWARD=1 添加限定范围的 DOCKER-USER 规则。保留规则直到沙箱清理完成。节点缺少相应能力时请保持关闭。

向 POST /sandboxes 提交以下网络策略。

```json
{"network":{"transparent":{"tcp":["1.1.1.1:443"],"udp":["1.1.1.1:123"],"dns":"1.1.1.1"}}}
```

每条原生 TCP 或 UDP 规则接受一个公网 IPv4 地址或对齐的 /24 至 /32 网段和一个端口。仅指定的 DNS 解析器可使用 TCP/UDP 53。省略 dnsZones 时不限制查询域名。在 transparent 中设置 `"dns":"1.1.1.1","dnsZones":["example.org"]`，即可只转发指定域及其子域的查询，最多配置 32 个域。Worker 需安装 dnsmasq。每个沙箱独享监听器和 256 项缓存，缓存时间上限 300 秒。为每个沙箱网关地址预留 10553 端口。过滤器无法检查通过已授权应用通道传输的加密 DNS。解析结果不会自动授权原生 IP 访问。此模式不支持内存恢复。

## 混合出站

```json
{"network":{"transparent":{"tcp":["1.1.1.0/24:443"],"proxy":true,"maxConnections":32,"newConnectionsPerSecond":20,"uploadBytesPerSecond":1048576,"downloadBytesPerSecond":1048576},"allowOut":["*.example.org:443","8.8.8.0/24:80"]}}
```

使用 HTTP_PROXY 或 HTTPS_PROXY 的客户端沿用代理模式的授权和凭证处理。通配符只匹配子域。PUT /sandboxes/{id}/network 更新新连接的代理策略，已有流沿用原策略。另发 PUT 请求体 `{"transparent":{"tcp":[],"udp":["1.1.1.1:123"]}}` 可替换一组或两组原生规则，空数组撤销授权。Worker 在一次 nftables 事务中替换双向规则，保留接口及 QoS。数据库保存失败时尝试回滚。若 Worker 在内核和数据库写入之间崩溃，需人工核对。更改 DNS、QoS 或代理模式需重建沙箱。直连绕过凭证处理和域名限制，请勿将敏感目标加入直连白名单。

transparent 内的限额适用于整条原生链路，各项设为零可关闭。Linux nftables 允许 64 KiB 的带宽突发并丢弃超额流量。连接数按 conntrack 条目统计，包含 UDP 和 DNS。速率按 NEW 包计数，含重传，允许一秒突发。Worker 缺少所需 nftables 能力时配置失败。运行时 GET /sandboxes/{id}/network 的 nativeCounters 返回放行包数及字节数、拒绝包数、生效的 QoS 限额和过滤的 DNS 流量。替换 ACL 会清零拒绝计数。代理载荷单独统计。最近事件包括原生策略更新和代理决策，不提供原生逐流事件。

在可访问公网 HTTPS 和 DNS 的已配置测试 Worker 上执行 `node tests/transparent.mjs`。混合模式用例验证策略安装及代理撤权，DNS 用例检查重复查询和无关域拒绝。测试不测量缓存命中率或饱和阈值。

## 工作区服务

两端创建时都设置 `network.workspaceServices: true`，目标端通过 `network.allowedPorts` 发布端口。调用方沙箱中使用代理的客户端可 GET `http://services.sandbox.internal/` 获取 JSON 目录，再 GET `http://<sandboxID>.sandbox.internal:<port>/path`。无需公网授权。这些名称仅由 HTTP 代理解析。

经过签名的 Worker 隧道连接目标沙箱的回环地址。只有同工作区、正在运行、对工作区可见且已启用该功能的实例才会列出并允许访问。移除目标端口会关闭隧道。代理重建请求时丢弃调用方请求头、凭证和正文。15 秒内仅返回状态码、内容类型和最多 1 MiB 的正文。不支持原始 TCP、TLS、代理跟随重定向或自动唤醒。运行 `bash tests/accept.sh private-network` 验证两个工作区的隔离。
