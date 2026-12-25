# Native SDK checks

[Set the gateway and workspace key](../guides/README.md) and run from the repository root. Each check uses a real sandbox. A command deliberately exits with code 7. The client verifies binary output, diagnostics and file contents after resume. A successful test exits with code 0.

## Python

Import `Client` from the [source module](../../sdk/python/opensandbox.py). The context manager handles cleanup. Pass bytes to `write` and compare `read` with the original bytes.

```bash
PYTHONPATH=sdk/python python3 tests/sdk/native.py
```

## TypeScript

Use Node.js 24 to run the [TypeScript client](../../sdk/typescript/index.mts) directly. Await each operation and call `destroy()` in a finally block.

```bash
node tests/sdk/native.mts
```

## Go

Use Go 1.22 or later. Run in the [Go module](../../sdk/go/client.go) so the example resolves its local import. Check the error returned by `FromEnv()` before creating an instance.

```bash
(cd sdk/go && go run ../../tests/sdk/native.go)
```

See [all client examples](../../sdk/README.md), including Rust.
