// bash tests/registry-minio.sh pressure-live。真实 cgroup 水位、gVisor 和 MinIO。
// bash tests/physical-takeover.sh pressure 时使用两个真实宿主，禁止替换宿主标识。
import {execFileSync,spawn} from 'node:child_process'
import {once} from 'node:events'
import {readFileSync} from 'node:fs'
import {createInterface} from 'node:readline'
import {join} from 'node:path'
import {randomUUID,createHash} from 'node:crypto'
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,save,sleep,until} from './runtime.mjs'

const env=process.env, ns=env.OPENSANDBOX_NAMESPACE, state=env.OPENSANDBOX_STATE
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
const physical=env.COMPOSE_PROJECT_NAME==='oscihost'+ns.slice(-12)
if(!physical)assert.match(env.COMPOSE_PROJECT_NAME||'',/^osciregistry[a-f0-9]{12}$/)
const rounds=Number(env.PRESSURE_ROUNDS||10)
assert.ok(Number.isInteger(rounds)&&rounds>=1&&rounds<=100)
const nodes=['node-a','node-b']
const roots=physical?{'node-a':'.state','node-b':state}:{'node-a':state,'node-b':join(process.argv[2],'.state')}
const filename=physical?'pressure-physical':'pressure-live'
const read=f=>readFileSync(f,'utf8').trim()
const sql=input=>execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',env.OPENSANDBOX_PG_PORT||'15432','-U','opensandbox','opensandbox'],{
  input:'SET search_path TO '+ns+'; '+input,encoding:'utf8',env:{PATH:env.PATH,PGPASSWORD:read(state+'/pg-user')}
}).trim()
const [user,admin]=await Promise.all([client(),client('admin')])
const pool=async()=> (await admin.ui('pools')).find(p=>p.id==='pool-local')
const original=(await pool()).pressurePolicy
const policy=pressurePolicy=>admin.ui('pools/pool-local',{pressurePolicy,reason:'临时 cgroup 压力演练'},'PATCH')
const report={startedUTC:new Date().toISOString(),scenario:physical?'two independent hosts over SSH':'one host, two workers, simulated second hostId only',
  simulatedHostId:!physical,pressure:'anonymous load under memory.high',probe:'GET activity every 50 ms, successful running guest replies',
  rounds,samples:[],explicitSdkReconnects:0,passed:false}
