# 修复失败的测试

base 模板需包含 Git 和 Node.js。脚本在沙箱内克隆本地仓库，复现失败，修改 add.mjs 后重跑测试。

依赖 Node.js 22+、npm 和 e2b 2.55.0。在仓库根目录用 Bash 执行，将地址换成已启动的 OpenSandbox 服务地址，按提示输入工作区密钥。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/coding/index.mjs
unset E2B_API_KEY
```

预期输出

```text
add.mjs: failing test → passed
```

脚本在 finally 中销毁沙箱。
