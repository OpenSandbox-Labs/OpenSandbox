import fs from 'node:fs'
import os from 'node:os'

const { RUNNER_TEMP, GITHUB_SHA, TAG, GITHUB_STEP_SUMMARY } = process.env
const raw = JSON.parse(fs.readFileSync(0, 'utf8'))
const { startedUTC, template, count, concurrency, completed, elapsedMs, cyclesPerSecond, latencyMs, clientHost } = raw
const profile = { runner: 'ubuntu-24.04', cpu: os.cpus()[0].model, arch: clientHost.arch,
  cores: clientHost.logicalCPUs, template, count, concurrency, cache: 'after compose smoke, no reset', runtime: 'gVisor' }
// 公开样本只保留阶段与计时，过滤 SDK 异常详情及清理失败的实例标识。
const rows = raw.rows.map(({ index, ms, failure, cleanupErrors }) =>
  ({ index, ms, failedStage: failure?.stage, cleanupFailures: cleanupErrors.length }))
const report = { schema: 1, tag: TAG || null, sha: GITHUB_SHA, profile, startedUTC, completed,
  elapsedMs, cyclesPerSecond, latencyMs, clientHost, rows }
fs.writeFileSync(`${RUNNER_TEMP}/startup.json`, JSON.stringify(report, null, 2) + '\n')

let previous
try {
  const prior = JSON.parse(fs.readFileSync(`${RUNNER_TEMP}/previous/startup.json`, 'utf8'))
  if (prior.schema === 1 && prior.completed === count && JSON.stringify(prior.profile) === JSON.stringify(profile))
    previous = prior
} catch { /* 首次发布或旧版本没有可用报告 */ }
const summary = [
  '## Startup benchmark',
  `${completed}/${count} complete · base · serial · after Compose smoke · first cycle included`,
  'Successful calls per stage, nearest rank in ms. At this sample size p99 is the maximum.',
  'createToResult includes the verified first command. Hosted runner variation applies.',
  previous ? `Baseline: ${previous.sha.slice(0, 12)}. Positive changes mean slower calls.` : 'No matching previous release baseline.',
  '', '| Stage | n | p50 | p95 | p99 | Δ p50 |', '|---|---:|---:|---:|---:|---:|'
]
for (const [stage, { n, p50, p95, p99 }] of Object.entries(latencyMs)) {
  const ref = previous?.latencyMs?.[stage]?.p50
  const delta = ref > 0 ? ((p50 / ref - 1) * 100).toFixed(1) + '%' : '—'
  summary.push(`| ${stage} | ${n} | ${p50.toFixed(2)} | ${p95.toFixed(2)} | ${p99.toFixed(2)} | ${delta} |`)
}
fs.appendFileSync(GITHUB_STEP_SUMMARY, summary.join('\n') + '\n')
if (completed !== count) process.exitCode = 1
