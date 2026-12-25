# 用 Python 分析销售数据

code-interpreter-v1 模板需包含 Python 和标准库。脚本上传 CSV，计算总额和均值，导出到本地工作目录。

依赖 Node.js 22+、npm 和 @e2b/code-interpreter 2.8.3。在仓库根目录用 Bash 执行，将地址换成已启动的 OpenSandbox 服务地址，按提示输入工作区密钥。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/data/index.mjs
unset E2B_API_KEY
```

预期输出

```text
summary.json: total=60 mean=20
```

脚本在 finally 中销毁沙箱。脚本不会覆盖已有文件。再次运行前用 `rm summary.json` 清理本次生成的文件。
