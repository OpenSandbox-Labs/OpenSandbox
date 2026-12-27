// 本地协议替身只验证请求、会话令牌轮换和命令解帧。真实服务验收直接运行各个 native 脚本。
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { once } from "node:events";
import { promisify } from "node:util";
import { execFile, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
const root = fileURLToPath(new URL("../../", import.meta.url));
const frame = (value, type = 0) => {
  const data = Buffer.from(JSON.stringify(value)),
    header = Buffer.alloc(5);
  header[0] = type;
  header.writeUInt32BE(data.length, 1);
  return Buffer.concat([header, data]);
};
const installed = process.env.SDK_INSTALLED;
let token, file, destroyed;
let mode = "multipart";
const dir = await mkdtemp(tmpdir() + "/upload-contract-");
const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const body = Buffer.concat(chunks),
    h = req.headers;
  res.setHeader("x-request-id", "contract");
  if (req.url.startsWith("/part/")) {
    assert.equal(req.method, "PUT");
    for (const key of ["x-api-key", "x-access-token", "authorization"]) assert.equal(h[key], undefined);
    const i = ["/part/0?sig=test", "/part/1?sig=test"].indexOf(req.url);
    assert.deepEqual(body, Buffer.from(i === 0 ? [0,255] : [128]));
    assert.ok(i >= 0);
    if (mode === "redirect") {
      res.writeHead(307, { Location: "/must-not-follow" });
    } else {
      res.setHeader("ETag", '"tag-' + i + '"');
    }
    return res.end();
  }
  if (req.url.startsWith("/template-imports")) {
    assert.equal(h["x-api-key"], "test-only");
    assert.equal(h["x-access-token"], undefined);
    if (req.url === "/template-imports" && req.method === "GET")
      return res.end(JSON.stringify({ multipart: mode !== "legacy" }));
    if (req.url === "/template-imports/uploads" && req.method === "POST") {
      assert.deepEqual(JSON.parse(body), { name: "parts", size: 3, prewarm: 1 });
      const urls = [0,1].map(i => `http://127.0.0.1:${server.address().port}/part/${i}?sig=test`);
      return res.end(JSON.stringify({id: "up-one", partSize: 2, urls}));
    }
    if (req.url === "/template-imports/uploads/up-one/complete" && req.method === "POST") {
      assert.equal(mode, "multipart");
      assert.deepEqual(JSON.parse(body), { etags: ['"tag-0"', '"tag-1"'] });
      mode = "redirect";
      return res.end('{"id":"imp-three","status":"queued"}');
    }
    if (req.url === "/template-imports/uploads/up-one" && req.method === "DELETE") {
      assert.equal(mode, "redirect");
      mode = "aborted";
      return res.end("{}");
    }
    if(req.url === "/template-imports" && req.method === "POST"){
      assert.deepEqual(JSON.parse(body),{name:"py",image:"python:3.12-slim",prewarm:1});
      return res.end('{"id":"imp-one","status":"queued"}');
    }
    if(req.url === "/template-imports/imp-one" && req.method === "GET"){
      return res.end('{"id":"imp-one","status":"ready","templateID":"tpl-one"}');
    }
    if(req.url.startsWith("/template-imports/upload?")){
      assert.equal(req.method,"POST");
      assert.equal(h["content-type"],"application/octet-stream");
      assert.equal(new URL(req.url,"http://localhost").searchParams.get("name"),"local");
      assert.deepEqual(body, Buffer.from([0,255]));
      assert.equal(mode, "legacy");
      mode = "multipart";
      return res.end('{"id":"imp-two","status":"queued"}');
    }
    assert.fail("Unexpected import operation");
  }
  if (req.url.startsWith("/sandboxes")) {
    assert.equal(h["x-api-key"], "test-only");
    assert.equal(h["x-access-token"], undefined);
    if (req.method === "DELETE") {
      destroyed = true;
      return res.end();
    }
    if (req.url.endsWith("/pause")) return res.end("{}");
    token = req.url.endsWith("/connect") ? "second" : "first";
    const session = { sandboxID: "rl-contract", envdAccessToken: token };
    if (req.url === "/sandboxes" && req.method === "POST") {
      const cmd = JSON.parse(body).firstCommand;
      if (cmd) {
        assert.deepEqual(cmd, { cmd: "/bin/sh", args: ["-c", "printf ready; exit 3"], timeoutMs: 30000 });
        session.firstCommand = { pid: 42, exitCode: 3, exitCause: "exit", truncated: false,
          stdout: Buffer.from("ready").toString("base64"), stderr: "" };
      }
    }
    return res.end(JSON.stringify(session));
  }
  assert.equal(h["x-api-key"], undefined);
  assert.equal(h["x-access-token"], token);
  assert.equal(h["e2b-sandbox-id"], "rl-contract");
  if (req.url.startsWith("/files?")) {
    if (req.method === "POST") {
      file = body;
      return res.end("{}");
    }
    if (req.url.includes("does-not-exist")) {
      res.statusCode = 404;
      return res.end("{}");
    }
    assert.equal(token, "second");
    return res.end(file);
  }
  assert.equal(req.url, "/process.Process/Start");
  assert.equal(body.readUInt32BE(1), body.length - 5);
  assert.equal(JSON.parse(body.subarray(5)).process.cmd, "/bin/sh");
  res.end(
    Buffer.concat([
      frame({ event: { start: { pid: 1 } } }),
      frame({
        event: {
          data: {
            stdout: file.toString("base64"),
            stderr: Buffer.from("diagnostic").toString("base64"),
          },
        },
      }),
      frame({ event: { end: { exitCode: 7 } } }),
      frame({}, 2),
    ]),
  );
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
try {
  // 在协议替身上验证 CLI 提交、轮询和 JSON 输出，正常的原生验收不依赖导入开关。
  const cli = await promisify(execFile)("cargo",[
    "run", "--quiet", "--locked", "--manifest-path", "client/Cargo.toml",
    "--bin", "opensandboxctl", "--", "import-image", "py", "python:3.12-slim",
    "--options", '{"prewarm":1}', "--wait"
  ], {cwd:root,env:{...process.env,OPENSANDBOX_URL:"http://127.0.0.1:"+server.address().port,E2B_API_KEY:"test-only"}});
  assert.equal(JSON.parse(cli.stdout).data.templateID,"tpl-one");
  const archive = dir + "/test.tar";
  await writeFile(archive, Buffer.from([0,255,128]));
  const uploaded = await promisify(execFile)("cargo", [
    "run", "--quiet", "--locked", "--manifest-path", "client/Cargo.toml",
    "--bin", "opensandboxctl", "--", "import-image", "parts", "--archive", archive,
    "--options", '{"prewarm":1}'
  ], {cwd:root,env:{...process.env,OPENSANDBOX_URL:"http://127.0.0.1:"+server.address().port,E2B_API_KEY:"test-only"}});
  assert.equal(JSON.parse(uploaded.stdout).data.id, "imp-three");
  console.log("PASS opensandboxctl");
  for (const [cmd, args, cwd] of [
    [installed ? installed + "/venv/bin/python" : "python3", [installed ? installed + "/native.py" : "tests/sdk/native.py"], ""],
    ["node", [installed ? installed + "/native.mjs" : "tests/sdk/native.mts"], ""],
    ["go", ["run", "../../tests/sdk/native.go"], "sdk/go"],
    [
      "cargo",
      [
        "test",
        "--manifest-path",
        "sdk/rust/Cargo.toml",
        "--test",
        "live",
        "--",
        "--ignored",
        "lifecycle",
      ],
      "",
    ],
  ]) {
    mode = "legacy";
    destroyed = false;
    const child = spawn(cmd, args, {
      cwd: root + cwd,
      stdio: "inherit",
      env: {
        ...process.env,
        OPENSANDBOX_IMPORT_CONTRACT: "1",
        PYTHONPATH: installed ? "" : root + "sdk/python",
        OPENSANDBOX_URL: "http://127.0.0.1:" + server.address().port,
        E2B_API_KEY: "test-only",
      },
    });
    assert.equal((await once(child, "exit"))[0], 0);
    assert.equal(mode, "aborted");
    assert.ok(destroyed);
    console.log("PASS", cmd);
  }
} finally {
  await rm(dir, { recursive: true, force: true });
  server.close();
}
