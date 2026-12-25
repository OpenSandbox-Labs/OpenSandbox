export default {
  create: [
    String.raw`from e2b import Sandbox, SandboxQuery
from sandbox_config import opts

box = Sandbox.create(
    "base", timeout=300, envs={"REPORT_FORMAT": "csv"},
    metadata={"task": "report"},
    lifecycle={"on_timeout": "pause", "auto_resume": True}, **opts
)
sandbox_id = box.sandbox_id
print(sandbox_id, box.commands.run("echo $REPORT_FORMAT").stdout)`,
    String.raw`connected = Sandbox.connect(sandbox_id, **opts)
print(connected.commands.run("pwd").stdout)`,
    String.raw`pages = Sandbox.list(query=SandboxQuery(metadata={"task": "report"}), limit=50, **opts)
while pages.has_next:
    for row in pages.next_items():
        print(row.sandbox_id, row.state)`,
    String.raw`info = connected.get_info()
print(info.sandbox_id, info.state, connected.is_running())`,
    String.raw`connected.set_timeout(600)
print(connected.get_info().end_at)`,
    String.raw`connected.kill()`,
    null, null
  ],
  pause: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
box = Sandbox.connect(sid, **opts)
box.pause(mode="full", request_timeout=230)
print(box.get_info().state)

# Run these lines when ready to continue.
resumed = Sandbox.connect(sid, timeout=1800, **opts)
print(resumed.commands.run("pwd").stdout)`,
    null
  ],
  auto: [
    String.raw`import os
from datetime import datetime, timedelta, timezone
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
end = datetime.now(timezone.utc)
for sample in box.get_metrics(start=end - timedelta(minutes=1), end=end):
    print(sample.timestamp, sample.cpu_used_pct, sample.cpu_count, sample.mem_total / 1048576)`,
    null
  ],
  resize: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
info = Sandbox.get_info(sid, **opts)
print(info.state)
if info.state == "running":
    box = Sandbox.connect(sid, **opts)
    samples = box.get_metrics()
    print(samples[-1] if samples else None)`,
    null, null
  ],
  delete: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

Sandbox.kill(os.environ["SANDBOX_ID"], **opts)`,
    null, null
  ],
  template: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create(os.environ["TEMPLATE_ID"], **opts)
try:
    print(box.commands.run("pwd").stdout)
finally:
    box.kill()`,
    String.raw`import httpx
from e2b import Sandbox
from sandbox_config import opts

def request(method, path, **kwargs):
    response = httpx.request(
        method, opts["api_url"].rstrip("/") + path,
        headers={"X-API-Key": opts["api_key"]}, timeout=opts["request_timeout"], **kwargs
    )
    response.raise_for_status()
    return response.json() if response.content else None

first = request("POST", "/console/templates", json={
    "name": "report-base", "base": "base", "cpuCount": 1, "memoryMB": 512, "diskSizeMB": 64,
    "initCommand": "mkdir -p reports", "startCommand": "echo ready > reports/status",
    "readyCommand": "grep -q ready reports/status"
})
if first["status"] != "ready":
    raise RuntimeError(first.get("lastError") or first["status"])
path = "/console/templates/" + first["id"]
check = Sandbox.create(first["id"], **opts)
try:
    print(check.commands.run("cat reports/status").stdout)
finally:
    check.kill()`,
    String.raw`updated = request("PATCH", path, json={"startCommand": "echo ready-v2 > reports/status"})
if updated["status"] != "ready":
    raise RuntimeError(updated.get("lastError") or updated["status"])
versions = request("GET", path + "/versions")
current = versions["current"]
print(current, [v["build"] for v in versions["versions"]])
trial = request("POST", "/sandboxes", json={
    "templateID": first["id"], "templateVersion": first["build"]
})
test = Sandbox.connect(trial["sandboxID"], **opts)
try:
    print(test.commands.run("cat reports/status").stdout)
finally:
    test.kill()`,
    null
  ],
  pool: [
    null,
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create(os.environ["TEMPLATE_ID"], **opts)
print(box.sandbox_id)`,
    null, null, null
  ],
  new: [
    String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create(
    "base", timeout=600, metadata={"task": "report"}, envs={"REPORT_FORMAT": "csv"}, **opts
)
print(box.sandbox_id)
box.files.write("/home/user/progress.txt", "step 1")
print(box.files.read("/home/user/progress.txt"))`
  ],
  connect: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
print("Before connecting", Sandbox.get_info(sid, **opts).state)
box = Sandbox.connect(sid, timeout=600, **opts)
print(box.sandbox_id == sid, box.is_running())
print(box.commands.run("ls -a /home/user").stdout)`
  ],
  list: [
    String.raw`from e2b import Sandbox, SandboxQuery, SandboxState
