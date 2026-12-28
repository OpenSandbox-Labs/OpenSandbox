// 仅从 worker-takeover.sh pressure 启动。真实双 Worker、gVisor、PG、MinIO，模拟压力与第二个物理宿主身份。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { assert, client, sleep, until } from './runtime.mjs'

const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_PG_PORT: port='15432' } = process.env
assert.match(ns || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.match(process.env.COMPOSE_PROJECT_NAME || '', /^osci/)
const roots = {'node-a':state, 'node-b':join(process.argv[2],'.state')}
const sql = input => execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
  input:'SET search_path TO '+ns+'; '+input, encoding:'utf8',
  env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(join(state,'pg-user'),'utf8').trim()}
}).trim()
const [user,admin] = await Promise.all([client(),client('admin')])
const pool = async () => (await admin.ui('pools')).find(p=>p.id==='pool-local')
const policy = pressurePolicy => admin.ui('pools/pool-local',{pressurePolicy,reason:'同机双 Worker 压力迁移验收'},'PATCH')
const original = (await pool()).pressurePolicy
const host = await until(()=>sql(`SELECT min(health#>>'{memoryPressure,hostId}') FROM nodes
  HAVING count(*)=2 AND count(health#>>'{memoryPressure,hostId}')=2
  AND count(DISTINCT health#>>'{memoryPressure,hostId}')=1`),'两端真实同宿主身份')
