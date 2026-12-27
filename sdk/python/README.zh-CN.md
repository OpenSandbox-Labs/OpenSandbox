# OpenSandbox Labs for Python

建议在独立虚拟环境中运行 `python -m pip install opensandbox-labs`，避免与其他提供 `opensandbox` 模块的包混装。

将服务地址和工作区密钥分别写入环境变量 `OPENSANDBOX_URL` 和 `E2B_API_KEY`。

```python
from opensandbox import Client

with Client().create(network={"allowOut": ["github.com:443"]}) as box:
    print(box.run(["echo", "hello"])["stdout"].decode())
```

## 原生 Git API（v1.3.0）

在上例的沙箱释放前运行。模板需要 Git 和访问 GitHub 的权限。私有仓库使用出口代理注入凭据，HTTPS 地址中不要写令牌。

```python
box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git")
box.git.branch("agent-review")
print(box.git.log(limit=3))
```

## 创建时执行首条命令

v1.7 起，使用同时具备生命周期和执行权限的密钥，在一次同步请求中创建沙箱并执行命令。传入参数列表，超时为 1 至 30000 毫秒。创建成功后，即使命令启动失败也保留沙箱句柄。请检查命令错误与退出码，并在用完后销毁沙箱。旧网关忽略首命令时客户端会报告 unsupported，不自动重放。

`box, result = client.create_and_run(["/bin/echo", "ready"])`
