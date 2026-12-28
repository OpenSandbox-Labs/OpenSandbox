// 从原始计时生成发布材料。索引仅保留可公开数据，远程查询不参与 CI。
import assert from 'node:assert/strict'
import {readHour} from './release/density.mjs'
import {readFileSync,writeFileSync} from 'node:fs'
import {join} from 'node:path'
import {fileURLToPath} from 'node:url'
process.chdir(fileURLToPath(new URL('../', import.meta.url)))
const [cmd,version,kind,...dirs]=process.argv.slice(2)
const path='docs/benchmarks/measurements.json'
const read=file=>readFileSync(file,'utf8')
const json=file=>JSON.parse(read(file))
const data=json(path)
const repo='https://github.com/OpenSandbox-Labs/OpenSandbox'
const groups=['warmAPI','native','warm','image','fork','pause','resume','lightPause','lightResume']
const checkVersion=v=>assert.match(v,/^v\d+\.\d+\.\d+$/)
function extract(lifecycle,inline) {
  const {startedUTC,host,rounds,concurrency,samples,cleanupErrors}=lifecycle
  assert.equal(concurrency,1)
  assert.deepEqual(cleanupErrors,[])
  // 不混入失败或残缺轮次，失败报告由验收流程另行归档。
  assert.equal(samples.length,rounds*7)
  assert(samples.every(s=>!s.failure&&!s.skipped&&Number.isInteger(s.round)&&s.round>=1&&s.round<=rounds))
  assert.equal(inline.n,rounds)
  const values={native:inline.samples}
  for(const g of groups.slice(2)) {
    const rows=samples.filter(s=>s.group===g)
    assert.equal(new Set(rows.map(s=>s.round)).size,rounds)
    values[g]=rows.map(s=>s.resultMs)
    if(g==='warm')values.warmAPI=rows.map(s=>s.apiMs)
  }
  const {cpu,logicalCPUs,memoryBytes,kernel}=host
  return {startedUTC,host:{cpu,logicalCPUs,memoryBytes,kernel},rounds,values}
}
function stats({rounds,values}){
  assert(Number.isSafeInteger(rounds)&&rounds>0)
  return Object.fromEntries(groups.map(g=>{
    const xs=values[g].slice().sort((a,b)=>a-b)
    assert.equal(xs.length,rounds,g)
    assert(xs.every(x=>Number.isFinite(x)&&x>=0))
    return [g,[50,95,99].map(q=>xs[Math.ceil(rounds*q/100)-1].toFixed(2))]
  }))
}
if(cmd==='--import'){
  checkVersion(version)
  assert(['source','package'].includes(kind)&&dirs.length)
  const [first,...repeat]=dirs.map(dir=>extract(json(join(dir,'startup-v16.json')),json(join(dir,'inline-startup.json'))))
  const {baseline,current}=data
  let last=-Infinity
  for(const run of [first,...repeat]){
    const time=Date.parse(run.startedUTC)
    assert(time>last,'请按实测时间从早到晚提供各轮目录')
    last=time
  }
  if(current.version===version) {
    // 同一版本只能追加或重放复测，禁止把最快一次覆盖首轮。
    assert.equal(current.kind,kind)
    assert.deepEqual(current.first,first)
    assert.deepEqual(repeat.slice(0,current.repeat.length),current.repeat)
  }
  data.baseline=current.version===version?baseline:{version:current.version,kind:current.kind,first:current.first}
  data.current={version,kind,first,repeat}
  if(current.version!==version) {
    delete data.density
    delete data.migration
    delete data.memory
  }
} else if(cmd==='--baseline'){
  // 在同一机器重新测量旧版源码，避免用另一种构建方式的安装包成绩计算退化率。
  const {current,baseline}=data
  assert.equal(version,baseline.version)
  assert.notEqual(version,current.version)
  assert.equal(kind,current.kind)
  assert.equal(dirs.length,1)
  const first=extract(json(join(dirs[0],'startup-v16.json')),json(join(dirs[0],'inline-startup.json')))
  assert.deepEqual(first.host,current.first.host)
  assert.equal(first.rounds,current.first.rounds)
  assert.ok(Date.parse(first.startedUTC)<Date.parse(current.first.startedUTC))
  if(baseline.kind===kind)assert.deepEqual(first,baseline.first)
  data.baseline={version,kind,first}
} else if(cmd==='--memory'){
  assert.equal(version,data.current.version)
  assert(kind&&!dirs.length)
  const share=json(join(kind,'share-v19.json'))
  const {injectedPercent,cacheBytes,before,after,reported}=json(join(kind,'pressure-reclaim.json'))
  const {assetBytes,forks,kernel,runsc}=share
  const assets=['app/model-v19.bin','deps/lib-v19.bin'].map(path=>{
    const {pssKiB,rssKiB}=share[path]
    return {path,pssKiB,rssKiB}
  })
  const {light,deep,passed,cleaned,shape}=json(join(kind,'state-cost.json'))
  assert(passed&&cleaned)
  // 分开记录实例 cgroup 和检查点大小，不能把冻结时间折算成物理内存节约。
  const cycles=[light,...deep].map(({payloadMiB,runningBytes,pausedBytes,snapshotBytes,pauseMs,firstResultMs})=>
    ({payloadMiB,runningBytes,pausedBytes,snapshotBytes,pauseMs,firstResultMs}))
  data.memory={version,assetBytes,forks,kernel,runsc,assets,injectedPercent,cacheBytes,before,after,reported,shape,cycles}
} else if(cmd==='--migration'){
  assert.equal(version,data.current.version)
  assert(kind&&!dirs.length)
  const d=json(kind)
  assert(d.passed&&d.simulatedHostId===false&&d.samples.length===d.rounds&&d.rounds>=1)
  assert.equal(d.control.mode,'observe')
  assert.deepEqual(d.control.stages.map(s=>s.stage),['reclaim','stop','migrate'])
  assert(d.emergency?.usedPercent>=95&&d.pause?.usedPercent>=90)
  const samples=d.samples.map((s,i)=>{
    assert.equal(s.sequence,i+1)
    assert(s.source!==s.target&&s.samples>2&&s.sourceNetBytes>0&&s.peakTargetBytes>0)
    for(const events of [s.sourceEvents,s.targetEvents])assert(events.oom===0&&events.oom_kill===0)
    const {totalMs,gapMs,sourceNetBytes,peakTargetBytes,probeErrors,notRunning,sequence,samples:running}=s
    assert(Number.isSafeInteger(probeErrors)&&Number.isSafeInteger(notRunning)&&notRunning>=probeErrors&&probeErrors>=0)
    assert(Number.isFinite(totalMs)&&totalMs>0&&Number.isFinite(gapMs)&&gapMs>0)
    return {totalMs,gapMs,sourceNetBytes,peakTargetBytes,probeErrors,notRunning,sequence,running}
  })
  data.migration={version,startedUTC:d.startedUTC,control:d.control,emergency:d.emergency,pause:d.pause,
    explicitSdkReconnects:d.explicitSdkReconnects,samples}
} else if(cmd==='--density'){
  checkVersion(version)
  assert(kind)
  assert.equal(version,data.current.version)
  data.density={version,levels:[kind,...dirs].flatMap(file=>{
    const d=json(file)
    assert(d.cleaned&&d.levels.length&&Number.isSafeInteger(d.seconds))
    // 官网的一小时密度结果和专项验收共用逐实例断言。
    const hour=d.levels.some(l=>l.passed&&l.holdMs>=3600000)?readHour(file,d.target):undefined
    return d.levels.map(l=>{
      const {workload,count,holdMs,passed,verified,meanPhysicalBytesPerInstance,firstOutputMs,hostOomKills,boundary}=l
      assert.match(workload,/^[a-z]+$/)
      assert(Number.isSafeInteger(count)&&count>0)
      assert(l.cleaned&&typeof passed==='boolean')
      if(passed)assert(verified===count&&holdMs>=d.seconds*1000&&!hostOomKills)
      const shape=workload==='browser'?d.browserShape:d.shape
      const error=l.attempts.find(a=>a.failure)?.failure
      const {cpu,memory}=d.requestedOvercommit
      assert(cpu>=1&&cpu<=16&&memory>=1&&memory<=4)
      return {timeUTC:d.timeUTC,host:d.host,batchSize:d.batchSize??hour?.batchSize,cpu,memory,hour,
        workload,count,holdMs,passed,ready:l.ready,verified,meanPhysicalBytesPerInstance,
        maxMissed:l.samples.length?Math.max(...l.samples.map(s=>s.missed)):null,
        p95:firstOutputMs?.p95,hostOomKills,boundary,stage:error?.stage||l.failure?.stage,status:error?.status,
        shape,browserShape:workload==='mixed'?d.browserShape:undefined}
    })
  })}
} else assert([undefined,'--check','--release','--verify-v19'].includes(cmd))
const {baseline,current,density,migration,memory}=data
for(const run of [baseline,current])checkVersion(run.version)
const now=stats(current.first),prev=stats(baseline.first),repeats=current.repeat.map(stats)
const n=current.first.rounds,v=current.version,old=baseline.version
const names=[
  ['Warm create, API return','预热创建，API 返回'],
  ['Warm + native first command','预热 + 原生首命令'],
  ['Warm + E2B first command','预热 + E2B 首命令'],
  ['Cold start, cached image','缓存镜像冷启'],
  ['Live Fork, one child','在线分叉，单个子实例'],
  ['Full pause','完整暂停'],['Full restore','完整恢复'],
  ['Light sleep','浅休眠'],['Wake from light sleep','浅唤醒']
]
function build(run,zh){return run.kind==='package'?(zh?'安装包':'package'):(zh?'源码构建':'source build')}
// 同负载的首轮和复测都保留时间，便于从表格反查对应的原始样本。
function densityLabel(l,zh){
  const names={base:'Shell',python:'Python',node:'Node.js',browser:'Chromium',
    mixed:zh?'混合':'Mixed',idle:zh?'空闲 Python':'Idle Python',light:zh?'轻载 Python':'Light Python'}
  const time=new Date(l.timeUTC).toISOString()
  return `${names[l.workload]} · ${time.slice(5,10)} ${time.slice(11,16)}`
}
function densityLines(zh,detail){
  if(!density)return []
  checkVersion(density.version)
  assert.equal(density.version,v)
  return density.levels.filter(l=>detail||l.passed&&l.holdMs>=3600000).map(l=>{
    const seconds=Math.floor((l.holdMs||0)/1000)
    const avg=l.passed&&Number.isFinite(l.meanPhysicalBytesPerInstance)?(l.meanPhysicalBytesPerInstance/1048576).toFixed(2):'—'
    const reason=l.boundary?.join(', ')||[l.stage,l.status].filter(Boolean).join(' ')
    assert.match(reason,/^[a-zA-Z0-9._:, -]*$/)
    const shape=l.shape.cpuCount+'/'+l.shape.memoryMB+(l.workload==='mixed'?'*':'')
    return `| ${densityLabel(l,zh)} | ${shape} | ${l.cpu}× / ${l.memory}× | ${l.batchSize??"—"} | ${l.ready}/${l.verified}/${l.count} | ${seconds} | ${avg} | ${l.p95??'—'} | ${l.hostOomKills} | ${l.passed?(zh?'通过':'pass'):(zh?'未通过':'fail')+(reason?' · '+reason:'')} |`
  })
}
// 方法页与 README、Release 展示同一批次的分位数，只有方法页追加 P95 变化。
function timingTable(zh,delta=false){
  const lines=[`| ${zh?'操作':'Operation'} | ${old} P50 | ${old} P95 | ${v} P50 | ${v} P95 |${delta?' Δ P95 |':''}`,
    '| --- | ---: | ---: | ---: | ---: |'+(delta?' ---: |':'')]
  for(const [i,key] of groups.entries()){
    const row=`| ${names[i][zh?1:0]} | ${prev[key][0]} | ${prev[key][1]} | ${now[key][0]} | ${now[key][1]} |`
    const change=Number(prev[key][1])?((now[key][1]/prev[key][1]-1)*100).toFixed(1)+'%':'—'
    lines.push(delta?`${row} ${change} |`:row)
  }
  return lines
}
function observations(zh,detail=false){
  const lines=[]
  if(detail&&baseline.kind===current.kind&&current.first.rounds===baseline.first.rounds){
    lines.push(zh?`两版均为${build(current,zh)}，各路径串行 ${n} 轮。单位为毫秒。官网首页展示预热后 E2B 首命令输出校验通过的 P50。Δ P95 表示 P95 相对旧版的变化。`:
      `Both versions used the ${build(current,zh)}, with ${n} serial trials per path. Times are in milliseconds. The homepage shows the warm E2B P50 to verified output. Δ P95 is the change relative to the earlier version.`,
      '',...timingTable(zh,true),'')
  }
  if(memory){
    // 只计算被所有实例实际访问的同一文件映射，不能把只读页收益推广到堆或整机。
    const {version,assetBytes,forks,assets,injectedPercent,cacheBytes,before,after,reported}=memory
    assert.equal(version,v)
    assert.equal(forks,10)
    assert.equal(assetBytes,8*2**20)
    assert.equal(assets.length,2)
    const sum=xs=>xs.reduce((a,b)=>a+b,0)
    const saving=Math.min(...assets.map(({pssKiB,rssKiB})=>{
      assert.equal(pssKiB.length,forks+2)
      assert.equal(rssKiB.length,forks+2)
      assert(rssKiB.every(x=>x===assetBytes/1024)&&pssKiB.every(x=>Number.isInteger(x)&&x>0))
      return 1-sum(pssKiB)/sum(rssKiB)
    }))
    assert(saving>=.90)
    assert.equal(injectedPercent,73)
    assert.equal(cacheBytes,64*2**20)
    assert(after>0 && reported>=cacheBytes/2 && before-after>=cacheBytes/2)
    const percent=(100*saving).toFixed(2),released=((before-after)/2**20).toFixed(1)
    lines.push(zh?`**只读共享与回收**。同模板的两个实例和 ${forks} 个 Fork 逐页读取两个 8 MiB 文件。按 1 − ΣPSS / ΣRSS 计算，两份映射各节约约 ${percent}% 物理内存。另向固定规格实例加载 64 MiB 干净文件缓存，注入 ${injectedPercent}% 水位后，实测该实例 cgroup 内存净下降 ${released} MiB。`:
      `**Read-only sharing and reclamation.** Two instances and ${forks} forks read every page of two 8 MiB files. Each mapping saved about ${percent}% of its physical footprint (1 − ΣPSS / ΣRSS). A separate fixed-size sandbox loaded 64 MiB of clean file cache. Its measured cgroup usage fell by ${released} MiB after injecting a ${injectedPercent}% pressure reading.`,'')
  }
  if(detail&&memory?.cycles){
    const {shape,cycles}=memory
    assert.deepEqual(cycles.map(x=>x.payloadMiB),[1,1,16,64])
    const mib=n=>(n/2**20).toFixed(2)
    lines.push(zh?`**暂停与唤醒**。${shape.cpuCount} 核、${shape.memoryMB} MiB，按 Python 写入量各测一次。内存取沙箱 cgroup 的 memory.current（含缓存），组已销毁时记 0。首结果计时从发起连接到校验变量。浅休眠保留工作集。`:
      `**Pause and wake.** One trial per payload at ${shape.cpuCount} vCPU and ${shape.memoryMB} MiB. The sandbox cgroup's memory.current includes cache and is counted as zero after group removal. The first result includes reconnect and Python state verification. Light sleep retains the working set.`,'',
      zh?'| 模式 | Python 写入 MiB | 运行 MiB | 暂停后 MiB | 快照 MiB | 暂停 ms | 唤醒至首结果 ms |':'| Mode | Python payload MiB | Running MiB | Paused MiB | Snapshot MiB | Pause ms | Wake to result ms |',
      '|---|---:|---:|---:|---:|---:|---:|')
    for(const [i,c] of cycles.entries()){
      assert(Object.values(c).every(x=>Number.isSafeInteger(x)&&x>=0))
      assert(c.runningBytes>0&&(i?c.snapshotBytes>0:c.snapshotBytes===0&&c.pausedBytes>0))
      const mode=i?(zh?'完整暂停':'Full'):(zh?'浅休眠':'Light')
      lines.push(`| ${mode} | ${c.payloadMiB} | ${mib(c.runningBytes)} | ${mib(c.pausedBytes)} | ${mib(c.snapshotBytes)} | ${c.pauseMs} | ${c.firstResultMs} |`)
    }
    lines.push('')
  }
  const rows=densityLines(zh,detail)
  if(rows.length) {
    lines.push(zh?`**${v} 单机密度**。每档独立测试，按整机可用内存的中位变化估算单实例开销。短测不代表持续容量。`:`**${v} single-host density.** Separate trials. Per-instance estimates use the median change in host available memory. Short trials do not establish sustained capacity.`,'',
      zh?'| 负载与开测时间 (UTC) | 核 / MiB | CPU / 内存上限倍率 | 创建批量 | 启动 / 通过 / 计划 | 保持秒数 | MiB / 实例 | 首输出 P95 (ms) | OOM Kill | 结果 |':'| Workload and start (UTC) | vCPU / MiB | CPU / RAM cap | Batch | Ready / verified / planned | Hold (s) | MiB / instance | First output P95 (ms) | OOM kills | Result |',
      '|---|---:|---:|---:|---:|---:|---:|---:|---:|---|',...rows)
    const hours=density.levels.filter(l=>l.hour)
    if(hours.length){
      const psi=hours.map(l=>densityLabel(l,zh)+' '+l.hour.medianCpuPsi+'%').join(' / ')
      lines.push('',zh?`一小时测试期间，主机 CPU PSI some（十秒均值的中位数）为 ${psi}。测试时出现 CPU 排队，以上容量仅适用于对应负载。`:
        `Median host CPU PSI some (10 s averages) during the hour-long tests was ${psi}. The hosts experienced CPU contention. Capacity depends on the workload.`)
    }
    if(detail&&density.levels.some(l=>l.workload==='mixed'))lines.push('',zh?'混合负载按 Shell、Python、Node.js、Chromium 循环分配。星号表示前三种按普通模板，Chromium 单独用 1 核、768 MiB。':'Mixed runs cycle through shell, Python, Node.js and Chromium. The asterisk denotes the normal template for the first three and 1 vCPU with 768 MiB for Chromium.')
  }
  if(migration) {
    assert.equal(migration.version,v)
    const xs=migration.samples
    const pct=(key,q)=>xs.map(x=>x[key]).sort((a,b)=>a-b)[Math.ceil(xs.length*q)-1]
    const pair=k=>pct(k,.5)+' / '+pct(k,.95)
    const mib=(k,q)=>(pct(k,q)/1048576).toFixed(1)
    lines.push('',zh?`**双机压力迁移**。两台独立云主机，Worker 父级 cgroup 施加匿名内存负载，${xs.length} 次交接。客户端成功响应间隔 P50 / P95 为 ${pair('gapMs')} ms，迁移总耗时为 ${pair('totalMs')} ms。每 50 ms 探测一次，间隔包含网络和采样开销。显式 SDK 重连 ${migration.explicitSdkReconnects} 次。`:
       `**Pressure migration across two cloud hosts.** Anonymous memory load in Worker cgroups, ${xs.length} transfers. P50 / P95 gaps between successful client responses were ${pair('gapMs')} ms. End-to-end transfers took ${pair('totalMs')} ms. Probes ran every 50 ms. Gaps include network and sampling overhead. Explicit SDK reconnects numbered ${migration.explicitSdkReconnects}.`)
    // 不可用状态包含请求错误，两者不能相加。迁移成功也不表示客户端全程可用。
    const probes=k=>xs.reduce((n,s)=>n+s[k],0)
    const unavailable=probes('notRunning'),errors=probes('probeErrors'),total=probes('running')+unavailable
    lines.push('',zh?`共 ${total} 次状态探测，${unavailable} 次未确认实例可执行，其中 ${errors} 次请求出错。外部长连接可能需要重连。`:
       `Of ${total} activity probes, ${unavailable} did not confirm a runnable session, including ${errors} request errors. External connections may need to reconnect.`)
    if(detail)lines.push('',zh?`源端沙箱 cgroup 用量净下降中位数 ${mib('sourceNetBytes',.5)} MiB，目标沙箱 cgroup 峰值最高 ${mib('peakTargetBytes',1)} MiB。`:
       `Median drop in the source sandbox cgroup was ${mib('sourceNetBytes',.5)} MiB. The largest destination sandbox cgroup peak was ${mib('peakTargetBytes',1)} MiB.`)
  }
  return lines.join('\n')
}
function markdown(zh,release=false){
  const source=release?repo+'/blob/'+v+'/':''
  const intro=zh
    ? `${v} ${build(current,zh)}首轮每项串行 ${n} 次。计时单位为毫秒。除创建 API 和暂停状态确认外，均计至首条命令输出校验完成。原生接口一次请求，E2B 两次。预热准备和镜像传输不计入。对照为 ${old} ${build(baseline,zh)}。`
    : `First ${v} ${build(current,zh)} run, ${n} serial trials per path in milliseconds. Timings end at verified output except for API return and pause confirmation. Native execution takes one request and E2B takes two. Pool preparation and image transfer are excluded. Baseline from the ${old} ${build(baseline,zh)}.`
  const host=current.first.host
  const machine=zh?`Linux 单机，${host.logicalCPUs} 个逻辑 CPU，${(host.memoryBytes/2**30).toFixed(1)} GiB 内存。`:
    `One Linux host with ${host.logicalCPUs} logical CPUs and ${(host.memoryBytes/2**30).toFixed(1)} GiB RAM.`
  const lines=[intro+' '+machine,'',...timingTable(zh)]
  for(const [i,s] of repeats.entries()){
    const note=current.repeat[i].mode
    const mode=note==='interleaved'?(zh?'交错对照':'interleaved'):note==='clean'?(zh?'全新安装':'clean install'):''
    lines.push('',zh?`复测 ${i+1}（${mode?mode+"，":""}${current.repeat[i].rounds} 轮）完整恢复 P50 / P95 为 ${s.resume[0]} / ${s.resume[1]} ms。`:
      `Repeat ${i+1} (${mode?mode+', ':''}${current.repeat[i].rounds} rounds) measured ${s.resume[0]} / ${s.resume[1]} ms for full restore P50 / P95.`)
  }
  if(v==='v1.8.0'&&current.kind==='package'){
    const url=repo+'/releases/download/'+v
    const met=groups.filter((g,i)=>Number(now[g][0])<[20,50,null,200,300,80,200,10,50][i]).length
    lines.push('',zh?
      `[安装包首轮](${url}/installed-v1.8.0.json)达到 ${met}/8 项 P50 目标。[复测](${url}/comparison-v1.8.0.json)单列。v1.8.0 完整清单中 [58 项未验证](${url}/unverified-v1.8.0.zh-CN.md)，包括跨物理机接管。`:
      `The [first package run](${url}/installed-v1.8.0.json) met ${met}/8 P50 goals. [Retests](${url}/comparison-v1.8.0.json) are separate. The v1.8.0 checklist has [58 outstanding checks](${url}/unverified-v1.8.0.md), including physical host failover.`)
  }
  const details=observations(zh)
  if(details)lines.push('',details)
  lines.push('',`[${zh?'测试方法与历史结果':'Method and previous results'}](${source}docs/benchmarks${zh?'.zh-CN':''}.md) · [${zh?'计时样本':'Timing samples'}](${source}${path})`)
  return lines.join('\n')
}
// CI 对本版已归档的同组数据执行专项断言。其他版本使用各自的基准。
if(cmd==='--verify-v19'||(v==='v1.9.0'&&['--check','--release'].includes(cmd))){
  assert.equal(v,'v1.9.0')
  assert.equal(old,'v1.8.0')
  assert.equal(current.kind,baseline.kind)
  assert.deepEqual(current.first.host,baseline.first.host)
  assert(n>=100&&n===baseline.first.rounds)
  for(const key of groups.slice(0,4)) {
    const raw95=run=>run.first.values[key].slice().sort((a,b)=>a-b)[Math.ceil(.95*n)-1]
    assert(raw95(current)<=1.1*raw95(baseline),key+' P95 exceeds 10% regression')
  }
  assert(memory?.cycles&&migration?.samples.length>=10)
  for(const [workload,count] of [['idle',200],['light',100]]){
    const hours=density.levels.filter(l=>l.workload===workload&&l.hour)
    assert(hours.length>0)
    for(const l of hours){
      assert(l.passed&&l.count===count&&l.verified===count&&l.holdMs>=3600000)
      assert.equal(l.host.parallelism,8)
      assert.equal(l.hostOomKills,0)
      assert.equal(l.hour.bytesPerInstance,l.meanPhysicalBytesPerInstance)
      assert.equal(l.hour.firstOutputP95,l.p95)
      if(workload==='idle')assert(l.meanPhysicalBytesPerInstance>0&&l.meanPhysicalBytesPerInstance<30*2**20)
    }
  }
  for(const workload of ['base','python','node','browser','mixed'])assert(density?.levels.some(l=>l.workload===workload&&l.passed))
  observations(false,true)
  if(cmd==='--verify-v19'){
    console.log('PASS v1.9 four startup P95 paths, density, sharing, reclaim, physical migration')
    process.exit()
  }
}
if(cmd==='--release'){
  console.log(markdown(version==='zh',true))
  process.exit()
}
function output(file,body){
  if(cmd!=='--check')writeFileSync(file,body)
  else if(read(file)!==body)throw new Error(file+' differs. Run node tests/render-benchmarks.mjs')
}
function region(file,body){
  const text=read(file),start='<!-- benchmarks -->',stop='<!-- /benchmarks -->'
  const a=text.indexOf(start),b=text.indexOf(stop)
  assert(a>=0&&b>a,file)
  output(file,text.slice(0,a+start.length)+'\n'+body+'\n'+text.slice(b))
}
for(const zh of [false,true]){
  const suffix=zh?'.zh-CN':''
  const chart='site/benchmark'+suffix+'.svg'
  region('docs/benchmarks'+suffix+'.md',observations(zh,true))
  region('README'+suffix+'.md',`![${zh?'从发出请求到校验命令结果的中位耗时':'Median time to verified command output'}](${chart})\n\n`+markdown(zh))
  const rows=['warm','image','fork','resume']
  const labels=zh?['预热至首命令','缓存镜像冷启','在线分叉','完整恢复']:['Warm claim','Cached cold start','Live Fork','Full restore']
  const title=zh?'从请求到命令结果':'Time to verified output'
  const step=Math.ceil(Math.max(...rows.flatMap(g=>[prev[g][0],now[g][0]]))/400)*100||100
  const svg=[`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 960 374" width="960" height="374" role="img" aria-labelledby="title desc">`,
    `<title id="title">${title} · P50 (ms)</title>`,
    `<desc id="desc">E2B SDK · ${old} → ${v} · ${rows.map((g,i)=>labels[i]+' '+prev[g][0]+' → '+now[g][0]+' ms').join(' · ')}</desc>`,
    '<rect x="1" y="1" width="958" height="372" rx="18" fill="#f8fbff" stroke="#d7e2f1"/>',
    '<g font-family="Inter, Arial, PingFang SC, sans-serif" fill="#132944" font-size="17">',
    `<text x="32" y="43" font-size="23" font-weight="bold">${title}</text>`,
    `<text x="32" y="68" font-size="15" fill="#445b78">E2B SDK · P50 (ms) · ${v} ${build(current,zh)} · ${zh?'首轮每项 '+n+' 次':n+' trials per path, first run'}</text>`]
  const colors=['#93a7c5','#1659e9']
  for(const [i,tag] of [old,v].entries())svg.push(`<rect x="${690+125*i}" y="32" width="17" height="13" rx="3" fill="${colors[i]}"/><text x="${717+125*i}" y="44">${tag}</text>`)
  for(let i=0;i<=4;i++)svg.push(`<path d="M${221+162*i} 84V335" stroke="#dce6f4"/><text x="${221+162*i}" y="355" font-size="14" text-anchor="middle">${i*step}</text>`)
  for(const [i,g] of rows.entries()){
    svg.push(`<text x="32" y="${117+65*i}" font-weight="600">${labels[i]}</text>`)
    for(const [j,x] of [prev[g][0],now[g][0]].entries()){
      const y=95+65*i+21*j,w=x/step*162
      svg.push(`<rect x="221" y="${y}" height="13" rx="3" width="${w.toFixed(2)}" fill="${colors[j]}"/><text x="${(231+w).toFixed(2)}" y="${y+12}" font-size="15">${x}</text>`)
    }
  }
  output(chart,[...svg,'</g>','</svg>',''].join('\n'))
}
const repeat=repeats.length?` Repeat restore medians were ${repeats.map(s=>s.resume[0]).join(' / ')} ms.`:''
// 只有通过逐实例心跳校验的两组独立持续负载可以进入首页，短时间阶梯结果单列。
const sustained=workload=>density?.levels.find(l=>l.workload===workload&&l.passed&&l.hour)
const idle=sustained('idle'),light=sustained('light')
const densityNote=idle&&light?` Separate one-hour runs held ${idle.count} idle or ${light.count} lightly loaded Python sessions on 8 vCPUs and 32 GiB.`:''
region('site/index.html',`<div class="measure"><strong>${now.warm[0]} ms</strong><div><b>Warm start to verified output · ${v}</b><p>E2B P50 across ${n} trials in the first ${build(current,false)} run. P95 was ${now.warm[1]} ms. Native P50 was ${now.native[0]} ms. Live Fork and full restore medians were ${now.fork[0]} and ${now.resume[0]} ms.${repeat}${densityNote} <a href="./docs/benchmarks.html">Method ↗</a> · <a href="${repo}/blob/main/${path}">Samples ↗</a></p></div></div>`)
if(['--import','--baseline','--memory','--migration','--density'].includes(cmd)){
  // 每个指标独占一行，方便审核新增的原始样本。
  writeFileSync(path,JSON.stringify(data,null,2).replace(/\[\s*[0-9.,\s]+\]/g,x=>x.replace(/\s+/g,''))+'\n')
}
