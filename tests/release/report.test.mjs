// 验证汇总门禁。所有输入都来自临时目录，不复用产品验收日志。
import { strict as assert } from 'node:assert'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
const dir = mkdtempSync(join(tmpdir(), 'opensandbox-report-'))
const run = fileURLToPath(new URL('report.mjs', import.meta.url))
function check(status) {
  const result = spawnSync(process.execPath, [run, dir, join(dir, 'report')], {encoding:'utf8'})
  assert.equal(result.status, 1)
  assert.equal(result.stderr, '')
  const rows = readFileSync(join(dir, 'report.csv'), 'utf8').split('\r\n')
  const row = rows.find(r => r.includes('短暂挂载占用'))
  assert.ok(row.includes('"'+status+'"'), row)
}
try {
  const summary = '验收 fixture · archive\nPASS release-busy · 1 s\n'
  const marker = '短暂占用的实例挂载在单次删除请求内完成回收'
  writeFileSync(join(dir, 'summary'), summary)
  check('缺证据')
  writeFileSync(join(dir, 'release-busy.log'), 'SKIP '+marker)
  check('缺证据')
  writeFileSync(join(dir, 'release-busy.log'), 'PASS '+marker)
  check('✅')
  writeFileSync(join(dir, 'summary'), summary+'FAIL release-busy\n')
  writeFileSync(join(dir, 'retry.summary'), 'PASS release-busy · 1 s\n')
  check('失败')
  console.log('PASS report rejects absent, skipped and failed evidence')
} finally {
  rmSync(dir, { recursive:true })
}
