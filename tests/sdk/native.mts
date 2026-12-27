import assert from "node:assert/strict";
import { Client } from "../../sdk/typescript/index.mts";
const client = new Client();
if (process.env.OPENSANDBOX_IMPORT_CONTRACT === "1") {
  const job = await client.importImage("py", "python:3.12-slim", { prewarm: 1 });
  assert.equal((await client.waitImport(job.id)).templateID, "tpl-one");
  assert.equal((await client.uploadImage("local", Buffer.from([0,255]))).id, "imp-two");
  const upload = () => client.uploadImage("parts", Buffer.from([0,255,128]), {prewarm: 1});
  assert.equal((await upload()).id, "imp-three");
  await assert.rejects(upload());
}
if (process.env.OPENSANDBOX_TEST_ARCHIVE) {
  const { readFileSync } = await import("node:fs");
  const job = await client.uploadImage("ts-import", readFileSync(process.env.OPENSANDBOX_TEST_ARCHIVE));
  assert.ok((await client.waitImport(job.id)).templateID);
}
const { sandbox: box, result } = await client.createAndRun(["/bin/sh", "-c", "printf ready; exit 3"]);
try {
  assert.ok(!("error" in result));
  assert.equal(result.exitCode, 3);
  assert.equal(result.stdout.toString(), "ready");
  const data = Buffer.from([0, 255, 1, 128]);
  await box.write("sdk.bin", data);
  const out = await box.run([
    "/bin/sh",
    "-c",
    "cat sdk.bin; printf diagnostic >&2; exit 7",
  ]);
  assert.equal(out.exitCode, 7);
  assert.deepEqual(out.stdout, data);
  assert.equal(out.stderr.toString(), "diagnostic");
  await box.pause();
  assert.deepEqual(await (await client.resume(box.id)).read("sdk.bin"), data);
} finally {
  await box.destroy();
}
