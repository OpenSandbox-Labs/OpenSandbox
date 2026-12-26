# 用 Docker 镜像创建沙箱模板

[文档中心](README.zh-CN.md) · [English](docker-images.md)

已有 Linux 镜像时，可在 v1.5 及以上版本直接导入，生成工作区模板。如果手上只有源文件，请参阅[从 Dockerfile 构建](templates.zh-CN.md)。沙箱使用 gVisor，以 UID 1000 运行，根文件系统只读。镜像需要能在没有特权、Docker 套接字和宿主机设备的条件下启动。

## 在 Worker 上启用导入

在[用 Compose 部署](quickstart.zh-CN.md)的专用主机上确认已安装 `skopeo`、`umoci`、`patchelf`、`bubblewrap` 和 `curl`。运行 `sudo systemctl edit opensandbox-compose-worker.service`，添加以下配置。只允许租户访问可信的镜像仓库。

```ini
[Service]
Environment=OPENSANDBOX_IMAGE_IMPORT=1
Environment=OPENSANDBOX_REGISTRIES=docker.io,ghcr.io
```

在维护窗口重启 Worker。使用 Harbor 或阿里云 ACR 时，将实际仓库主机名加入列表，多项用英文逗号分隔。可以包含端口，不要带协议和仓库路径。确认 Worker 信任仓库证书，并且能访问认证服务和镜像层下载地址。

等下一次心跳上报后，用不限制范围的工作区密钥请求 `GET /template-imports`。检查 `enabled` 为 `true`，且 `registries` 包含目标仓库。若列表为空，说明当前工作区没有上报仓库的可用导入节点，请检查节点池授权、Worker 健康状况和环境变量。

导入默认执行镜像静态检查。若要求漏洞扫描及验签，按[构建与校验](template-builds.zh-CN.md)部署 Syft、Grype、cosign 和签名密钥，并在 Worker 上设置 `OPENSANDBOX_ATTEST=1`。不要导入含凭证的镜像，旧镜像层中也不能残留密钥。

自签名仓库请把公开 CA 证书放在 Worker 的 `/etc/containers/certs.d/<主机名及端口>/ca.crt`。镜像支持未压缩或 gzip 压缩的 OCI 层，各层解压后的 tar 数据合计不能超过 4 GiB。手动重试和检查更新也会占用每天的导入次数。

## 创建模板

以工作区所有者身份进入**沙箱模板 → Docker 镜像 → 导入镜像**，选择**镜像仓库**，填写模板名 `my-python` 和镜像地址 `python:3.12-slim`。私有镜像请先在**仓库凭证 → 添加凭证**中配置只有拉取权限的身份，再选择对应主机的凭证。点击**创建模板**，等待状态变为 `ready`。

自动化场景下，下面两种方式任选一种。设置 `OPENSANDBOX_URL` 为 API 地址，通过密钥管理工具提供 `E2B_API_KEY`。每次新建模板使用不同的名称。

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

```python
from opensandbox import Client

client = Client()
job = client.import_image("my-python", "python:3.12-slim", memoryMB=512)
ready = client.wait_import(job["id"])
with client.create(ready["templateID"]) as box:
    print(box.run(["/usr/local/bin/python", "-V"])["stdout"].decode())
```

[Python SDK](../sdk/python/README.zh-CN.md) 示例会创建实例，检查镜像内的 Python 版本，随后清理实例。模板保留，可供后续使用。导入任务的 `id` 用于追踪进度，创建实例时请传返回的 `templateID`。

## 上传本地镜像

在导入对话框选择**本地归档**。用 `docker save` 导出单个与 Worker 架构相符的 Linux 镜像。上传上限为 256 MiB，超过时请使用镜像仓库。本地归档不能指定远端凭证或启用自动更新。

```bash
docker save -o image.tar my-app:1.0
opensandboxctl import-image my-app --archive image.tar --wait
```

