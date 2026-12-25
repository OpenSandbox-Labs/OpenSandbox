# 代理注入请求凭证

需要 e2b、带 curl 的 base 镜像和到 httpbingo.org 的 HTTPS 出网。回显站会把代理注入的请求头返回给沙箱，因此只发送随机生成、无权限的标记，切勿改用真实密钥。

使用 Node.js 22+ 和 npm，在仓库根目录用 Bash 执行。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/credentials/index.mjs
unset E2B_API_KEY
```

预期输出

```text
PASS proxy injected the test header without an environment variable
```

脚本在 finally 中删除本次沙箱。
