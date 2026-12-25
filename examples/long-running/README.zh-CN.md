# 重连后台任务

base 模板需包含 Shell 工具。脚本断开命令流，使用沙箱 ID 和 PID 重连，再核对标准输出和日志文件。

依赖 Node.js 22+、npm 和 e2b 2.55.0。在仓库根目录用 Bash 执行，将地址换成已启动的 OpenSandbox 服务地址，按提示输入工作区密钥。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/long-running/index.mjs
unset E2B_API_KEY
```

预期输出

```text
started
completed
```

脚本在 finally 中销毁沙箱。
