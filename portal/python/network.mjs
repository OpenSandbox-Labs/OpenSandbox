export default {
  'network': [String.raw`from e2b import Sandbox
from sandbox_config import opts

closed = {"allow_out": [], "deny_out": ["0.0.0.0/0"], "rules": {}}
box = Sandbox.create(network={**closed, "allow_out": ["example.com"]}, **opts)
try:
    check = 'curl --http1.1 --cacert /tmp/opensandbox-outbound.crt -fsS -o /dev/null -w "%{http_code}" https://example.com/'
    print(box.commands.run(check).stdout)
    box.update_network(closed)
    print(box.commands.run(check + ' || echo " exit=$?"').stdout)
finally:
    box.kill()`, null, null],
  'preview': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
print(box.get_host(8000))
print(box.commands.run("curl -sS -w ' HTTP %{http_code}' http://127.0.0.1:8000/docs").stdout)`, null, null, null],
  'domains': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

config = {**opts, "api_url": os.environ["OPENSANDBOX_API_URL"]}
info = Sandbox.get_info(os.environ["SANDBOX_ID"], **config)
print(info.sandbox_id, info.state)`, null, null, null, null],
  'headers': [String.raw`import json
import os
from e2b import Sandbox
from sandbox_config import opts

token = os.environ["API_TOKEN"]
if not token:
    raise ValueError("Set API_TOKEN on the client")

def policy(headers):
    return {
        "allow_out": ["api.example.com"],
        "deny_out": ["0.0.0.0/0"],
        "rules": {"api.example.com:443": [{"transform": {"headers": headers}}]},
    }

box = Sandbox.create(network=policy({"Authorization": f"Bearer {token}"}), **opts)
try:
    request = 'curl --http1.1 --cacert /tmp/opensandbox-outbound.crt -sS -o /dev/null -w "%{http_code}" https://api.example.com/v1/me'
    print(box.commands.run(request).stdout)
    box.update_network(policy({
        "fc.sandbox.network.header-value-replacements": json.dumps([
            {"placeholder": "TOKEN_PLACEHOLDER", "value": token}
        ])
    }))
    command = request + " -H 'Authorization: Bearer TOKEN_PLACEHOLDER'"
    print(box.commands.run(command).stdout)
finally:
    box.kill()`],
  'volumes': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create(volume_mounts={"/mnt/data": os.environ["VOLUME_ID"]}, **opts)
