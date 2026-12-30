import assert from "node:assert/strict";
import test from "node:test";
import { Client, type VolumeMount } from "./index.mts";

test("create forwards mounts and preserves omitted and empty options", async (t) => {
  const bodies: object[] = [];
  t.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    assert.equal(url, "http://127.0.0.1/sandboxes");
    assert.equal(init.method, "POST");
    bodies.push(JSON.parse(String(init.body)));
    return Response.json({ sandboxID: "rl-test", envdAccessToken: "token" });
  });
  const client = new Client("http://127.0.0.1", "test");
  const volumeMounts: VolumeMount[] = [
    { name: "proj", path: "/home/user" },
    { name: "data", path: "/mnt/docs", subPath: "docs", readOnly: true },
  ];
  await client.create();
  await client.create("base", 300, { volumeMounts });
  await client.create("base", 300, { keepWorkspace: true, network: {} });
  await client.create("base", 300, { volumeMounts: [], keepWorkspace: false });
  const base = { templateID: "base", timeout: 300 };
  assert.deepEqual(bodies, [base, { ...base, volumeMounts }, { ...base, keepWorkspace: true, network: {} },
    { ...base, volumeMounts: [], keepWorkspace: false }]);
});
