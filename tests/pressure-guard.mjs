// 只在单 Worker 隔离库覆盖心跳中的压力观测。真实宿主不施压，执行、回收、检查点和恢复均走服务。
import { execFileSync } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { readFileSync, rmSync } from 'node:fs'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, sleep, until } from './runtime.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_PG_PORT:port='15432'}=process.env
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
const sql=input=>execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
  input:'SET search_path TO '+ns+'; '+input,encoding:'utf8',
  env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(state+'/pg-user','utf8').trim()}
}).trim()
assert.equal(sql('SELECT count(*) FROM nodes WHERE heartbeat>extract(epoch FROM now())-15'), '1')
const [owner,other,admin]=await Promise.all([client(),client('other'),client('admin')])
const original=(await admin.ui('pools')).find(p=>p.id==='pool-local')
assert.equal(original.nodes.length,1)
const baseline=await owner.quota()
const policy=pressurePolicy=>admin.ui('pools/pool-local',{pressurePolicy,reason:'单节点内存压力回收验收'},'PATCH')
const ids=[]
let template
async function create(user,autoPause=true){
  const {sandboxID:id}=await user.api('/sandboxes',{autoPause,timeout:300,idleSeconds:300,cpuCount:.5,memoryMB:256})
  assert.match(id,/^rl-[a-f0-9]{20}$/)
  ids.push([user,id])
  return id
}
function sample(stage,used,reason){
  // 同一阶段持续跨过多次心跳。保留节点身份、真实时钟之外的观测和运行时健康字段。
  return Number(sql(`UPDATE guard_sample SET stage='${stage}',used=${used},reason='${reason}';
    UPDATE nodes SET health=health WHERE pool='pool-local';
    SELECT extract(epoch FROM clock_timestamp());`))
}
async function idleCache(id){
  // 工作盘是 tmpfs，不能冒充可丢弃的文件页。只在本轮独占 cgroup 加载干净文件缓存，
  // 写入进程退出后由真实 Worker 的监控循环判断空闲并回收，不直接调用回收函数。
  const group='/sys/fs/cgroup/'+id, file=state+'/runs/'+ns+'/cold-cache'
  const read=key=>Number(readFileSync(group+'/memory.'+key,'utf8'))
  const limit=read('max'), initial=read('current')
  assert.ok(limit-initial>96*1024**2)
  try {
    execFileSync('bash',['-ec','echo "$BASHPID" > "$1/cgroup.procs"; exec dd if=/dev/zero of="$2" bs=1M count=64 conv=fsync,excl status=none','-',group,file])
    const before=read('current')
    assert.ok(before-initial>=60*1024**2)
    const since=sample('reclaim',73,'headroom')
    await policy({mode:'auto'})
    const event=await until(async()=>{
      const n=(await admin.ui('pools')).find(p=>p.id==='pool-local').nodes[0]
      const e=n.pressureEvents.find(e=>e.sid===id&&e.action==='reclaim'&&e.ts>=since)
      if(e)assert.equal(n.reclaimedBytes,e.reclaimedBytes)
      return e
    },'回收冷文件缓存并回读管理端实测值',45)
    const after=read('current')
    assert.equal(event.reason,'host_pressure')
    assert.ok(event.reclaimedBytes>=32*1024**2 && before-after>=32*1024**2)
    assert.equal(read('max'),limit)
    assert.match(readFileSync(group+'/memory.events','utf8'),/^oom_kill 0$/m)
    execFileSync('cmp',['-n',String(64*1024**2),'/dev/zero',file])
    await running(owner,id)
    // 保存已校验的真实净释放量，明确水位来自测试心跳，避免混作宿主机压力实测。
    save('pressure-reclaim',{injectedPercent:73,cacheBytes:64*1024**2,before,after,reported:event.reclaimedBytes})
    console.log('PASS 73% 固定规格空闲实例自动回收干净缓存，管理端净值和 cgroup 实测',event.reclaimedBytes,before-after)
  } finally { rmSync(file,{force:true}) }
}
const info=(user,id)=>user.api('/sandboxes/'+id,undefined,'GET',{},[409])
async function running(user,id){
  const s=await info(user,id)
  assert.equal(s.state,'running')
  assert.ok(!s.sleepMode)
  assert.equal(sql(`SELECT count(*) FROM events WHERE sid='${id}' AND action='checkpoint_begin'`),'0')
}
try {
  await policy({mode:'observe',triggerPercent:85,stopPercent:75,cooldownSeconds:0,pauseOnNoTarget:true})
  sql(`CREATE TABLE guard_sample(stage text,used int,reason text);
    INSERT INTO guard_sample VALUES('normal',40,'healthy');
    CREATE FUNCTION guard_pressure() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      NEW.health=jsonb_set(NEW.health,'{memoryPressure}',coalesce(NEW.health->'memoryPressure','{}'::jsonb) ||
        (SELECT jsonb_build_object('stage',stage,'usedPercent',used,'totalBytes',17179869184,
          'availableBytes',17179869184*(100-used)/100,'observedAt',extract(epoch FROM clock_timestamp()),
          'migrating',stage IN ('migrate','pause','emergency'),'reason',reason) FROM guard_sample));
      RETURN NEW;
    END; $$;
    CREATE TRIGGER test_guard BEFORE UPDATE OF health ON nodes FOR EACH ROW
      WHEN (NEW.pool='pool-local') EXECUTE FUNCTION guard_pressure();`)
  sample('normal',40,'healthy')
  const idle=await create(owner)
  const box=await Sandbox.connect(idle,owner.opts)
  const file='/home/user/guard.txt'
  await box.files.write(file,'pressure-state')
  assert.equal((await box.runCode('let guardValue=41; guardValue',{language:'javascript'})).text,'41')
  template=await owner.ui('templates',{name:'guard-'+randomBytes(5).toString('hex'),cpuCount:.5})
  const path='templates/'+template.id+'/prewarm'
  const {rule}=await owner.ui(path,{minIdle:1,maxIdle:1,ttlSeconds:240})
  const warm=()=>owner.ui(path)
  assert.equal((await warm()).idle,1)
  for(const mode of ['observe','off']){
    await policy({mode})
    sample('migrate',87,'threshold')
    await sleep(8500)
    await running(owner,idle)
    assert.equal((await warm()).idle,1)
  }
  console.log('PASS 观察和关闭模式保留空闲用户会话和预热空位')

  await idleCache(idle)
  sample('stop',81,'headroom')
  await until(async()=> (await warm()).idle===0 && (await owner.quota()).active===baseline.active+1,'停调后回收预热并释放配额',35)
  await sleep(6500)
  const stopped=await warm()
  assert.equal(stopped.rule.id,rule.id)
  assert.equal(stopped.starting+stopped.idle,0)
  assert.ok(!stopped.rule.lastError)
  const discarded=await owner.ui('events?template='+template.id+'&action=prewarm_pressure')
  assert.ok(discarded.some(e=>e.action==='prewarm_pressure'))
  await running(owner,idle)
  await owner.ui(path,undefined,'DELETE')
  console.log('PASS 停调回收预热空位并抑制下一轮补池，保留已交付实例')

  const since=sample('emergency',96,'reserve')
  await until(async()=> (await admin.ui('incidents?q=node_memory_pressure')).some(i=>
    i.reason==='node_memory_pressure'&&i.last_at>=since),'紧急保留区告警',30)
  await sleep(6500)
  await running(owner,idle)
  console.log('PASS 96% 紧急压力产生新告警，未发起检查点')

  sample('normal',40,'healthy')
  const busy=await create(owner), fixed=await create(other,false)
  await owner.ui('sandboxes/'+busy+'/tool',{type:'background',code:'sleep 180'})
  const activity=()=>owner.api('/sandboxes/'+busy+'/activity')
  assert.equal((await activity()).busy,true)
  await sleep(4500)
  sample('migrate',87,'threshold')
  const paused=await until(async()=>{
    const s=await info(owner,idle)
    return s.state==='paused'&&s
  },'无目标节点时仅完整暂停允许回收的空闲实例',60)
  assert.equal(paused.pauseMode,'full')
  assert.ok(paused.snapshotBytes>0)
  await until(()=>sql(`SELECT count(*) FROM pressure_events WHERE sid='${idle}' AND action='pause'
    AND result='ok' AND reason IN ('no_target','critical')`)==='1','单次压力暂停记录')
  // 再留出两轮处置时间，不能因首轮只处理一个实例而误判另外两个受保护。
  await sleep(6500)
  await running(owner,busy)
  await running(other,fixed)
  assert.equal((await activity()).busy,true)
  sample('normal',40,'healthy')
  await until(async()=> (await admin.ui('incidents?q=node_memory_pressure')).some(i=>
    i.reason==='node_memory_pressure'&&i.last_at>=since&&i.state==='resolved'),'正常新心跳解除压力告警',30)
  const restored=await Sandbox.connect(idle,owner.opts)
  assert.equal(await restored.files.read(file),'pressure-state')
  assert.equal((await restored.runCode('++guardValue',{language:'javascript'})).text,'42')
  console.log('PASS 87% 单节点无迁移目标时完整暂停并恢复文件和内存，跳过受保护后台与禁用自动暂停的实例')
} finally {
  sql('DROP TRIGGER IF EXISTS test_guard ON nodes; DROP FUNCTION IF EXISTS guard_pressure(); DROP TABLE IF EXISTS guard_sample;')
  await policy(original.pressurePolicy)
  await Promise.all(ids.map(([user,id])=>user.remove(id)))
  if(template)await owner.ui('templates/'+template.id,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout(),admin.logout()])
}
