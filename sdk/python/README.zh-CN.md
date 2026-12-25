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
