// 独立验证两份完整持续负载证据。拒绝仅启动成功、未覆盖整小时或清理失败的样本。
import assert from 'node:assert/strict'
import {readFileSync} from 'node:fs'

import {pathToFileURL} from 'node:url'

export function verifyHour(d,target){
  assert(['idle','light'].includes(target))
  const [count,period]=target==='idle'?[200,10]:[100,1]
  assert.equal(d.target,target)
  assert.equal(d.levels.length,1)
  assert(d.fullHour&&d.cleaned&&d.seconds===3600)
  assert(d.host.parallelism===8&&Math.round(d.host.memoryBytes/2**30)>=30&&d.host.memoryBytes<=32*2**30)
  const l=d.levels[0]
  assert(l.passed&&l.cleaned&&l.holdMs>=3600000&&!l.boundary.length)
  assert.equal(l.hostOomKills,0)
  assert.equal(l.verified,count)
  assert.equal(l.count,count)
  assert.equal(l.attempts.length,count)
  assert.deepEqual(l.quotaBefore,l.quotaAfter)
  for(const a of l.attempts){
    assert(a.kind===target&&a.stage==='ready'&&a.survived&&a.ticks>=.8*d.seconds/period)
    assert(a.firstOutputMs>0&&!a.failure&&!a.killFailure)
  }
  let prior=0
  for(const s of l.samples){
    assert(s.atMs>prior&&s.atMs-prior<=15000)
    prior=s.atMs
    assert(s.heartbeat>0&&s.active===count)
    assert.equal(s.missed+s.oom+s.oomKills+s.hostOomKills,0)
  }
  assert(prior>=3600000)
  const bytes=l.samples.map(s=>Math.round((l.before.availableMB-s.availableMB)*2**20)).sort((a,b)=>a-b)
  const per=Math.round(bytes[Math.ceil(bytes.length/2)-1]/count)
  assert.equal(per,l.meanPhysicalBytesPerInstance)
  if(target==='idle')assert(per>0&&per<30*2**20)
  const times=l.attempts.map(a=>a.firstOutputMs).sort((a,b)=>a-b)
  assert.equal(l.firstOutputMs.p95,times[Math.ceil(count*.95)-1])
  return {samples:bytes.length,bytesPerInstance:per,firstOutputP95:l.firstOutputMs.p95}
}

// 同时核对原始时间线，避免只凭汇总行遗漏某个长连接中断、重启或 OOM。
export function readHour(file,target){
  const d=JSON.parse(readFileSync(file,'utf8'))
  const verified=verifyHour(d,target)
  const [level]=d.levels
  const raw=readFileSync(file+'l','utf8').trim().split('\n').map(JSON.parse)
  const points=raw.filter(s=>s.phase==='hold')
  assert.equal(points.length,level.samples.length)
  const cpu=[]
  let maxGap=0
  for(const [i,row] of points.entries()){
    assert.equal(row.atMs,level.samples[i].atMs)
    assert.equal(row.h.availableMB,level.samples[i].availableMB)
    assert.equal(row.h.oomKills,level.before.oomKills)
    assert.equal(row.instances.length,level.count)
    assert.equal(row.workload,target)
    assert(row.h.cpuPsi>=0&&row.h.cpuPsi<=100)
    cpu.push(row.h.cpuPsi)
    for(const [j,s] of row.instances.entries()){
      assert(!s.exited&&s.oom===0&&s.oomKill===0&&s.gapMs>=0)
      assert(s.ticks>0&&(!i||s.ticks>=points[i-1].instances[j].ticks))
      maxGap=Math.max(maxGap,s.gapMs)
    }
  }
  assert(maxGap<=(target==='idle'?25000:6000))
  cpu.sort((a,b)=>a-b)
  const launches=raw.filter(s=>s.phase==='launch').map(s=>s.launched)
  launches.push(level.count)
  assert.equal(launches[0],0)
  const batchSize=Math.max(...launches.slice(1).map((n,i)=>n-launches[i]))
  assert(batchSize>=1&&batchSize<=4)
  if(d.batchSize)assert.equal(d.batchSize,batchSize)
  return {...verified,batchSize,maxGapMs:maxGap,medianCpuPsi:cpu[Math.ceil(cpu.length/2)-1]}
}

if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
  const args=process.argv.slice(2)
  assert.equal(args.length,2,'node tests/release/density.mjs <idle.json> <light.json>')
  for(const [target,count,file] of [['idle',200,args[0]],['light',100,args[1]]]){
    const result=readHour(file,target)
    console.log('PASS density',target,count,'60 min',JSON.stringify(result))
  }
}
