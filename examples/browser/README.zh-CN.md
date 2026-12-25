# 用 Chromium 截图

browser 模板需内置 Playwright、Chromium 和 8000 端口的网页服务。脚本访问沙箱内的页面，点击按钮并下载截图。

依赖 Node.js 22+、npm 和 e2b 2.55.0。在仓库根目录用 Bash 执行，将地址换成已启动的 OpenSandbox 服务地址，按提示输入工作区密钥。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/browser/index.mjs
unset E2B_API_KEY
```

预期输出

```text
report.png: 720×480
```

脚本在 finally 中销毁沙箱。脚本不会覆盖已有文件。再次运行前用 `rm report.png` 清理本次生成的文件。
