// 和官网构建共用示例源，不在测试里另写一套 SDK 调用。
import { python } from '../portal/languages.mjs'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'

const interpreter = process.env.OPENSANDBOX_GUIDE_PYTHON || 'python3'
const samples = Object.entries(python).flatMap(([id, codes]) =>
  (id === 'resume' ? [codes.join('\n')] : codes).map((code, i) => [id + i, code]).filter(([, code]) => code))
execFileSync(interpreter, ['-c', 'import sys,json\nfor name,src in json.load(sys.stdin): compile(src,name,"exec")'],
  {input: JSON.stringify(samples)})
console.log('PASS Python syntax:', samples.length, 'scripts')
// 直接执行手册里的管理示例。离线替身只检查登录流程和凭据边界，不依赖邮箱或已安装的 SDK。
const template = python.template.slice(1).filter(Boolean)
execFileSync(interpreter, ['-c', String.raw`
import json, os, sys
from types import SimpleNamespace
from unittest.mock import Mock, patch

origin = "https://gateway.example"
opts = dict(api_url=origin, api_key="workspace-key", request_timeout=240)
sdk = Mock()
steps = iter([
    ("POST", "/console/login/code", {"challengeID": "challenge"}),
    ("POST", "/console/login", {"session": "tenant-session"}),
    ("POST", "/console/templates", {"status": "ready", "id": "tpl-1", "build": "rev-1"}),
    ("PATCH", "/console/templates/tpl-1", {"status": "ready", "build": "rev-2"}),
    ("GET", "/console/templates/tpl-1/versions", {"current": "rev-2", "versions": [{"build": "rev-1"}]}),
    ("POST", "/sandboxes", {"sandboxID": "rl-trial"}),
    ("DELETE", "/sandboxes/rl-trial", None),
    ("DELETE", "/ops/login", None),
])
def request(method, url, *, headers, timeout, **kwargs):
    verb, path, body = next(steps)
    assert (method, url, timeout) == (verb, origin + path, 240)
    assert not kwargs.get("follow_redirects")
    if path.startswith("/console/login"):
        assert not headers
        assert kwargs["json"]["email"] == "user@example.com"
        if path == "/console/login":
            assert kwargs["json"]["challengeID"] == "challenge" and kwargs["json"]["code"] == "123456"
    else:
        assert headers == {"X-OpenSandbox-Session": "tenant-session", "X-OpenSandbox-Team": "project"}
    if path == "/sandboxes":
        assert kwargs["json"] == {"templateID": "tpl-1", "templateVersion": "rev-1"}
    return SimpleNamespace(raise_for_status=lambda: None, content=bool(body), json=lambda: body)

modules = dict(httpx=SimpleNamespace(request=request), e2b=SimpleNamespace(Sandbox=sdk),
               sandbox_config=SimpleNamespace(opts=opts))
create, update = json.load(sys.stdin)
scope = {}
with patch.dict(sys.modules, modules), patch.dict(os.environ, {"OPENSANDBOX_TEAM": "project"}), \
     patch("builtins.input", return_value="user@example.com"), patch("getpass.getpass", return_value="123456"), \
     patch("atexit.register") as cleanup:
    exec(create, scope)
    exec(update, scope)
    cleanup.assert_called_once()
    logout, *args = cleanup.call_args[0]
    logout(*args)
assert next(steps, None) is None
sdk.create.assert_called_once_with("tpl-1", **opts)
sdk.connect.assert_called_once_with("rl-trial", **opts)
sdk.create.return_value.kill.assert_called_once()
scope["request"] = Mock(return_value={"status": "ready", "lastError": "build failed"})
try:
    exec(update, scope)
    raise AssertionError("A failed build must not pass on the previous ready version")
except RuntimeError as error:
    assert str(error) == "build failed"
scope["request"].assert_called_once()
`], { input: JSON.stringify(template) })
console.log('PASS Python template login, workspace and logout (mock)')
// 使用服务实际返回的非空指标行。只读查询不能先连接或唤醒实例。
const metrics = [python.cost[0], python.auto[0], python.resize[0], python.scale[1], python.monitor[0]]
execFileSync(interpreter, ['-c', String.raw`
import json, os, sys
from types import SimpleNamespace
from unittest.mock import Mock

opts = dict(api_url="https://gateway.example", api_key="workspace-key", request_timeout=240)
row = dict(timestamp="2026-01-01T00:00:00Z", cpuUsedPct=10, cpuCount=0.25, memUsed=123, memCache=0,
           memTotal=536870912, diskUsed=456, diskTotal=67108864)
os.environ["SANDBOX_ID"] = "rl-example"
sys.modules["sandbox_config"] = SimpleNamespace(opts=opts)
sys.modules["e2b"] = SimpleNamespace(Sandbox=SimpleNamespace(get_info=lambda *a, **k: SimpleNamespace(state="running")))
for script, seconds in zip(json.load(sys.stdin), [60, 60, 21600, 21600, 60]):
    get = Mock(return_value=SimpleNamespace(raise_for_status=lambda: None, json=lambda: [row]))
    sys.modules["httpx"] = SimpleNamespace(get=get)
    output = Mock()
    exec(script, {"print": output})
    get.assert_called_once_with(opts["api_url"] + "/sandboxes/rl-example/metrics", params={"range": seconds},
                                headers={"X-API-Key": opts["api_key"]}, timeout=240)
    assert row["timestamp"] in str(output.call_args)
`], { input: JSON.stringify(metrics) })
console.log('PASS Python metrics examples with a nonempty sample (mock)')
if (process.argv.includes('--live')) {
  assert.match(process.env.OPENSANDBOX_URL || '', /^http:\/\/127\.0\.0\.1:\d+$/)
  assert.ok(process.env.E2B_API_KEY && interpreter.startsWith('/'))
  const cwd = mkdtempSync(join(tmpdir(),'os-manual-'))
  try {
    writeFileSync(join(cwd,'sandbox_config.py'), python.e2b[0])
    const checks = {sdk0:/Records 3[\s\S]*First record 120/,e2b1:/Restored True apple,pear/,
      e2b2:/.*/,create0:/csv/,watch0:/ok/,run0:/checked/,files0:/hello/,code0:/260/,resume0:/batch-07 260/,
      stop0:/Kill requested True\s+Exit code 137\s+Still running False\s+ready/}
    const failures = []
    for (const [name, code] of samples) {
      if (!(name in checks) && !process.argv.slice(2).includes(name)) continue
      const script = name === 'create0' ? python.create.filter(Boolean).join('\n') : code
      writeFileSync(join(cwd, 'example.py'), script)
      try {
        const out = execFileSync(interpreter,['example.py'],{cwd,timeout:180000,encoding:'utf8'})
        assert.match(out,checks[name] || /.*/,name)
        console.log('PASS', name)
      } catch (error) {
        failures.push(name)
        console.error('FAIL',name,error.message.split('\n').at(-1))
      }
    }
    assert.deepEqual(failures, [])
  } finally {
    rmSync(cwd,{recursive:true,force:true})
  }
}
