# OpenSandbox 文档

[项目首页](../README.zh-CN.md) · [English](README.md)

## 运行第一个沙箱

- **已有网关和 API Key**　[用 SDK 创建沙箱、运行命令并清理](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/sdk.html)
- **已有控制台账号**　[找到网关地址并创建密钥](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/prepare.html)
- **还没有环境**　[用 Docker Compose 部署到 Linux](quickstart.zh-CN.md)

## 常用操作

| 我要做什么 | 操作步骤 |
| --- | --- |
| 在沙箱里跑代码 | [运行命令](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/run.html) · [执行 Python](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/run-code.html) · [操作 Git 仓库](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/git.html) |
| 使用自己的环境 | [导入 Docker 镜像](docker-images.zh-CN.md) · [从 Dockerfile 构建](templates.zh-CN.md) |
| 释放后保留文件 | [本地卷和共享卷](volumes.zh-CN.md) · 主干未发布 |
| 保存工作进度 | [暂停沙箱](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/pause.html) · [创建快照](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/snapshot.html) · [挂载持久卷](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/mount.html) |
| 访问网络 | [预览服务](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/preview.html) · [限制出网](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/update-network.html) · [注入凭证](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/headers.html) |

[全部操作手册](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/) · [API 与 SDK 参考](reference/README.zh-CN.md) · [示例项目](../examples/README.zh-CN.md)

## 修改配置

[配置速查](configuration/README.zh-CN.md)可按功能或参数名查找。

- [单个沙箱](configuration/sandbox.zh-CN.md)　超时、CPU、内存、空闲暂停
- [控制台](configuration/console.zh-CN.md)　成员权限、配额、告警、资源池
- [主机与部署](configuration/host.zh-CN.md)　配置文件、端口、对象存储、Worker

## 运维与原理

[问题定位](troubleshooting/README.zh-CN.md) · [部署](deployment/README.zh-CN.md) · [日常运维](operations/README.zh-CN.md) · [镜像分发](distribution.zh-CN.md)

[系统架构](architecture/README.zh-CN.md) · [技术实现](implementation/README.zh-CN.md) · [性能测试](benchmarks.zh-CN.md)
