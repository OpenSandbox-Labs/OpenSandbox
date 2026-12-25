# 跨沙箱交接批次报告

需要 @e2b/code-interpreter 和可签发控制台票据的本地所有者密钥来创建临时托管卷。也可设置环境变量 OPENSANDBOX_VOLUME 指定已有可写卷名。写入报告的沙箱销毁后才启动读取方。

使用 Node.js 22+ 和 npm，在仓库根目录用 Bash 执行。

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/persistence/index.mjs
unset E2B_API_KEY
```

预期输出

```text
PASS new sandbox read 42 items from the volume
```

脚本销毁两个沙箱并删除自建临时卷。已有卷会保留，成功后删除报告。中断时卷内可能留下以 UUID 命名的 JSON 文件。