print(box.sandbox_id)
print(box.commands.run("ls -la /mnt/data").stdout)`, null],
  'mount': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
print(box.commands.run("ls -la /mnt/live/data").stdout)`, null, null],
  'snapshot': [String.raw`import time
import os
from e2b import Sandbox
from sandbox_config import opts

os.environ["E2B_API_URL"] = opts["api_url"]
config = {**opts, "request_timeout": 300}
box = Sandbox.connect(os.environ["SANDBOX_ID"], **config)
name = f"trial-{time.time_ns() // 1_000_000}"
path = f"/home/user/{name}.json"
box.files.write(path, '{"step":1}')
point = box.create_snapshot(name=name, mode="full", request_timeout=300)
print(point.snapshot_id, point.names)

restored = Sandbox.create(point.snapshot_id, **config)
try:
    print(restored.sandbox_id, restored.files.read(path))
finally:
    restored.kill()
`, String.raw`disk = Sandbox.create_snapshot(box.sandbox_id, name=name + ":v1", mode="filesystem", **config)
pages = Sandbox.list_snapshots(sandbox_id=box.sandbox_id, name=name, limit=1, **config)
while pages.has_next:
    print(pages.next_items())`, String.raw`Sandbox.delete_snapshot(disk.names[0] if disk.names else disk.snapshot_id, **config)
Sandbox.delete_snapshot(point.snapshot_id, **config)`, String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
child, = box.fork(count=1, timeout=120)
if isinstance(child, Exception):
    raise child
try:
    print(box.sandbox_id, child.sandbox_id)
    print(child.files.list("/home/user"))
finally:
    child.kill()`, null, null],
  'monitor': [String.raw`from datetime import datetime, timedelta, timezone
import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
end = datetime.now(timezone.utc)
for m in box.get_metrics(start=end - timedelta(minutes=1), end=end):
    print(m.timestamp, m.cpu_used_pct, m.mem_used, m.mem_total, m.disk_used, m.disk_total)`, null, null, null],
  'events': [null, String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
print(box.commands.list())
print(box.files.read("/home/user/app.log"))`, null, null],
  'http': [String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("web", **opts)
try:
    print(box.commands.run("wget -qO- http://127.0.0.1:8000/").stdout)
    print(box.get_host(8000))
finally:
    box.kill()`],
  'custom-domain': [String.raw`import httpx
import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
host = box.get_host(8000)
if host != f"8000-{box.sandbox_id}.apps.example.com":
    raise ValueError("Check the domain and port")
if not box.traffic_access_token:
    raise ValueError("Missing traffic access token")
response = httpx.get(f"https://{host}/", follow_redirects=False,
                     headers={"e2b-traffic-access-token": box.traffic_access_token})
print(response.status_code)`],
  'private': [String.raw`from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.create("base", network={"allow_public_traffic": False}, **opts)
try:
    print(box.commands.run("echo ready").stdout)
finally:
    box.kill()`],
  'audit': [String.raw`from uuid import uuid4
import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
request_id = str(uuid4())
print(box.sandbox_id, request_id)
result = box.commands.run(
    'curl --http1.1 --cacert /tmp/opensandbox-outbound.crt -sS -o /dev/null -w "%{http_code}" '
    f'-H "X-Request-ID: {request_id}" https://api.example.com/health'
)
print(result.stdout)`, null],
  'update-network': [String.raw`from e2b import Sandbox
from sandbox_config import opts

closed = {"allow_out": [], "deny_out": ["0.0.0.0/0"], "rules": {}}
box = Sandbox.create(**opts)
try:
    box.update_network({**closed, "allow_out": ["example.com"]})
    check = 'curl --http1.1 --cacert /tmp/opensandbox-outbound.crt -fsS -o /dev/null -w "%{http_code}" https://example.com/'
    print(box.commands.run(check).stdout)
    box.update_network(closed)
    print(box.commands.run(check + ' || echo " exit=$?"').stdout)
    print(box.commands.run("echo ready").stdout)
finally:
    box.kill()`],
  'credential-limits': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

box = Sandbox.connect(os.environ["SANDBOX_ID"], **opts)
box.update_network({"allow_out": [], "deny_out": ["0.0.0.0/0"], "rules": {}})`],
  'storage-errors': [String.raw`import os
from e2b import Sandbox
from sandbox_config import opts

sid = os.environ["SANDBOX_ID"]
info = Sandbox.get_info(sid, **opts)
print(info.state)
if info.state == "running":
    box = Sandbox.connect(sid, **opts)
    print(box.commands.list())
    print(box.commands.run("ls -la /mnt/live").stdout)`],
  'append-volume': [String.raw`from uuid import uuid4
from urllib.parse import quote
import httpx
import os
from e2b import Sandbox
from sandbox_config import opts

seed = os.environ["SEED_VOLUME_NAME"]
data = os.environ["DATA_VOLUME_NAME"]
if not seed or not data or seed == data:
    raise ValueError("Set two distinct test volume names")

def create(mounts):
    return Sandbox.create(timeout=600, volume_mounts=mounts, **opts)

marker = str(uuid4())
filename = f"check-{marker}.txt"
box = create({"/mnt/seed": seed})
try:
    sid = quote(box.sandbox_id, safe="")
    response = httpx.post(
        opts["api_url"].rstrip("/") + f"/sandboxes/{sid}/fc-volume-mounts",
        headers={"X-API-Key": opts["api_key"]},
        json={"namedVolumeMounts": [{"name": data, "path": "/mnt/live/data"}]},
        timeout=240, follow_redirects=False,
    )
    if response.status_code != 204:
        raise RuntimeError(f"Mount failed: HTTP {response.status_code}")
    print(box.get_info().volume_mounts)
    path = "/mnt/live/data/" + filename
    box.files.write(path, marker)
    if box.files.read(path) != marker:
        raise RuntimeError("Readback failed")
finally:
    box.kill()

other = create({"/mnt/reused": data})
try:
    if other.files.read("/mnt/reused/" + filename) != marker:
        raise RuntimeError("Cross-instance readback failed")
    print("Cross-instance readback succeeded", filename)
finally:
    other.kill()`],
}
