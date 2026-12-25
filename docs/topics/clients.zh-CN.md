# 验证原生 SDK

[设置网关地址和工作区密钥](../guides/README.zh-CN.md)，在仓库根目录执行命令。每个验证都会创建真实沙箱。示例故意让命令以退出码 7 结束，客户端检查二进制输出、诊断信息以及恢复后的文件内容。测试通过时退出码为 0。

## Python

从[源码模块](../../sdk/python/opensandbox.py)导入 `Client`，通过上下文管理器清理资源。向 `write` 传入字节串，恢复后将 `read` 的结果与原始字节串比较。

```bash
PYTHONPATH=sdk/python python3 tests/sdk/native.py
```

## TypeScript

用 Node.js 24 直接运行 [TypeScript 客户端](../../sdk/typescript/index.mts)。逐次等待异步操作完成，在 finally 中调用 `destroy()`。

```bash
node tests/sdk/native.mts
```

## Go

使用 Go 1.22 或以上版本。在 [Go 模块](../../sdk/go/client.go)目录下执行，便于示例解析本地依赖。创建实例前先检查 `FromEnv()` 返回的错误。

```bash
(cd sdk/go && go run ../../tests/sdk/native.go)
```

查看包含 Rust 在内的[完整客户端示例](../../sdk/README.zh-CN.md)。
