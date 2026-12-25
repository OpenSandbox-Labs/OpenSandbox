# 原生客户端

[返回首页](../README.zh-CN.md) · [English](README.md)

[控制台和在线文档](../docs/quickstart.zh-CN.md)在浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。

将工作区 API Key 放入 `E2B_API_KEY`。本机安装时设置 `OPENSANDBOX_URL=http://127.0.0.1:18789`。切换到托管环境时，将地址改为 HTTPS 服务地址并换用对应工作区的密钥。明文 HTTP 仅允许使用数字形式的回环地址。客户端不会在调用方机器上启动 Worker 或执行沙箱命令。

## 安装

按语言选择一条命令。Python 请使用独立虚拟环境，Node.js 使用 ES 模块。首次发布前可直接使用下方源码示例。

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go@latest
cargo add opensandbox-sdk
```

## 从源码验证

在仓库根目录执行下列在线检查，每项都会创建一个短期沙箱，验证文件传输和命令执行，暂停后重新连接，最后请求删除。

| 客户端 | 在线示例 |
| --- | --- |
| [Python](python/opensandbox.py) | `PYTHONPATH=sdk/python python3 tests/sdk/native.py` |
| [TypeScript](typescript/index.mts) | 使用 Node 24 执行 `node tests/sdk/native.mts` |
| [Go](go/client.go) | 使用 Go 1.22 或更高版本执行 `(cd sdk/go && go run ../../tests/sdk/native.go)` |
| [Rust](rust/src/lib.rs) | 使用 Rust 1.95 或更高版本执行 `cargo test --manifest-path sdk/rust/Cargo.toml --test live -- --ignored` |

在已安装服务的验收主机运行 `bash tests/accept.sh native-sdk`，在独立命名空间中测试全部客户端和示例。启动器在 PATH 及 `/usr/local/go/bin` 中查找 Go，在 PATH 及 `$HOME/.cargo/bin` 中查找 Cargo，在 PATH 及 `/opt/node22/bin` 中查找 Node 22.6 或更高版本。若 `/usr/bin/python3` 不可用，将 `OPENSANDBOX_TEST_PYTHON` 设为解释器绝对路径。镜像中没有 Chromium 时，浏览器检查会明确标为跳过。

装好四种工具链后，运行 `node tests/sdk/contracts.mjs` 即可在本地检查 HTTP 契约，无需安装服务或提供密钥。测试替身覆盖令牌轮换和二进制 Connect 帧，无法证明真实隔离、模板就绪、浏览器行为或远程 TLS。

Python、TypeScript 和 Rust 使用参数数组，Go 分别传入各参数。命令结果包含退出码及分开的二进制输出流。非零退出码表示进程执行结果。传输错误发生后，操作可能仍在进行，请保留沙箱 ID 并在重试前检查状态。恢复时返回带有新令牌的新句柄。Rust 还支持原地恢复。

## 智能体工作流

设置 `PYTHONPATH=sdk/python` 和前述两个环境变量，再运行以下示例。示例按固定步骤执行，无需模型密钥。

- [编程智能体](../examples/coding_agent.py)编写 Node.js 测试，观察实现失败，替换实现后重新测试。
- [浏览器智能体](../examples/browser_agent.py)需要浏览器模板。Chromium 在沙箱内打开私有页面，填写并提交表单，随后将 `browser-result.png` 保存到调用方目录。
- [构建模板](../examples/build_template.py)还需要 `OPENSANDBOX_TEAM_ID`。示例创建可复用模板，通过模板 ID 启动沙箱并读取标记。模板保留在工作区，直到主动删除。

模板方法接收工作区 ID、名称和[模板 API 示例](../tests/template-api.mjs)中的运行时配置。Python 和 Rust 使用 `build_template`，TypeScript 使用 `buildTemplate`，Go 使用 `BuildTemplate`。返回的 ID 标识模板，使用前请检查就绪状态。
