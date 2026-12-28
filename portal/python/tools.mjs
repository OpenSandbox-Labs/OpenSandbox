// 共用创建和清理逻辑，让每个独立示例都能直接复制运行。
function example(body, interpreter = false, name = 'box') {
  const sdk = interpreter ? 'e2b_code_interpreter' : 'e2b'
  const template = interpreter ? 'code-interpreter-v1' : 'base'
  return `from ${sdk} import Sandbox
from sandbox_config import opts

${name} = Sandbox.create("${template}", timeout=300, **opts)
try:
${body.replace(/^(.+)$/gm, '    $1')}
finally:
    ${name}.kill()`
}

const code = body => example(body, true)

export default {
  run: [example(String.raw`r = box.commands.run("pwd; echo checked >&2", cwd="/home/user", timeout=15)
print(r.stdout.strip(), r.stderr.strip(), r.exit_code)`),
    example(String.raw`result = box.commands.run('printf "%s" "$STAGE"', user="user",
                          cwd="/home/user", envs={"STAGE": "build"})
print(result.stdout)`)],
  stream: [example(String.raw`import sys

r = box.commands.run("echo start; sleep 1; echo done >&2",
                     on_stdout=sys.stdout.write, on_stderr=sys.stderr.write)
print("Exit code", r.exit_code)`)],
  background: [example(String.raw`job = box.commands.run("wc -l", background=True, stdin=True, timeout=30)
print("PID", job.pid)
job.send_stdin("red\nblue\n")
job.close_stdin()
print("Lines", job.wait().stdout.strip())`),
    example(String.raw`job = box.commands.run('read -r line && printf "%s" "$line"',
                       background=True, stdin=True, timeout=15)
box.commands.send_stdin(job.pid, "ready\n")
print(job.wait().stdout)`)],
  pty: [example(String.raw`import sys
from e2b import PtySize

term = box.pty.create(PtySize(rows=24, cols=80), timeout=15)
box.pty.resize(term.pid, PtySize(rows=32, cols=100))
box.pty.send_stdin(term.pid, b"stty size\nexit\n")
term.wait(on_pty=sys.stdout.buffer.write)`)],
  stop: [example(String.raw`from e2b import CommandExitException

job = box.commands.run("sleep 60", background=True, timeout=15)
print("Kill requested", box.commands.kill(job.pid))
try:
    job.wait()
except CommandExitException as error:
    if error.exit_code != 137:
        raise
    print("Exit code", error.exit_code)
print("Still running", any(p.pid == job.pid for p in box.commands.list()))
print(box.commands.run("echo ready").stdout)`)],
  read: [example(String.raw`box.files.make_dir("parts")
box.files.write_files([
    dict(path="parts/a.txt", data="east"),
    dict(path="parts/b.txt", data="west"),
])
parts = [box.files.read(f"parts/{k}.txt") for k in ("a", "b")]
box.files.write("joined.txt", ",".join(parts))
print(box.files.read("joined.txt"))`),
    example(String.raw`from io import BytesIO

box.files.write("report.csv", BytesIO(b"east,west"), gzip=True, user="user")
stream = box.files.read("report.csv", format="stream")
print(b"".join(stream).decode())`)],
  transfer: [example(String.raw`data = bytes([0, 127, 128, 255])
box.files.write("sample.bin", data, use_octet_stream=True)
output = box.files.read("sample.bin", format="bytes")
print("Same content", output == data)`),
    example(String.raw`import httpx

path = "/home/user/result.txt"
options = dict(use_signature_expiration=120, user="user")
# e2b 2.68.1 exposes this token only through a private property.
headers = {"E2B-Sandbox-Id": box.sandbox_id, "X-Access-Token": box._envd_access_token}
with httpx.Client(headers=headers, follow_redirects=False) as client:
    upload = client.post(box.upload_url(path, **options), files={"file": ("result.txt", b"ready")})
    upload.raise_for_status()
    download = client.get(box.download_url(path, **options))
    download.raise_for_status()
    print(download.text)`)],
  stat: [example(String.raw`box.files.write("note.txt", "café!")
info = box.files.get_info("note.txt")
print(info.name, info.type.value, info.size)
print("Mode", format(info.mode, "o"))`),
    example(String.raw`box.commands.run("ln -s note.txt alias", cwd="/home/user")
box.files.write("note.txt", "hello")
alias = box.files.get_info("/home/user/alias")
print(alias.type, alias.symlink_target)`)],
  'file-metadata': [example(String.raw`import json

path = "orders.csv"
box.files.write(path, "id,total\n1,25\n")
box.files.write(path + ".json", json.dumps({"source": "demo", "version": 1}))
meta = json.loads(box.files.read(path + ".json"))
print(meta["source"], meta["version"])`)],
  watch: [example(String.raw`import time

box.files.make_dir("out")
box.files.write("out/ready", "ok")
deadline = time.monotonic() + 5
while time.monotonic() < deadline:
    if any(entry.name == "ready" for entry in box.files.list("out")):
        print(box.files.read("out/ready"))
        break
    time.sleep(0.25)
else:
    raise TimeoutError("No ready marker")`)],
  'run-code': [code(String.raw`r = box.run_code("Math.ceil(83 / 20)", language="javascript")
if r.error:
    raise RuntimeError(r.error)
print("Pages", r.text)`)],
  contexts: [code(String.raw`a = box.create_code_context(language="javascript")
b = box.create_code_context(language="javascript")
for context, n in [(a, 3), (b, 8)]:
    r = box.run_code(f"let count = {n}", context=context)
    if r.error:
        raise RuntimeError(r.error)
for context in [a, b]:
    r = box.run_code("++count", context=context)
    if r.error:
        raise RuntimeError(r.error)
    print(r.text)
    box.remove_code_context(context)`)],
  results: [code(String.raw`for source in ['console.log("reading"); 7 * 8', 'throw new Error("invalid")']:
    r = box.run_code(source, language="javascript")
    if r.error:
        print(r.error.name, r.error.value)
    else:
        print(r.logs.stdout, r.text, len(r.results))`)],
  analysis: [code(String.raw`r = box.run_code("""
    const amounts = [12, null, 0, 18].filter(Number.isFinite)
    JSON.stringify({
      count: amounts.length,
      mean: amounts.reduce((sum, x) => sum + x, 0) / amounts.length
    })
""", language="javascript")
if r.error:
    raise RuntimeError(r.error)
print(r.text)`)],
  'code-stream': [code(String.raw`r = box.run_code('console.log("loading"); console.log("ready"); 42',
                 language="javascript",
                 on_stdout=lambda msg: print(msg.line, end="", flush=True))
if r.error:
    raise RuntimeError(r.error)
print("Final value", r.text)`)],
  languages: [code(String.raw`for language, source in [
    ("javascript", "6 * 7"),
    ("typescript", "const n: number = 6; n * 7"),
    ("python", "6 * 7"),
]:
    r = box.run_code(source, language=language)
    print(language, r.error or r.text)`)],
  charts: [code(String.raw`from pathlib import Path

r = box.run_code("({ widths: [3, 7, 5].map(n => n * 20) })", language="javascript")
if r.error:
    raise RuntimeError(r.error)
bars = "".join(
    f'<rect x="10" y="{10 + i * 30}" width="{int(w)}" height="20" fill="#0064c8"/>'
    for i, w in enumerate(r.results[-1].json["widths"])
)
svg = '<svg xmlns="http://www.w3.org/2000/svg" width="170" height="100">'
Path("opensandbox-bars.svg").write_text(svg + bars + "</svg>", encoding="utf-8")`)],
  compat: [String.raw`from e2b import Sandbox
from sandbox_config import opts

page = Sandbox.list(limit=10, **opts)
for item in page.next_items():
    print(item.sandbox_id, item.state)`],
  commands: [example(String.raw`from e2b import CommandExitException

try:
    result = sbx.commands.run("pwd", cwd="/home/user", timeout=15)
    print(result.stdout.strip(), result.exit_code)
except CommandExitException as error:
    print(error.exit_code, error.stderr)
    raise SystemExit(1)`, false, 'sbx'),
    example(String.raw`import sys
from contextlib import suppress
from e2b import PtySize, SandboxException

terminal = sbx.pty.create(PtySize(rows=24, cols=80), timeout=30)
try:
    sbx.pty.resize(terminal.pid, PtySize(rows=30, cols=100))
    sbx.pty.send_stdin(terminal.pid, b"pwd\nexit\n")
    terminal.wait(on_pty=sys.stdout.buffer.write)
finally:
    with suppress(SandboxException):
        sbx.pty.kill(terminal.pid)`, false, 'sbx')],
  files: [example(String.raw`sbx.files.make_dir("work")
sbx.files.write("work/input.txt", "hello")
sbx.files.rename("work/input.txt", "work/result.txt")
print(sbx.files.read("work/result.txt"))
sbx.files.remove("work/result.txt")`, false, 'sbx'), null],
  code: [example(String.raw`context = sbx.create_code_context(language="javascript")
first = sbx.run_code("const total = 120 + 80 + 60", context=context)
if first.error:
    raise RuntimeError(first.error)
second = sbx.run_code("total", context=context)
if second.error:
    raise RuntimeError(second.error)
print(second.text)
sbx.remove_code_context(context)`, true, 'sbx')],
}
