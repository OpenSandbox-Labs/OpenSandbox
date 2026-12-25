# OpenSandbox Labs for Python

建议在独立虚拟环境中运行 `python -m pip install opensandbox-labs`，避免与其他提供 `opensandbox` 模块的包混装。

将服务地址和工作区密钥分别写入环境变量 `OPENSANDBOX_URL` 和 `E2B_API_KEY`。

```python
from opensandbox import Client

with Client().create() as box:
    print(box.run(["echo", "hello"])["stdout"].decode())
```
