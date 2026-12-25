# 验证并行任务的文件隔离

同一工作区需有两个 base 沙箱的并发额度。两个沙箱都写入同名文件后，各自核对内容并检查对方的标记文件不可见。验证范围仅限工作区内的文件隔离。

依赖 Node.js 22+、npm 和 e2b 2.55.0。在仓库根目录用 Bash 执行，将地址换成已启动的 OpenSandbox 服务地址，按提示输入工作区密钥。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/multi-agent/index.mjs
unset E2B_API_KEY
```

预期输出

```text
alpha and beta: isolated files
```

脚本在 finally 中销毁沙箱。