let sid,box
const path='/home/user/proof.bin'
const marker=randomUUID()
const hash=s=>createHash('sha256').update(s).digest('hex')
const activity=()=>user.api('/sandboxes/'+sid+'/activity')
const info=()=>admin.ui('sandboxes/'+sid)
const status=async id=>(await pool()).nodes.find(n=>n.id===id)
const stage=async id=>(await status(id)).health.memoryPressure
async function proof(i) {
  assert.equal(box.sandboxId,sid)
  // 只有文件读取可以安全重试。序号递增和工作盘写入永不重放。
  if(i){
    let value
    try { value=await box.files.read(path) } catch {
      report.explicitSdkReconnects++
      box=await Sandbox.connect(sid,user.opts)
      value=await box.files.read(path)
    }
    assert.equal(hash(value),hash(marker+'#'+(i-1)))
  }
  const inc=await box.runCode((i?'':'seq=-1\n')+'seq+=1\nseq',{language:'python'})
  assert.equal(inc.text,String(i))
  await box.files.write(path,marker+'#'+i)
  assert.equal(await box.files.read(path),marker+'#'+i)
  assert.equal((await user.quota()).active,1)
}
// 远端只复用 physical-takeover 已校验的 SSH 控制连接，断开后测试失败。
function probe(node) {
  const opts={stdio:['pipe','pipe','inherit']}
  const child=physical&&node==='node-a'
    ?spawn('ssh',['-F','none','-S','/tmp/'+ns+'.sock','-o','ProxyCommand=false','root@localhost',
        'cd /root/'+ns+' && ./node pressure-probe.mjs '+ns+' '+node+' '+sid+' .state'],opts)
    :spawn(process.execPath,['tests/pressure-probe.mjs',ns,node,sid,roots[node]],opts)
  const exit=once(child,'exit')
  const replies=createInterface({input:child.stdout})[Symbol.asyncIterator]()
  return {
    async request(op) {
      child.stdin.write(op+'\n')
      const line=await replies.next()
      assert.ok(!line.done,node+' 测量进程意外退出')
      return JSON.parse(line.value)
    },
    async close() {
      child.stdin.end()
      const [code]=await exit
      assert.equal(code,0)
    }
  }
}
async function ramp(id,src,pct,want) {
  await src.request(String(pct))
  return until(async()=>{
    const p=await stage(id)
    return p.stage===want&&p.usedPercent>=pct-2&&p
  },'实际水位 '+pct+'% '+want,40)
}
// 受控突增保留 memory.max 与 memory.high 之间的余量，不在宿主上制造 OOM。
async function critical(){
  const {node:source,generation}=await info()
  await policy({cooldownSeconds:300,mode:'auto'})
  const history=()=>Number(sql("SELECT count(*) FROM events WHERE sid='"+sid+"' AND action='checkpoint_begin'"))
  const n=history()
  for(const [pct,want] of [[96,'emergency'],[92,'pause']]){
    const src=probe(source)
    try{
      const pressure=await ramp(source,src,pct,want)
      if(want==='emergency'){
        await sleep(6000)
        const s=await info()
        assert.deepEqual([s.node,s.state,s.generation],[source,'running',generation])
        assert.equal(history(),n)
        assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
        assert.ok((await admin.ui('incidents?q=node_memory_pressure')).some(e=>
          e.reason==='node_memory_pressure'&&e.sid===source&&e.state!=='resolved'))
      }else{
        await until(async()=> (await info()).state==='paused','危急水位暂停空闲会话',50)
        assert.equal(history(),n+1)
        assert.equal((await user.quota()).active,0)
      }
      const {events,running}=await src.request('stats')
      assert.equal(events.oom+events.oom_kill,0)
      assert.equal(running,want==='emergency')
      report[want]={usedPercent:pressure.usedPercent,events}
    }finally{await src.close()}
    await until(async()=> (await stage(source)).stage==='normal','突增结束后水位回落',35)
  }
  box=await Sandbox.connect(sid,user.opts)
  await proof(rounds+1)
  console.log('PASS 真实突增保留紧急余量且告警，危急水位允许冷却中的实例暂停，内存和文件可恢复')
}
async function one(i){
  const {node:source,generation}=await info()
  const target=nodes.find(id=>id!==source)
  const src=probe(source),dst=probe(target)
  try{
    await measure(i,source,target,generation,src,dst)
  }finally{
    await Promise.all([src.close(),dst.close()])
  }
  await until(async()=> (await stage(source)).stage==='normal','释放后恢复正常水位',45)
  await proof(i+1)
  const row=report.samples.at(-1)
  row.checksum=hash(marker+'#'+(i+1))
  row.sequence=i+1
  console.log('PASS 真实压力迁移',JSON.stringify(row))
  save(filename,report)
}
async function measure(i,source,target,generation,src,dst){
  const before=await src.request('stats')
  assert.ok(before.running&&!(await dst.request('stats')).running)
  const at=Number(sql("SELECT extract(epoch FROM clock_timestamp())"))
  const stages=[]
  if(!i){
    for(const [pct,want] of [[72,'reclaim'],[82,'stop'],[87,'migrate']]) {
      const p=await ramp(source,src,pct,want)
      stages.push({pct:p.usedPercent,stage:p.stage})
      // 两次采样保持水位，避免相邻两次阶跃被正确地判为快速耗尽，覆盖不了各档稳态。
      if(pct<87) await sleep(4800)
    }
    await sleep(6500)
    assert.equal((await info()).node,source)
    assert.equal((await info()).state,'running')
    assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
    report.control={mode:'observe',stages}
    console.log('PASS 真实内存占用进入回收、停调、迁移区间，观察模式无迁移动作')
  }
  const row={source,target,round:i+1,probeErrors:0,notRunning:0,samples:0,sourceBeforeBytes:before.bytes}
  report.samples.push(row)
  let last,stopped=false
  const watch=(async()=>{
    while(!stopped){
      let ok
      try{const reply=await activity();ok=reply.state==='running'&&!reply.inflight&&!reply.sleepMode}
      catch(e){row.probeErrors++;ok=false}
      const now=performance.now()
      if(ok){
        if(last)row.gapMs=Math.max(row.gapMs||0,Math.round(now-last))
        last=now
        row.samples++
      }else row.notRunning++
      await sleep(50)
    }
  })()
  try{
    // 必须先收到源端的有效响应，再升压或开启自动迁移，不能只从接管后开始采样。
    await until(()=>row.samples>=2,'迁移前客户端响应',15)
    if(!i)await policy({mode:'auto',cooldownSeconds:0,pauseOnNoTarget:false})
    else await ramp(source,src,87,'migrate')
    row.sourceUsedPercent=(await stage(source)).usedPercent
    const done=await until(async()=>{
      const n=await status(source)
      const event=n.pressureEvents.find(e=>e.sid===sid&&e.action==='migrate'&&e.ts>at)
      if(!event)return false
      assert.equal(event.result,'ok',JSON.stringify(event))
      return event
    },'自动交接并恢复',120)
    row.totalMs=done.durationMs
    row.sourcePrivateBytes=done.reclaimedBytes
    assert.equal(done.target,target)
    assert.ok(row.sourcePrivateBytes>0)

    const n=row.samples
    await until(()=>row.samples>n,'同一探针收到接管后的首次成功响应',30)
    assert.ok(row.samples>2&&row.gapMs>0)
  } finally {stopped=true;await watch}
  const after=await info()
  assert.deepEqual([after.node,after.generation],[target,generation+1])
  const end=await src.request('stats'),arrival=await dst.request('stats')
  assert.ok(!end.running&&arrival.running)
  row.sourceAfterBytes=end.bytes
  row.sourceNetBytes=before.bytes-end.bytes
  row.peakTargetBytes=arrival.peak
  row.sourceEvents=end.events
  row.targetEvents=arrival.events
  assert.ok(row.sourceNetBytes>0&&row.peakTargetBytes>0)
  for(const e of [row.sourceEvents,row.targetEvents]){
    assert.equal(e.oom,0)
    assert.equal(e.oom_kill,0)
  }
  assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
  assert.equal(sql("SELECT count(*)>="+(i+1)+" AND bool_and(until>=since AND (prev IS NULL OR prev<=since)) FROM "+
    "(SELECT since,until,lag(until) OVER (ORDER BY since) prev FROM usage_intervals WHERE sid='"+sid+"') u"),'t')
}
try{
  for(const n of nodes){
    await until(async()=>{
      const p=await stage(n)
      return p.stage==='normal'&&p.totalBytes===1073741824
    },'真实 Worker 父组就绪',45)
  }
  assert.equal(sql("SELECT count(DISTINCT health#>>'{memoryPressure,hostId}') FROM nodes"),physical?'2':'1')
  assert.equal(sql("SELECT count(DISTINCT health->>'restoreProfile') FROM nodes"),'1')
  if(!physical) sql("CREATE FUNCTION peer_id() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN "+
      "NEW.health=jsonb_set(NEW.health,'{memoryPressure,hostId}',to_jsonb(repeat('e',64))); RETURN NEW; END; $$;"+
      "CREATE TRIGGER peer_id BEFORE UPDATE OF health ON nodes FOR EACH ROW WHEN(NEW.id='node-b') EXECUTE FUNCTION peer_id()")
  await policy({mode:'observe',cooldownSeconds:0,pauseOnNoTarget:false})
  sid=(await user.api('/sandboxes',{timeout:Math.max(900,rounds*100),idleSeconds:600,autoPause:true})).sandboxID
  assert.match(sid,/^rl-[a-f0-9]+$/)
  box=await Sandbox.connect(sid,user.opts)
  await proof(0)
  for(let i=0;i<rounds;i++) await one(i)
  await critical()
  for(const key of ['totalMs','gapMs']){
    const times=report.samples.map(s=>s[key]).sort((a,b)=>a-b)
    report[key]={p50:times[Math.ceil(rounds/2)-1],p95:times[Math.ceil(rounds*.95)-1]}
  }
  await user.remove(sid)
  sid=undefined
  assert.equal((await user.quota()).active,0)
  report.passed=true
  console.log(physical?'PASS 跨机压力迁移，客户端探测停顿及迁移总耗时':'PASS 真实压力，单机双 Worker，客户端探测停顿及迁移总耗时',report.gapMs,report.totalMs)
}finally{
  if(sid)await user.remove(sid)
  if(!physical)sql('DROP TRIGGER IF EXISTS peer_id ON nodes; DROP FUNCTION IF EXISTS peer_id()')
  await policy(original)
  await Promise.all([user.logout(),admin.logout()])
  save(filename,report)
}
