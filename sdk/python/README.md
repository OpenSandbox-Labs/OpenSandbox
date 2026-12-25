# OpenSandbox Labs for Python

Install in an isolated environment with `python -m pip install opensandbox-labs`. Do not install another distribution providing the same `opensandbox` module in this environment.

Set `OPENSANDBOX_URL` to the API origin and `E2B_API_KEY` to your workspace key.

```python
from opensandbox import Client

with Client().create() as box:
    print(box.run(["echo", "hello"])["stdout"].decode())
```
