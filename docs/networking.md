# Sandbox networking

[Home](../README.md) · [Documentation](README.md) · [简体中文](networking.zh-CN.md)

By default the guest can only access loopback. Choose one egress mode when creating the sandbox.

## HTTP proxy

Use E2B network.allowOut, denyOut and rules to authorize HTTP(S) destinations and inject headers. The worker pools connections by tenant, session, pinned address and TLS policy. The guest speaks HTTP/1.1. The worker can negotiate HTTP/2 with the upstream, relay WebSocket upgrades and stream uploads and SSE. A 150-second upstream read timeout and a one-hour bridge lifetime apply. Request re-signing buffers at most 16 MiB.

Set network.uploadBytesPerSecond and network.downloadBytesPerSecond to positive integer rates, or zero to clear. Limits apply across proxy connections in the same session. Diagnostics count submitted payload bytes, including subsequently cancelled transfers. See [diagnostics](diagnostics.md).

## Transparent IPv4 networking

Use a dedicated Linux gVisor worker with iproute2, nftables, conntrack, IPv4 forwarding and an unused 198.18.0.0/15 range. Set OPENSANDBOX_TRANSPARENT=1 and OPENSANDBOX_UPLINK to the egress interface on the worker. On Docker hosts with a dropping FORWARD policy, OPENSANDBOX_DOCKER_FORWARD=1 adds scoped DOCKER-USER rules. Preserve those firewall rules until sandbox cleanup. Keep this opt-in mode disabled on unsupported nodes.

POST /sandboxes with the following network policy.

```json
{"network":{"transparent":{"tcp":["1.1.1.1:443"],"udp":["1.1.1.1:123"],"dns":"1.1.1.1"}}}
```

Native TCP and UDP entries accept public IPv4 addresses or aligned /24 through /32 blocks and one port per entry. Only the configured DNS resolver can use TCP/UDP 53. Without dnsZones, DNS query names are unrestricted. Set `"dns":"1.1.1.1","dnsZones":["example.org"]` in transparent to forward only listed DNS zones (apex and descendants, up to 32). This requires dnsmasq on the worker. Each sandbox has a private listener and 256-entry cache capped at 300 seconds. Reserve port 10553 on the per-sandbox gateway addresses. The DNS filter does not inspect encrypted DNS over an otherwise authorized application channel. DNS answers do not automatically authorize native IP destinations. Memory restore does not support this path.

## Hybrid egress

```json
{"network":{"transparent":{"tcp":["1.1.1.0/24:443"],"proxy":true,"maxConnections":32,"newConnectionsPerSecond":20,"uploadBytesPerSecond":1048576,"downloadBytesPerSecond":1048576},"allowOut":["*.example.org:443","8.8.8.0/24:80"]}}
```

Clients using HTTP_PROXY or HTTPS_PROXY receive the same authorization and credential transforms as proxy-only sessions. A wildcard matches subdomains, excluding the apex. PUT /sandboxes/{id}/network updates proxy policy for new connections. Existing streams retain their original policy. Send a separate PUT body `{"transparent":{"tcp":[],"udp":["1.1.1.1:123"]}}` to replace either or both native lists. Empty lists revoke grants. The worker replaces both packet directions in one nftables transaction, preserving the interface and QoS. Database save failures trigger an attempted rollback. A worker crash between kernel and database writes still requires operator reconciliation. DNS, QoS and proxy mode stay fixed until recreation. Direct sockets bypass proxy processing, including credentials and domain restrictions. Keep sensitive destinations out of the native allowlist.

Nested transparent limits apply to the entire native link. Zero disables each limit. Linux nftables drops excess traffic with a 64 KiB bandwidth burst. Connection limits use conntrack entries including UDP and DNS. The rate counts NEW packets, including retransmissions, with a one-second burst. A worker lacking required nftables support fails setup. GET /sandboxes/{id}/network returns nativeCounters with packet and byte counts for accepted traffic, denied packets, active QoS limits and filtered DNS traffic on a running worker. Denial counters reset at ACL replacement. Proxy payload counts are separate. Recent events include native policy updates and proxy decisions. Native per-flow events are unavailable.

Run tests/transparent.mjs on a configured test worker with public HTTPS and DNS access. The hybrid case exercises policy installation and proxy revocation. The DNS case tests repeated lookups and an unrelated zone denial. These checks do not measure cache hit rate or saturation thresholds.

## Workspace services

Set `network.workspaceServices: true` at creation on both peers. Publish ports with `network.allowedPorts` on the destination. A proxy-aware client inside the calling sandbox can GET `http://services.sandbox.internal/` for a JSON directory and GET `http://<sandboxID>.sandbox.internal:<port>/path`. Public internet permission is unnecessary. These names are resolved by the HTTP proxy only.

The signed Worker tunnel connects to the target sandbox's loopback. Only live, workspace-visible, opted-in peers in the caller's workspace are listed and reachable. Removing the target port closes the tunnel. Requests are rebuilt without caller headers, credentials or bodies. Only response status, content type and up to 1 MiB of body are returned, within 15 seconds. No raw TCP, TLS, redirects followed by the proxy, or automatic wake-up. Run `bash tests/accept.sh private-network` to exercise two workspaces.
