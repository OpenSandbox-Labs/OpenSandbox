# OpenSandbox Labs for Python

Install in an isolated environment with `python -m pip install opensandbox-labs`. Do not install another distribution providing the same `opensandbox` module in this environment.

Set `OPENSANDBOX_URL` to the API origin and `E2B_API_KEY` to your workspace key.

```python
from opensandbox import Client

with Client().create(network={"allowOut": ["github.com:443"]}) as box:
    print(box.run(["echo", "hello"])["stdout"].decode())
```

## Native Git API (v1.3.0)

Run before cleanup in the example above. The template needs Git and access to GitHub. For private repositories, inject credentials at the egress proxy and keep tokens out of HTTPS URLs.

```python
box.git.clone("https://github.com/OpenSandbox-Labs/OpenSandbox.git")
box.git.branch("agent-review")
print(box.git.log(limit=3))
```