assert.match(host,/^[a-f0-9]{64}$/)
let sid, source, target
const inspect = () => admin.ui('sandboxes/'+sid)
const held = () => Number(sql(`SELECT count(*) FROM pressure_reservations WHERE sid='${sid}'`))
function inject(hot='',different=false,stage='migrate') {
  sql(`BEGIN; UPDATE test_load SET hot='${hot}',different=${different},stage='${stage}';
       UPDATE nodes SET health=health; COMMIT;`)
}
function writers(order=Object.keys(roots)) {
  return order.filter(node=>{
    const dir = join(roots[node],'runs',ns,'worker',node,'runsc')
    const list = JSON.parse(execFileSync('.cache/runsc',['--root='+dir,'list','--format=json'],{encoding:'utf8',timeout:10000}))
    return list?.some(r=>r.id===sid && r.status==='running')
  })
}
const marker = randomUUID(), file = '/home/user/move.txt'
async function proof(box,seq) {
  assert.equal(box.sandboxId,sid)
  const result = await box.runCode((seq===1?'counter=0\n':'')+'counter+=1\ncounter',{language:'python'})
  assert.equal(result.error,undefined)
  assert.equal(result.text,String(seq))
  if(seq>1) assert.equal(await box.files.read(file),marker+'-'+(seq-1))
  await box.files.write(file,marker+'-'+seq)
  assert.equal(await box.files.read(file),marker+'-'+seq)
}
async function create() {
  const {sandboxID} = await user.api('/sandboxes',{timeout:600,idleSeconds:500,autoPause:true,protectBackground:false})
  sid=sandboxID
  assert.match(sid,/^rl-[a-f0-9]+$/)
  const before=await inspect()
  source=before.node
  target=source==='node-a'?'node-b':'node-a'
  assert.deepEqual(writers(),[source])
  const box=await Sandbox.connect(sid,user.opts)
  await proof(box,1)
  await sleep(4000)
  return {box,generation:before.generation}
}
async function unchanged(node,generation) {
  const info=await inspect()
  assert.deepEqual([info.node,info.state,info.generation],[node,'running',generation])
  assert.deepEqual(writers(),[node])
  assert.equal(held(),0)
  assert.equal((await user.quota()).active,1)
}
try {
  await policy({mode:'auto',cooldownSeconds:300,pauseOnNoTarget:false})
  // 保留真实节点名、心跳和恢复域。目标正常时仍受真实宿主 memoryAvailable 上限约束。
  sql(`BEGIN;
    CREATE TABLE test_load(hot text,different bool,stage text);
    INSERT INTO test_load VALUES ('',false,'normal');
    CREATE FUNCTION test_sample() RETURNS trigger LANGUAGE plpgsql AS $$
    DECLARE s test_load; busy bool;
    BEGIN
      SELECT * INTO STRICT s FROM test_load;
      busy:=NEW.id=s.hot;
      NEW.health=jsonb_set(NEW.health,'{memoryPressure}',jsonb_build_object(
        'hostId',CASE WHEN s.different AND NEW.id='node-b' THEN repeat('b',64) ELSE '${host}' END,
        'stage',CASE WHEN busy THEN s.stage ELSE 'normal' END,'migrating',busy,
        'usedPercent',CASE WHEN NOT busy THEN 40 WHEN s.stage='pause' THEN 92 ELSE 87 END,
        'totalBytes',8589934592,'availableBytes',CASE WHEN busy THEN 687194767 ELSE 5153960755 END,
        'reason',CASE WHEN busy THEN 'threshold' ELSE 'healthy' END,'observedAt',extract(epoch FROM clock_timestamp())));
      RETURN NEW;
    END; $$;
    CREATE TRIGGER test_sample BEFORE UPDATE OF health ON nodes FOR EACH ROW EXECUTE FUNCTION test_sample();
    CREATE TABLE test_holds AS SELECT * FROM pressure_reservations WITH NO DATA;
    CREATE FUNCTION test_record() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      INSERT INTO test_holds SELECT NEW.*;
      RETURN NEW;
    END; $$;
    CREATE TRIGGER test_record AFTER INSERT ON pressure_reservations FOR EACH ROW EXECUTE FUNCTION test_record();
    COMMIT;`)
  inject()
  const {box,generation}=await create()
  sql(`UPDATE accounts SET limits=jsonb_set(limits,'{active}','1') WHERE id=(SELECT account FROM sessions WHERE id='${sid}')`)
  assert.equal((await user.ui('quota')).limits.active,1)
  inject(source)
  await sleep(10000)
  await unchanged(source,generation)
  assert.equal(sql(`SELECT count(*) FROM test_holds WHERE sid='${sid}'`),'0')
  console.log('PASS 同宿主真实身份，模拟持续压力且禁用兜底暂停，未预留或迁移')

  // 模拟另一迁移占满目标。仅让该预留过期，其他条件不变，避免把无目标错误当作成功。
  sql(`INSERT INTO pressure_reservations VALUES ('test-held','test-held','${source}','${target}',1,1073741824,1,extract(epoch FROM now())+300)`)
  inject(source,true)
  await sleep(10000)
  await unchanged(source,generation)
  assert.equal(sql(`SELECT count(*) FROM test_holds WHERE sid='${sid}'`),'0')
  // 序列递增在事务回滚后仍可见，证明真实尝试过预留。故障仅针对这一个测试会话。
  sql(`BEGIN;
    CREATE SEQUENCE test_failed;
    CREATE FUNCTION test_deny() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      PERFORM nextval('test_failed');
      RAISE EXCEPTION 'test reservation unavailable';
    END; $$;
    CREATE TRIGGER test_deny BEFORE INSERT ON pressure_reservations FOR EACH ROW
      WHEN (NEW.sid='${sid}') EXECUTE FUNCTION test_deny();
    UPDATE pressure_reservations SET expires=0 WHERE sid='test-held';
    COMMIT;`)
  await until(()=>sql('SELECT is_called FROM test_failed')==='t','过期预留不再阻挡，触发预留写入故障',45)
  await unchanged(source,generation)
  assert.equal(await box.files.read(file),marker+'-1')
  await sleep(4000)
  console.log('PASS 预留写入故障，源端仍可读且未遗留名额')
  sql('DROP TRIGGER test_deny ON pressure_reservations')
  let samples=0
  const migrated=await until(()=>{
    // 先查目标再查源，避免正常切换恰好发生在两次查询间时误判双写。
    assert.ok(writers([target,source]).length<=1,'两端同时运行同一会话')
    samples++
    const event=sql(`SELECT row_to_json(e) FROM pressure_events e WHERE sid='${sid}' AND action='migrate' AND result='ok'`)
    return event && JSON.parse(event)
  },'模拟异宿主迁移',120)
  inject('',true)
  assert.equal(migrated.node,source)
  assert.equal(migrated.target,target)
  assert.ok(migrated.duration_ms>0 && Number.isFinite(migrated.reclaimed_bytes))
  assert.equal(sql(`SELECT count(*) FROM test_holds WHERE sid='${sid}' AND source='${source}' AND target='${target}' AND memory_mb>0 AND expires>0`),'1')
  await unchanged(target,generation+1)
  await proof(box,2)
  console.log('PASS 预留占满时保护源端，过期后真实跨 Worker 恢复，同 ID、Python 内存和工作盘连续，目标预留释放',JSON.stringify({...migrated,writerSamples:samples}))

  await sleep(4000)
  inject(target,true)
  await sleep(10000)
  await unchanged(target,generation+1)
  assert.equal(sql(`SELECT count(*) FROM test_holds WHERE sid='${sid}'`),'1')
  inject()
  await proof(box,3)
  await user.remove(sid)
  // 将最后一个计算区间也结算后，检查整个会话的计量时间线无重叠。
  assert.equal(sql(`SELECT count(*)>=2 AND bool_and(until>=since AND (prev IS NULL OR prev<=since))
    FROM (SELECT since,until,lag(until) OVER (ORDER BY since) prev FROM usage_intervals WHERE sid='${sid}') u`),'t')
  assert.equal((await user.quota()).active,0)
  sid=null
  console.log('PASS 冷却期无回迁，单活名额释放，计量区间无重叠')

  await policy({pauseOnNoTarget:true,cooldownSeconds:0})
  const fallback=await create()
  inject(source,false,'pause')
  await until(async()=> (await inspect()).state==='paused','无异宿主时完整暂停',90)
  inject()
  assert.equal((await inspect()).node,source)
  assert.equal(held(),0)
  assert.deepEqual(writers(),[])
  assert.equal((await user.quota()).active,0)
  await user.api('/sandboxes/'+sid+'/connect',{})
  await proof(fallback.box,2)
  console.log('PASS 同宿主无目标时按策略暂停，再唤醒保留 Python 内存和工作盘')
} catch(error) {
  console.error(sql('SELECT row_to_json(e) FROM pressure_events e ORDER BY ts DESC LIMIT 12'))
  throw error
} finally {
  sql(`DROP TRIGGER IF EXISTS test_sample ON nodes; DROP TRIGGER IF EXISTS test_record ON pressure_reservations;
    DROP TRIGGER IF EXISTS test_deny ON pressure_reservations;
    DROP FUNCTION IF EXISTS test_deny(); DROP SEQUENCE IF EXISTS test_failed;
    DROP FUNCTION IF EXISTS test_sample(); DROP FUNCTION IF EXISTS test_record();
    DROP TABLE IF EXISTS test_load,test_holds; DELETE FROM pressure_reservations WHERE sid='test-held';`)
  if(sid) await user.remove(sid)
  await policy(original)
  await Promise.all([user.logout(),admin.logout()])
}