from sandbox_config import opts

query = SandboxQuery(state=[SandboxState.RUNNING], metadata={"task": "report"})
pages = Sandbox.list(query=query, limit=20, **opts)
total = 0
while pages.has_next:
    rows = pages.next_items()
    total += len(rows)
    for row in rows:
        print(row.sandbox_id, row.state, row.end_at)
print("Matches", total)`
  ],
  kill: [
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
removed = Sandbox.kill(sid, **opts)
print(sid, "Released" if removed else "Sandbox not found")`
  ],
  timeout: [
    String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("base", timeout=300, lifecycle={"on_timeout": "pause", "auto_resume": True}, **opts)
try:
    before = box.get_info()
    box.set_timeout(600)
    after = box.get_info()
    print(before.end_at.isoformat(), after.end_at.isoformat())
finally:
    box.kill()`
  ],
  env: [
    String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("base", envs={"REPORT_FORMAT": "csv"}, **opts)
try:
    command = 'echo "$REPORT_FORMAT"'
    print(box.commands.run(command).stdout.strip())
    print(box.commands.run(command, envs={"REPORT_FORMAT": "json"}).stdout.strip())
    print(box.commands.run(command).stdout.strip())
finally:
    box.kill()`
  ],
  metadata: [
    String.raw`from uuid import uuid4
from e2b import Sandbox, SandboxQuery
from sandbox_config import opts

task_id = str(uuid4())
box = Sandbox.create("base", metadata={"taskId": task_id, "job": "report"}, **opts)
try:
    print(box.get_info().metadata)
    pages = Sandbox.list(query=SandboxQuery(metadata={"taskId": task_id}), **opts)
    print(any(row.sandbox_id == box.sandbox_id for row in pages.next_items()))
finally:
    box.kill()`
  ],
  git: [
    String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("base", **opts)
path = "/home/user/report"
try:
    print(box.commands.run("git --version").stdout)
    box.git.init(path, initial_branch="main")
    box.git.configure_user("Report Bot", "report@example.com", scope="local", path=path)
    box.files.write(path + "/README.md", "# Report\n")
    box.git.add(path, files=["README.md"])
    box.git.commit(path, "docs: add report overview")
    copy = "/home/user/copy"
    box.git.clone(path, path=copy, branch="main")
    box.git.create_branch(copy, "analysis")
    box.git.checkout_branch(copy, "main")
    print("Current branch", box.git.branches(copy).current_branch)
    print(box.commands.run("git log -1 --oneline", cwd=path).stdout)
    print(box.git.status(path).is_clean)
finally:
    box.kill()`
  ],
  resume: [
    String.raw`from e2b_code_interpreter import Sandbox
from sandbox_config import opts

sbx = Sandbox.create(
    "code-interpreter-v1", timeout=300,
    lifecycle={"on_timeout": "pause", "auto_resume": True}, **opts
)
try:
    sbx.files.write("batch.txt", "batch-07")
    first = sbx.run_code("const subtotal = 120 + 80; subtotal", language="javascript")
    print("Round one", first.text)
    sbx.pause()
    print("Paused", sbx.sandbox_id)`,
    String.raw`    resumed = Sandbox.connect(sbx.sandbox_id, timeout=300, **opts)
    batch = resumed.files.read("batch.txt")
    second = resumed.run_code("subtotal + 60", language="javascript")
    print("Round two", batch, second.text)
finally:
    sbx.kill()`
  ],
  scale: [
    String.raw`from uuid import uuid4
import httpx
from e2b import Sandbox
from sandbox_config import opts

key = str(uuid4())
response = httpx.post(
    opts["api_url"].rstrip("/") + "/sandboxes",
    headers={"X-API-Key": opts["api_key"], "Idempotency-Key": key},
    timeout=opts["request_timeout"],
    json={
        "templateID": "base", "diskSizeMB": 64, "timeout": 600,
        "autoscaling": {
            "min": {"cpuCount": 0.25, "memoryMB": 256},
            "max": {"cpuCount": 1, "memoryMB": 768}
        }
    }
)
response.raise_for_status()
sid = response.json()["sandboxID"]
print("Sandbox ID", sid)
sbx = Sandbox.connect(sid, timeout=600, **opts)
print(sbx.commands.run("pwd").stdout.strip())`,
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
for sample in box.get_metrics():
    print(sample.timestamp, sample.cpu_count, sample.mem_total / 1048576)`,
    String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
print("Released", Sandbox.kill(sid, **opts))`
  ],
  mcp: [null]
}
