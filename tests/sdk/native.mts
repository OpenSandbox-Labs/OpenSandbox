import assert from "node:assert/strict";
import { Client } from "../../sdk/typescript/index.mts";
const client = new Client();
const box = await client.create();
try {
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
