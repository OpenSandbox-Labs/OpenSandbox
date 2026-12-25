# Grafana

On the native host, access Grafana privately on port 13000. For containers, check the [Compose mappings](../compose.md). First inspect Prometheus targets on port 19090. Missing exporter samples leave usage unknown.

## Investigate a slow start

1. In [service health](../../deploy/monitor/runtime.json), compare lifecycle P95 over five minutes with running, paused and failed instance counts.
2. In [capacity](../../deploy/monitor/capacity.json), compare pool allocation with available memory and root disk space. Check the affected worker.
3. In [tenant quotas](../../deploy/monitor/tenants.json), check throttling and concurrency. Record the time range and request ID before reviewing [alerts](../operations/README.md).
