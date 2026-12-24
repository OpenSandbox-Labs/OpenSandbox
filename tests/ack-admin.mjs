// 使用当前隔离验收空间里的真实会话校验 Pod、控制面与运维台的关联。
import { execFileSync } from 'node:child_process'
import { assert, client } from './runtime.mjs'

assert.equal(process.env.RELAY_EXECUTOR, 'kubernetes')
assert.match(process.env.RELAY_NAMESPACE || '', /^relay_test_[a-f0-9]{12}$/)
const user = await client()
let sid
try {
  sid = (await user.api('/sandboxes', { timeout: 900, idleSeconds: 300 })).sandboxID
  assert.match(sid, /^rl-[a-f0-9]{20}$/)
  for (const args of [['tests/ack-ops.mjs'], ['tests/browser.mjs', 'pools']]) {
    execFileSync(process.execPath, args, {
      env: { ...process.env, RELAY_ACK_EXPECT_SESSION: sid }, stdio: 'inherit', timeout: 120000,
    })
  }
} finally {
  if (sid) await user.remove(sid)
  await user.logout()
}
