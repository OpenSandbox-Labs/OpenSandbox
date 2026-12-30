# Find a setting

[Documentation](../README.md) · [简体中文](README.zh-CN.md)

[SDK parameters and examples](sandbox.md) · [Console roles and menus](console.md) · [Deployment variables and defaults](host.md)

## Sandbox and SDK

| What to change | Parameter or menu |
| --- | --- |
| [Workspace and data volumes](../volumes.md) | `keepWorkspace` `volumeMounts` `type` `shareable` `readOnly` |
| [Gateway URL and workspace key](sandbox.md#connect-to-the-gateway) | `OPENSANDBOX_URL` `E2B_API_KEY` `apiUrl` `sandboxUrl` |
| [Environment variables and labels](sandbox.md#create-a-sandbox-and-run-a-command) | `envs` `metadata` |
| [Request, lease and command timeouts](sandbox.md#set-timeouts-and-expiry-behavior) | `request_timeout` `timeout` `requestTimeoutMs` `timeoutMs` |
| [Pause on expiry and resume](sandbox.md#set-timeouts-and-expiry-behavior) | `on_timeout` `onTimeout` `autoResume` |
| [CPU, memory and work disk](sandbox.md#override-resources-and-idle-policy-for-one-sandbox) | `cpuCount` `memoryMB` `diskSizeMB` |
| [Idle sleep, pause and retention](sandbox.md#override-resources-and-idle-policy-for-one-sandbox) | `autoPause` `lightSleepAfterSeconds` `idleSeconds` `pausedRetentionSeconds` `maxLifetimeSeconds` |

## Console

| What to change | Parameter or menu |
| --- | --- |
| [Templates and resizing](console.md#workspace-owners-and-collaborators) | Sandbox templates · Sandbox instances |
| [Autoscaling](console.md#try-autoscaling) | Create sandbox · CPU and memory limits |
| [Egress, credential injection and previews](console.md#workspace-owners-and-collaborators) | Networking · Sandbox instances |
| [Custom domains and DNS](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/domains.html) | Networking · Domains |
| [Volume paths and read-only mounts](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/append-volume.html) | Sandbox instances · Mount volume |
| [Runtime log collection by template](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/log-config.html) | Monitoring and alerts · Runtime logs |
| [Alert thresholds](console.md#workspace-owners-and-collaborators) | Monitoring and alerts |
| [Members, permissions and secrets](console.md#workspace-owners-only) | Workspace members · API Keys |
| [Prewarm images and request quota](console.md#workspace-owners-only) | Sandbox templates · Quotas |
| [Sign-in codes, email and SMTP](console.md#platform-administrators) | Email service |
| [Default quotas and import limits](console.md#platform-administrators) | Tenants and quotas |
| [Overcommit, memory pressure and migration](console.md#platform-administrators) | Resource pools and nodes |

## Host and deployment

| What to change | Parameter or menu |
| --- | --- |
| [Installation, config files and restart](host.md#where-to-make-changes) | `opensandbox.env` `.env` |
| [API, console and worker ports](host.md#ports-and-health-checks) | `OPENSANDBOX_PORT` `OPENSANDBOX_WORKER_PORT` `OPENSANDBOX_TLS_PORT` |
| [Database, storage and monitoring ports](host.md#ports-and-health-checks) | `OPENSANDBOX_PG_PORT` `OPENSANDBOX_REDIS_PORT` `OPENSANDBOX_ARTIFACT_PORT` `OPENSANDBOX_PROMETHEUS_PORT` `OPENSANDBOX_ALERTMANAGER_PORT` `OPENSANDBOX_EXPORTER_PORT` `OPENSANDBOX_NODE_EXPORTER_PORT` |
| [Change the Grafana port](host.md#change-the-grafana-port-on-a-release-installation) | `OPENSANDBOX_GRAFANA_PORT` |
| [State directory and volumes](host.md#storage-and-external-dependencies) | `OPENSANDBOX_STATE` `OPENSANDBOX_JUICEFS_ROOT` |
| [MinIO or S3 object storage](host.md#storage-and-external-dependencies) | `OPENSANDBOX_ARTIFACT_ENDPOINT` `OPENSANDBOX_ARTIFACT_BUCKET` `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` |
| [External PostgreSQL and Redis](host.md#storage-and-external-dependencies) | `OPENSANDBOX_DATABASE_URL` `OPENSANDBOX_REDIS_URL` `OPENSANDBOX_CONFIG_DIR` |
| [Administrator sign-in and email](host.md#admin-access-api-keys-and-email) | Installer options and console |
| [Image registry and imports](host.md#common-worker-settings) | `OPENSANDBOX_REGISTRIES` `OPENSANDBOX_IMAGE_IMPORT` |
| [Transparent networking and interface](host.md#common-worker-settings) | `OPENSANDBOX_TRANSPARENT` `OPENSANDBOX_UPLINK` |
| [Recovery key and checkpoint interval](host.md#common-worker-settings) | `OPENSANDBOX_RECOVERY_KEY_FILE` `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS` |
| [Archiving, incremental checkpoints and lazy restore](host.md#common-worker-settings) | `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` `OPENSANDBOX_INCREMENTAL` `OPENSANDBOX_LAZY_RESTORE` |
| [Image loading mode and cache](host.md#common-worker-settings) | `OPENSANDBOX_DISTRIBUTION_MODE` `OPENSANDBOX_DISTRIBUTION_DIR` |
| [Image verification and publishing](host.md#common-worker-settings) | `OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY` `OPENSANDBOX_DISTRIBUTION_SIGNING_KEY` |
| [On-demand images and P2P limits](../distribution.md#operate-the-pool) | Image distribution · Pool policy |
