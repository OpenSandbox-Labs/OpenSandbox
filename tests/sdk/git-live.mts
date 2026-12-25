import assert from "node:assert/strict";
import { Client } from "../../sdk/typescript/index.mts";

const url = process.env.OPENSANDBOX_GIT_CLONE_URL;
const box = await new Client().create("base", 300, url ? {network:{allowOut:[new URL(url).hostname + ":443"]}} : {});
try {
  const git = box.git;
  const init = await box.run(["git", "init", "-b", "main", "repo"]);
  assert.equal(init.exitCode, 0, init.stderr.toString());
  const path = "repo/data.bin";
  const base = Buffer.from("base");
  await box.write(path, base);
  await git.commit("initial");
  await git.branch("feature");
  assert.deepEqual((await git.branches()).sort(), ["feature", "main"]);
  const data = Buffer.from([0, 255]);
  await box.write(path, data);
  const patch = await git.diff();
  await box.write(path, base);
  await git.apply(patch);
  assert.deepEqual(await box.read(path), data);
  await git.commit("binary change");
  assert.equal((await git.diff()).length, 0);
  assert.deepEqual((await git.log()).map(line => line.slice(line.indexOf(" ") + 1)), ["binary change", "initial"]);
  await git.checkout("main");
  assert.deepEqual(await box.read(path), base);
  await assert.rejects(git.checkout("missing"));
  await assert.rejects(git.apply(Buffer.from("invalid patch")));

  if (url) {
    await git.clone(url, "remote");
    assert.equal((await git.log("remote", 1)).length, 1);
  }
} finally {
  await box.destroy();
}
