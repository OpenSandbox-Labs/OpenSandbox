// 以同一份已脱敏的多机样本生成 README、官网和发版说明，旧版本热启动基准继续独立生成。
import {readFileSync,writeFileSync} from 'node:fs'
import {fileURLToPath} from 'node:url'
import assert from 'node:assert/strict'

process.chdir(fileURLToPath(new URL('../../',import.meta.url)))
const [action,language]=process.argv.slice(2)
assert.ok(['--check','--render','--release'].includes(action))
const read=path=>readFileSync(path,'utf8')
const raw='docs/benchmarks/distribution-v2.0.0.json'
const url='https://github.com/OpenSandbox-Labs/OpenSandbox/blob/v2.0.0/'+raw
const data=JSON.parse(read(raw))
const {origin,workerGcRetest}=data
assert.equal(data.version,'v2.0.0')
assert.match(data.workerSha256,/^[0-9a-f]{64}$/)
function percentile(samples,q){
  assert.ok(samples.length&&samples.every(n=>Number.isFinite(n)&&n>0))
  return samples.toSorted((a,b)=>a-b)[Math.ceil(samples.length*q/100)-1]
}
// 两轮分别保留，不能只挑更快的一轮。对外基准沿用第一轮，复测覆盖缩短代理缓存时长后的行为。
function validate({empty,concurrent,concurrentEmpty,latency,sharing,proxy}){
  assert.equal(empty.mode,'empty')
  const n=empty.results.length,ms=empty.results.map(r=>r.ms)
  assert.ok(n>=10&&empty.results.every(r=>r.successful===1&&r.received>0))
  const cold=percentile(ms,50),p95=percentile(ms,95)
  assert.equal(cold,empty.p50)
  assert.equal(p95,empty.p95)
  const rxPct=Math.max(...empty.results.map(r=>r.received))*100/(10*2**30)
  assert.ok(cold<1000&&rxPct<5)
  // 冷节点缺两个包，基础包已驻留时只缺增量包，每个缺失包都只应有一份任务。
  for(const [report,mode,jobs] of [[concurrentEmpty,'concurrent-empty',2],[concurrent,'concurrent',1]]) {
    assert.equal(report.mode,mode)
    assert.equal(report.results.length,1)
    const batch=report.results[0]
    assert.equal(batch.successful,100)
    assert.equal(batch.perRequestMs.length,100)
    assert.equal(batch.uniquePacks,2)
    assert.equal(batch.jobs,jobs)
  }
  assert.equal(sharing.sharedPages,4096)
  assert.equal(latency.idle.length,400)
  assert.equal(latency.active.length,400)
  const idle=percentile(latency.idle,99),active=percentile(latency.active,99)
  assert.equal(idle,latency.baseline.p99)
  assert.equal(active,latency.loaded.p99)
  const delta=(active/idle-1)*100
  assert.ok(delta<5)
  assert.ok(proxy.cold.dragonflyBytes>0 && proxy.warm.dragonflyBytes>0 && proxy.warm.originBytes<proxy.cold.originBytes)
  assert.ok(proxy.seed.dragonflyBytes>0 && proxy.fallback.originBytes>0)
  return {n,cold,p95,rxPct,idle,active}
}
const {n,cold,p95,rxPct,idle,active}=validate(data)
validate(workerGcRetest)
const {temporaryCopySeconds,background}=workerGcRetest
assert.ok(temporaryCopySeconds>0&&temporaryCopySeconds<=160)
assert.deepEqual(background.map(x=>x.percent),[30,1])
for(const {mbps,bytes,seconds} of background){
  assert.ok(mbps>0&&mbps===Math.round(8*bytes/seconds/1e6))
}
assert.ok(background[1].mbps<background[0].mbps/2)
const traffic=s=>s.originBytes+s.verityBytes
const saving=100*(1-traffic(origin.linked)/traffic(origin.baseline))
assert.ok(origin.linked.sources.length>=2 && origin.linked.dragonflyBytes===0 && saving>90)
const summary=zh=>zh
  ? `**v2.0.0 按需启动**。同可用区的两台 Worker 已缓存镜像，每轮清空第三台的分发缓存。含 10 GiB 文件的模板，原生首命令验证文件大小并返回结果，${n} 次串行 P50 为 **${cold} ms**，P95 为 ${p95} ms。返回前网卡接收量最高为 10 GiB 的 ${rxPct.toFixed(2)}%。另测完整补齐增量包，双节点直连使内容包与大校验树回源量减少 ${saving.toFixed(2)}%。`
  : `**v2.0.0 on-demand startup**. Two workers had a full copy in the same zone. We cleared the third worker’s distribution cache before each of ${n} serial trials. A native command checked a 10 GiB file’s size and returned verified output in **${cold} ms** at P50 and ${p95} ms at P95. Network receive traffic up to that point peaked at ${rxPct.toFixed(2)}% of 10 GiB. In a separate full download of the added pack, two direct peers reduced pack and large verity-tree bytes from origin by ${saving.toFixed(2)}%.`
if(action==='--release'){
  const zh=language==='zh'
  console.log(summary(zh)+'\n\n'+(zh
    ? `后台补齐期间前台命令 P99 从 ${idle} ms 变为 ${active} ms（各 400 次）。[原始样本](${url})`
    : `Foreground P99 changed from ${idle} ms to ${active} ms during background copying (400 commands per condition). [Raw samples](${url})`))
  process.exit()
}
function update(path,body){
  const src=read(path)
  const marker=/<!-- distribution -->[\s\S]*?<!-- \/distribution -->/
  assert.ok(marker.test(src),path)
  const next=src.replace(marker,'<!-- distribution -->\n'+body+'\n<!-- /distribution -->')
  if(action==='--render')writeFileSync(path,next)
  else assert.ok(next===src,path+' differs. Run node tests/distribution/report.mjs --render')
}
for(const zh of [false,true]){
  const suffix=zh?'.zh-CN':''
  const links=zh?'[测试方法与限制](tests/distribution/README.zh-CN.md) · [原始样本]('+raw+')':'[Method and limitations](tests/distribution/README.md) · [Raw samples]('+raw+')'
  update('README'+suffix+'.md',summary(zh)+' '+links)
}
update('site/index.html',`<div class="measure"><strong>${cold} ms</strong><div><b>On-demand first command · v2.0.0</b><p>Native P50 over ${n} serial trials. The test worker started with an empty distribution cache. Two other workers had a full copy. The first command checked the size of a 10 GiB file. P95 was ${p95} ms. <a href="./docs/distribution.html">How it works ↗</a> · <a href="${url}">Raw samples ↗</a></p></div></div>`)
console.log('PASS v2.0.0 distribution benchmarks')
