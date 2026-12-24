# Sandbox networking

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

This mode permits exact public IPv4 endpoints. DNS selects a resolver on TCP/UDP port 53. It does not inspect query names. Transparent sockets bypass HTTP processing, so proxy header injection and proxy metering are unavailable. Policies are fixed at creation. Use proxy mode for sessions requiring memory restore.
