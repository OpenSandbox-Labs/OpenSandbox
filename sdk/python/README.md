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

## Run the first command during creation

Starting in v1.7, use a key with lifecycle and execution permissions to create a sandbox and run an argument vector in one synchronous request. Command timeout ranges from 1 to 30000 ms. A failed command still leaves a live sandbox. Check the command error and exit code, then destroy the sandbox when done. If an older gateway ignores the command, the client reports unsupported and never replays it.

`box, result = client.create_and_run(["/bin/echo", "ready"])`
