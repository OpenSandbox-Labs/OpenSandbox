# 原生客户端

[返回首页](../README.zh-CN.md) · [English](README.md)

[控制台和在线文档](../docs/quickstart.zh-CN.md)在浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。

将工作区 API Key 放入 `E2B_API_KEY`。本机安装时设置 `OPENSANDBOX_URL=http://127.0.0.1:18789`。切换到托管环境时，将地址改为 HTTPS 服务地址并换用对应工作区的密钥。明文 HTTP 仅允许使用数字形式的回环地址。客户端不会在调用方机器上启动 Worker 或执行沙箱命令。

## 安装

按语言选择一条命令，从公共包源安装，无需检出源码。Python 请使用独立虚拟环境，Node.js 使用 ES 模块。

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2@latest
cargo add opensandbox-sdk
```

## 原生 Git API（v1.3.0）

在允许访问目标主机且安装了 Git 的沙箱中执行。以下方法属于原生 SDK，官方 E2B SDK 的方法和参数另见 [E2B 指南](../docs/guides/e2b.zh-CN.md)。

```python
from opensandbox import Client

box = Client().create(network={"allowOut": ["github.com:443"]})
box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git")
box.git.branch("agent-review")
print(box.git.log(limit=3))
box.destroy()
```

```js
import { Client } from "@opensandbox-labs/sdk";

const box = await new Client().create("base", 300, {network: {allowOut: ["github.com:443"]}});
await box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git");
await box.git.branch("agent-review");
console.log(await box.git.log("repo", 3));
await box.destroy();
```

Go 使用 `box.Git().Clone(url, "repo")`，Rust 使用 `box.git().clone(url, "repo").await?`。分支操作包括创建并切换、切换已有分支和列出分支。`diff` 返回相对 HEAD 的二进制补丁，不含未跟踪文件。`apply` 应用补丁。`commit` 先执行 `git add -A`，请先检查工作区。

私有仓库请使用 v1.3.0 及以上版本的服务，将完整的只读 `Basic …` 头值保存为工作区密钥 `agent--git`，使用获准引用密钥的 API Key，创建时传入以下选项。HTTPS 地址不得包含凭据、查询参数或片段。出口代理仅向精确匹配的主机、443 端口和仓库路径注入一个 Authorization 头，仅允许下列两种读取请求。推送和其他仓库路径会被拒绝。

```json
{"metadata":{"fc.sandbox.identity.name":"agent"},"network":{"allowOut":["git.example.org:443"],"rules":{"git.example.org:443":[{"transform":{"headers":{"fc.sandbox.network.git-repository":"/org/repo.git","Authorization":"${fc.sandbox.identity.apiKey:git}"}}}]}}}
```

- `GET /org/repo.git/info/refs?service=git-upload-pack`
- `POST /org/repo.git/git-upload-pack`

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

## Docker 镜像（v1.5）

使用有模板导入权限的工作区密钥，目标仓库需要在 Worker 允许列表中。提交后保留任务 ID，本地等待超时后仍能继续查询。

```python
from opensandbox import Client

client = Client()
job = client.import_image("my-python", "python:3.12-slim", memoryMB=512)
ready = client.wait_import(job["id"])
with client.create(ready["templateID"]) as sandbox:
    print(sandbox.id)
```

| 客户端 | 提交 | 等待 | 上传 Docker save 字节 |
| --- | --- | --- | --- |
| Python | `import_image` | `wait_import(id, timeout=900)` | `upload_image` |
| TypeScript | `importImage` | `waitImport(id, 900000)` | `uploadImage` |
| Go | `ImportImage` | `WaitImport(id, 15*time.Minute)` | `UploadImage` |
| Rust | `import_image` | `wait_import(id, Duration::from_secs(900))` | `upload_image` |

运行 `opensandboxctl import-image my-python python:3.12-slim --wait`。也可以把镜像地址替换为 `--archive /tmp/image.tar`。私有仓库使用 `registry-add NAME HOST USERNAME` 从标准输入读取密码，导入时仅传入已保存的凭证 ID，如 `--options '{"credentialID":"cred-example"}'`。用 `opensandboxctl import-job ID` 查询进度，可加 `--action` 执行 `check`（检查更新）、`stop`（停止自动更新）、`retry`（重试）或 `memory`（内存统计）。

## 创建时执行首条命令

v1.7 起，使用同时具备生命周期和执行权限的密钥，在一次同步请求中创建沙箱并执行命令。传入参数列表，超时为 1 至 30000 毫秒。创建成功后，即使命令启动失败也保留沙箱句柄。请检查命令错误与退出码，并在用完后销毁沙箱。旧网关忽略首命令时客户端会报告 unsupported，不自动重放。

- python `box, result = client.create_and_run(["/bin/echo", "ready"])`
- typescript `const { sandbox, result } = await client.createAndRun(["/bin/echo", "ready"])`
- go `box, result, err := client.CreateAndRun("base", 300, 30000, "/bin/echo", "ready")`
- rust `let (sandbox, result) = client.create_and_run("base", Duration::from_secs(300), &["/bin/echo", "ready"], Duration::from_secs(30)).await?.data;`
