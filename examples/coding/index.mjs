import assert from 'node:assert/strict'
import { Sandbox } from 'e2b'
import { opts } from '../options.mjs'

const box = await Sandbox.create('base', opts)
try {
  // 在沙箱内构造可复现的上游仓库，无需公网或 Git 凭据。
  await box.commands.run(`set -e
git init -q fixture
cd fixture
echo 'export const add = (a, b) => a - b' > add.mjs
echo 'import { add } from "./add.mjs"; import assert from "node:assert/strict"; assert.equal(add(2, 3), 5)' > test.mjs
git add .
git -c user.name=Example -c user.email=example@example.invalid commit -qm fixture
cd ..
git clone -q --no-hardlinks fixture work`)
  const test = () => box.commands.run('cd work && node test.mjs')
  await assert.rejects(test(), error => error.exitCode === 1 && error.stderr.includes('AssertionError'))
  await box.files.write('work/add.mjs', 'export const add = (a, b) => a + b\n')
  assert.equal((await test()).exitCode, 0)
  assert.equal((await box.commands.run('cd work && git diff --name-only')).stdout.trim(), 'add.mjs')
  console.log('add.mjs: failing test → passed')
} finally {
  await box.kill()
}
