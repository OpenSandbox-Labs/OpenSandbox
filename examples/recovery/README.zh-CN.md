# 跨 Worker 恢复检查点

仅在可销毁的 Linux 验收目录运行，需备好 debug 二进制、gVisor 镜像、Worker 打包工具、OpenSSL 和初始化的测试状态。沿用专用 Compose 栈的 osci 前缀项目名、PostgreSQL、Redis 及回环 S3 配置。预留 43161–43163 端口。同机两个真实 Worker 使用独立磁盘，先验证异域密钥被拒，再到 node-b 恢复文件和 JavaScript 计数器，最后回迁。

使用 Node.js 22+ 和 npm，在仓库根目录用 Bash 执行。

```bash
npm ci --prefix tests
: "${COMPOSE_PROJECT_NAME:?}" "${OPENSANDBOX_ARTIFACT_ENDPOINT:?}"
node examples/recovery/index.mjs
```

预期输出

```text
PASS checkpoint restored on node-b and returned to node-a
```

脚本创建独立测试命名空间，退出时停止本次 API 和 Worker，清理临时文件和测试状态，保留原 Compose 栈。
