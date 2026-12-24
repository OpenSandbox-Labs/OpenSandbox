# VS Code 远程开发

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](vscode.md)

桌面版 VS Code 1.101 及以上版本，扩展宿主和打包环境均使用 Node.js 22.19 或更新版本。先创建一个运行中的沙箱，准备实例 ID、租户 API Key 和 API 服务地址。本机回环端口可通过 SSH 隧道访问，其他地址必须使用 HTTPS。

## 安装

在项目根目录执行以下命令。若未安装 code 命令，可在扩展面板的「…」中选择「从 VSIX 安装」，打开生成的文件。

```bash
cd editors/vscode
npm ci --ignore-scripts
npx --yes @vscode/vsce@3.6.2 package --allow-missing-repository --out /tmp/opensandbox-remote.vsix
code --install-extension /tmp/opensandbox-remote.vsix
```

## 验证

1. 在命令面板运行 **OpenSandbox: Connect to Sandbox**，依次输入 API 地址、实例 ID 和 API Key。新窗口会打开实例的 `/home/user`。
2. 在资源管理器中新建 `hello.txt`，写入一行文字并保存。重命名为 `message.txt`。
3. 运行 **OpenSandbox: Open Terminal**，输入 `cat /home/user/message.txt`。确认文字一致，再执行 `echo remote > /home/user/result.txt`。在资源管理器中打开结果文件，必要时手动刷新。
4. 运行 **OpenSandbox: Disconnect** 清除该连接的凭据并关闭目录。直接关闭窗口会保留连接，重新打开最近目录时可继续使用。断开不会删除实例，也不会停止实例计费。

连接信息存入 VS Code SecretStorage。扩展使用 E2B 文件接口和交互式 PTY，不安装远程 VS Code Server。只有以上命令创建的终端在实例内执行。语言服务器、调试器和其他依赖本地磁盘路径的扩展可能不支持虚拟工作区。文件监视断线后可手动刷新，文件覆盖检查与写入分两次请求完成，不能防止多人同时覆盖。

## 自动验证

在项目根目录执行 `node tests/vscode-local.mjs` 检查地址和路径限制。安装 tests 依赖并启动本地测试服务后，执行 `node tests/vscode.mjs`。测试使用 tests/runtime.mjs 的服务身份校验和租户配置，新建临时 base 实例，验证二进制读写、覆盖限制、重命名、PTY 读取及删除，最后销毁实例。仅模拟编辑器事件接口，桌面窗口和 SecretStorage 需按上述步骤单独验证。
