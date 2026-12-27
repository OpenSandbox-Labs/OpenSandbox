import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import { fileURLToPath } from 'node:url'

const dir = fs.mkdtempSync(os.tmpdir() + '/startup-')
const summary = dir + '/summary'
function run(p50, failed = false, blocked = false, arch = "x64") {
  fs.writeFileSync(summary, '')
  const input = JSON.stringify({ count: 1, completed: failed ? 0 : 1, clientHost: {arch},
    latencyMs: { create: { n: 1, p50, p95: p50, p99: p50 } },
    rows: [{ index: 0, ms: { create: p50 }, cleanupErrors: failed ? ['private-id'] : [],
      failure: failed ? { stage: 'pause', type: 'private-message' } : undefined }] })
  const result = spawnSync(process.execPath, [fileURLToPath(new URL('./startup.mjs', import.meta.url))],
    { input, env: { RUNNER_TEMP: dir, GITHUB_STEP_SUMMARY: summary, GITHUB_SHA: '123456789abc' } })
  assert.equal(result.status, failed || blocked ? 1 : 0, result.stderr.toString())
  return fs.readFileSync(summary, 'utf8')
}
try {
  assert.match(run(10), /No matching/)
  fs.mkdirSync(dir + '/previous')
  fs.renameSync(dir + '/startup.json', dir + '/previous/startup.json')
  assert.match(run(12), /20\.0%/)
  assert.doesNotMatch(run(60), /Blocked/)
  assert.match(run(61, false, true), /Blocked.*create/)
  assert.match(run(61, false, false, 'arm64'), /No matching/)
  run(200, false, true)
  fs.renameSync(dir + '/startup.json', dir + '/previous/startup.json')
  assert.doesNotMatch(run(269), /Blocked/)
  assert.match(run(271, false, true), /Blocked/)
  run(12, true)
  const report = fs.readFileSync(dir + '/startup.json', 'utf8')
  assert.doesNotMatch(report, /private/)
  assert.equal(JSON.parse(report).rows[0].cleanupFailures, 1)
} finally {
  fs.rmSync(dir, { recursive: true })
}
