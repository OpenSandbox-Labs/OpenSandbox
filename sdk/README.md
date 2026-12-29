# Native clients

[Home](../README.md) · [简体中文](README.zh-CN.md)

The [console and online documentation](../docs/quickstart.md) default to Simplified Chinese for Chinese browser locales and English otherwise. A manual selection overrides this default.

Use a workspace API key in `E2B_API_KEY`. Set `OPENSANDBOX_URL=http://127.0.0.1:18789` for a local installation. To move the same program to a hosted installation, change the URL to the HTTPS origin and supply that workspace's key. Plain HTTP is limited to numeric loopback addresses. No client launches a worker or runs commands on the caller's machine.

## Installation

Choose one command to install from a public registry without a checkout. Use a fresh virtual environment for Python and ES modules for Node.js.

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2@latest
cargo add opensandbox-sdk
```

## Native Git API (v1.3.0)

Use a sandbox with Git and outbound access to the target host. These methods belong to the native clients. See the [E2B guide](../docs/guides/e2b.md) for the separate official SDK.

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

Use `box.Git().Clone(url, "repo")` in Go and `box.git().clone(url, "repo").await?` in Rust. Branch operations create and switch, check out or list branches. `diff` returns a binary patch against HEAD, excluding untracked files. `apply` applies a patch. Review the working tree before `commit`, which runs `git add -A` first.

For a private repository, store the complete read-only `Basic …` header value as workspace secret `agent--git`. Use a key with secret access and pass these creation options. Use a server running v1.3.0 or later. Keep credentials, queries and fragments out of the HTTPS URL. The proxy injects only Authorization for the exact host, port 443 and repository path. Only the two reads below qualify. Push and other repository paths are rejected.

```json
{"metadata":{"fc.sandbox.identity.name":"agent"},"network":{"allowOut":["git.example.org:443"],"rules":{"git.example.org:443":[{"transform":{"headers":{"fc.sandbox.network.git-repository":"/org/repo.git","Authorization":"${fc.sandbox.identity.apiKey:git}"}}}]}}}
```

- `GET /org/repo.git/info/refs?service=git-upload-pack`
- `POST /org/repo.git/git-upload-pack`

## Check from source

From the repository root, the following live checks each allocate one short-lived sandbox, exercise file transfer and commands, reconnect after a pause and request deletion.

| Client | Live example |
| --- | --- |
| [Python](python/opensandbox.py) | `PYTHONPATH=sdk/python python3 tests/sdk/native.py` |
| [TypeScript](typescript/index.mts) | `node tests/sdk/native.mts` with Node 24 |
| [Go](go/client.go) | `(cd sdk/go && go run ../../tests/sdk/native.go)` with Go 1.22+ |
| [Rust](rust/src/lib.rs) | `cargo test --manifest-path sdk/rust/Cargo.toml --test live -- --ignored` with Rust 1.95+ |

On an installed acceptance host, run `bash tests/accept.sh native-sdk` to test all clients and examples in an isolated namespace. The runner looks for Go in PATH and `/usr/local/go/bin`, Cargo in PATH and `$HOME/.cargo/bin`, and Node 22.6+ in PATH and `/opt/node22/bin`. Set `OPENSANDBOX_TEST_PYTHON` to an absolute interpreter path if `/usr/bin/python3` is unavailable. Browser checks explicitly skip when the image has no Chromium.

For a local HTTP contract check with no installation or key, run `node tests/sdk/contracts.mjs` with all four toolchains installed. Its fixture exercises token rotation and binary Connect frames. It cannot attest to real isolation, template readiness, browser behavior or remote TLS.

Pass an argument array to Python, TypeScript and Rust, or separate arguments to Go. The command result includes the exit code and separate binary output streams. A nonzero exit is a process result. A transport error may leave an operation in progress. Keep the sandbox ID and check its state before retrying. Resume returns a fresh handle with a new token. Rust also supports in-place resume.

## Agent workflows

Run these examples with `PYTHONPATH=sdk/python` and the same two environment variables. They use deterministic actions and require no model key.

- [Coding agent](../examples/coding_agent.py) writes a Node.js test, observes a failing implementation, replaces it and reruns the test.
- [Browser agent](../examples/browser_agent.py) requires the browser template. Chromium opens a private page inside the sandbox, fills and submits a form, then saves `browser-result.png` in the caller's directory.
- [Build a template](../examples/build_template.py) also needs `OPENSANDBOX_TEAM_ID`. It creates a reusable template, starts a sandbox from its ID and reads a marker. The template remains in the workspace until deleted.

The template methods accept a workspace ID, a name and the runtime configuration from the [template API example](../tests/template-api.mjs). Use `build_template` in Python and Rust, `buildTemplate` in TypeScript or `BuildTemplate` in Go. A returned ID identifies the template. Check readiness before relying on it.

## Docker images (v1.5)

Use a workspace key with permission to import templates. The worker must allow the image registry. Submit once and keep the job ID to poll again after a local timeout.

```python
from opensandbox import Client

client = Client()
job = client.import_image("my-python", "python:3.12-slim", memoryMB=512)
ready = client.wait_import(job["id"])
with client.create(ready["templateID"]) as sandbox:
    print(sandbox.id)
```

| Client | Submit | Wait | Docker save bytes |
| --- | --- | --- | --- |
| Python | `import_image` | `wait_import(id, timeout=900)` | `upload_image` |
| TypeScript | `importImage` | `waitImport(id, 900000)` | `uploadImage` |
| Go | `ImportImage` | `WaitImport(id, 15*time.Minute)` | `UploadImage` |
| Rust | `import_image` | `wait_import(id, Duration::from_secs(900))` | `upload_image` |

Use `opensandboxctl import-image my-python python:3.12-slim --wait` or replace the image reference with `--archive /tmp/image.tar`. The CLI reads the registry password from standard input for `registry-add NAME HOST USERNAME`. Pass only the saved credential ID via `--options '{"credentialID":"cred-example"}'`. Inspect progress with `opensandboxctl import-job ID`. The optional `--action` accepts `check`, `stop` (stop automatic updates), `retry` or `memory`.

## Run the first command during creation

Starting in v1.7, use a key with lifecycle and execution permissions to create a sandbox and run an argument vector in one synchronous request. Command timeout ranges from 1 to 30000 ms. A failed command still leaves a live sandbox. Check the command error and exit code, then destroy the sandbox when done. If an older gateway ignores the command, the client reports unsupported and never replays it.

- python `box, result = client.create_and_run(["/bin/echo", "ready"])`
- typescript `const { sandbox, result } = await client.createAndRun(["/bin/echo", "ready"])`
- go `box, result, err := client.CreateAndRun("base", 300, 30000, "/bin/echo", "ready")`
- rust `let (sandbox, result) = client.create_and_run("base", Duration::from_secs(300), &["/bin/echo", "ready"], Duration::from_secs(30)).await?.data;`
