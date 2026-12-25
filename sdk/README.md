# Native clients

[Home](../README.md) · [简体中文](README.zh-CN.md)

The [console and online documentation](../docs/quickstart.md) default to Simplified Chinese for Chinese browser locales and English otherwise. A manual selection overrides this default.

Use a workspace API key in `E2B_API_KEY`. Set `OPENSANDBOX_URL=http://127.0.0.1:18789` for a local installation. To move the same program to a hosted installation, change the URL to the HTTPS origin and supply that workspace's key. Plain HTTP is limited to numeric loopback addresses. No client launches a worker or runs commands on the caller's machine.

## Installation

Choose one command. Use a fresh virtual environment for Python and ES modules for Node.js. Until a package is published, use the source examples below.

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go@latest
cargo add opensandbox-sdk
```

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
