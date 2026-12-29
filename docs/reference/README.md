# OpenSandbox reference

[Documentation](../README.md) · [简体中文](README.zh-CN.md)

| Task | Reference |
| --- | --- |
| Create a sandbox, execute code and clean up with curl | [HTTP API](rest.md) |
| Inspect request fields, response types and authentication | [OpenAPI 3.1](openapi.json) |
| Use an SDK or a command line client | [SDK](../sdk.md) · [opensandboxctl](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/opensandboxctl.html) |
| Configure the control plane and worker | [Compose](../compose.md) · [Deployment](../deployment/README.md) · [Signed image distribution](../distribution.md) |

## Connection settings

The release reads `/etc/opensandbox/opensandbox.env`. For a source deployment, inspect [compose.yaml](../../compose.yaml) before changing the port mappings. The API uses `OPENSANDBOX_PORT` (18789), the worker uses `OPENSANDBOX_WORKER_PORT` (18790) and Grafana uses `OPENSANDBOX_GRAFANA_PORT` (13000). Direct clients to the API port. Keep the worker private. Use TLS for remote access.

Run `node tests/docs-api.mjs` from the repository root to compare the reference with Rust dispatch and both language tables. This static check does not start a sandbox.
