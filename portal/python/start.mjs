// Python SDK 的超时单位是秒。只传网关和凭证，不在文档中保存工作区密钥。
const config = `import os

url = os.environ["OPENSANDBOX_URL"]
opts = dict(api_key=os.environ["E2B_API_KEY"], api_url=url,
            sandbox_url=url, request_timeout=240)`
const pre = `import os
from e2b import Sandbox
from sandbox_config import opts`
const connect = `${pre}

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)`
const info = `${pre}

info = Sandbox.get_info(os.environ["SANDBOX_ID"], **opts)
print(info.sandbox_id, info.state)`
const list = limit => `from e2b import Sandbox, SandboxQuery, SandboxState
from sandbox_config import opts

pages = Sandbox.list(query=SandboxQuery(state=[SandboxState.RUNNING]), limit=${limit}, **opts)
while pages.has_next:
    for row in pages.next_items():
        print(row.sandbox_id, row.state)`
// e2b 2.68.1 的指标模型要求 timestampUnix，当前网关返回 ISO 时间 timestamp。
// 直接读取同一路由，同时避免为了查指标而连接或唤醒实例。
export const metrics = `import os
from urllib.parse import quote
import httpx
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]

def metrics(seconds=21600):
    url = opts["api_url"].rstrip("/") + "/sandboxes/" + quote(sid, safe="") + "/metrics"
    response = httpx.get(url, params={"range": seconds},
                         headers={"X-API-Key": opts["api_key"]}, timeout=opts["request_timeout"])
    response.raise_for_status()
    return response.json()
`
export default {
  lifecycle: [String.raw`import os
from uuid import uuid4
import httpx

job_id = str(uuid4())
print("Creation idempotency key", job_id)
response = httpx.post(
    os.environ["OPENSANDBOX_URL"] + "/sandboxes",
    headers={"X-API-Key": os.environ["E2B_API_KEY"], "Idempotency-Key": job_id},
    json={"templateID": "base", "timeout": 300},
    timeout=120,
)
response.raise_for_status()
print(response.json()["sandboxID"])`],
  sdk: [String.raw`from e2b import Sandbox
${config}

box = Sandbox.create("base", timeout=300, **opts)
try:
    print("Sandbox ID", box.sandbox_id)
    box.files.write("/home/user/input.txt", "120\n80\n60\n")
    result = box.commands.run("wc -l < /home/user/input.txt")
    print("Records", result.stdout.strip())
    print("First record", box.files.read("/home/user/input.txt").splitlines()[0])
finally:
    box.kill()`],
  e2b: [config, String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("base", timeout=300, **opts)
sid = box.sandbox_id
try:
    box.files.write("/home/user/items.txt", "apple\npear\n")
    result = box.commands.run("wc -l < /home/user/items.txt")
    print("Items", result.stdout.strip())
    box.set_timeout(600)
    print("Expires", box.get_info().end_at)
    box.pause()
    print("Paused", Sandbox.get_info(sid, **opts).state)
    resumed = Sandbox.connect(sid, timeout=300, **opts)
    lines = resumed.files.read("/home/user/items.txt").splitlines()
    print("Restored", resumed.sandbox_id == sid, ",".join(lines))
finally:
    Sandbox.kill(sid, **opts)`, list(20), `${connect}
print(box.sandbox_id, box.commands.run("pwd").stdout.strip())`],
  browser: [`${connect}
box.files.write("/home/user/public/check.html",
                """<button onclick="this.textContent='Done'">Run</button>""")`],
  objects: [`${connect}
data = box.files.read("/home/user/input.txt")
box.files.write("/home/user/result.txt", data.strip())`],
  images: [info],
  cost: [`${metrics}
for row in metrics(60):
    print(row["timestamp"], row["cpuUsedPct"], row["memUsed"], row["diskUsed"])`],
  keys: [`from e2b import Sandbox
from sandbox_config import opts

page = Sandbox.list(limit=1, **opts)
print([row.sandbox_id for row in page.next_items()])`],
  switch: [info],
  quota: [list(50)],
  market: [`${pre}

box = Sandbox.create("base", timeout=120, **opts)
try:
    print(box.commands.run("printf ready").stdout)
finally:
    box.kill()`],
  'cli-kill': [`${pre}

Sandbox.kill(os.environ["SANDBOX_ID"], **opts)`],
  'cli-run': [String.raw`${connect}
result = box.commands.run("printf 'hello OpenSandbox\\n'", timeout=5)
print(result.stdout, result.stderr, result.exit_code)`],
  'log-config': [null,`${connect}
box.commands.run("echo started; echo completed",
                 on_stdout=lambda chunk: print(chunk, end=""))`],
  options: [list(10).replace('from sandbox_config import opts', config).replace('while pages.has_next:', 'if pages.has_next:')],
}