通过 HTTP 导入时，向 `POST /template-imports/upload?name=my-app` 发送原始 tar 数据，并设置 `Content-Type: application/octet-stream`。查询参数中不要包含敏感信息。导入成功后释放上传的归档，失败时最多保留 24 小时用于重试。

## 通过 API 管理导入

使用 `X-API-Key` 鉴权，非回环地址请使用 HTTPS。以下 OpenSandbox 扩展接口需要不限制范围的工作区密钥。操作私有仓库凭证还需要 `allowSecrets`。控制台会话使用相同路径并加上 `/console` 前缀。重试、检查更新和停止自动检查需要使用提交任务时的密钥，或以工作区所有者身份操作。

| 请求 | 用途 |
| --- | --- |
| `GET /template-imports` | 查看可用仓库、有权查看的凭证元数据和最近 50 个任务。 |
| `POST /template-imports` | 提交包含 `name`、`image` 的 JSON，可选 `credentialID`。 |
| `GET /template-imports/{id}` | 查看 `status`、`stage`、`logs` 及出错时的 `error`。 |
| `GET /template-imports/{id}/memory` | 启动实例后查看模板内存使用情况。 |
| `POST /template-imports/{id}/retry` | 修复原因后重试失败任务。归档过期后需要重新上传。 |
| `POST /template-imports/{id}/check` | 检查已就绪的仓库镜像，摘要变化时重新构建。 |
| `POST /template-imports/{id}/stop` | 关闭后续自动检查，已开始的任务仍可能完成。 |
| `POST /template-imports/credentials` | 保存 `name`、`registry`、`username` 和 `password`。返回的凭证 ID 只用于同工作区、同仓库主机。 |
| `DELETE /template-imports/credentials/{id}` | 删除凭证。请先停用依赖该凭证的自动检查。 |

用 `cpuCount`、`memoryMB` 和 `diskSizeMB` 设置资源规格。可用 `initCommand` 做初始化，用 `readyCommand` 做就绪检查，退出码为零表示就绪。`prewarm` 可设置 0 至 2 个预热实例，`snapshot: true` 请求创建初始化快照。请为这些资源预留配额。

## 查看文件页共享情况

启动多个实例后，用相同的工作区权限请求任务的 `/memory` 接口。先对比成功采样数 `sampled` 与运行实例数 `instances`。最多采样 32 个运行中的实例，每个实例从 cgroup 前 64 个任务中取模板文件 RSS 最大的一份映射视图。`sharedRatio` 按 `(rssBytes - pssBytes) / rssBytes` 估计文件映射因共享而节省的比例，为空表示没有可测样本。该指标不包含匿名堆和工作盘文件。

## 排查任务与更新模板

Worker 从 PostgreSQL 领取排队任务，解析并固定镜像摘要，转换为 OCI，检查后注入 Guest 并隔离试跑。因此 `imageDigest` 和 `sourceDigest` 可能不同。对标签设置 `autoUpdate: true` 后每小时检查更新。要精确复现版本，请在镜像仓库路径后加上 `@sha256:` 和摘要，并关闭自动更新。

- **持续排队**。核对 Worker 和允许的仓库。每个工作区最多同时排队或执行两个任务，24 小时内可提交十次导入。
- **拉取或扫描失败**。检查镜像路径、架构、仓库访问权限和扫描策略。不要将凭证写入镜像地址。
- **试跑失败**。核对镜像入口命令、工作目录和就绪检查是否支持 UID 1000。临时数据写入 `/tmp`，工作文件写入 `/home/user`。
- **初始化失败**。先核对配额、节点容量及当前模板版本，再重试。重新提交前先确认是否已经生成模板。

回滚前先停止自动更新，避免再次跟随标签，再查看模板历史版本。[文件映射与内存共享](benchmarks.zh-CN.md)中说明了哪些镜像数据可共享、哪些仍占用私有堆。
