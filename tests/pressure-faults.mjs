// 仅由 worker-takeover.sh pressure 在独占测试 schema 执行。两个真实 Worker 同机，压力与异宿主身份由心跳触发器模拟。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { readFileSync,writeFileSync,existsSync,rmSync,renameSync } from 'node:fs'
import { join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { assert, client, sleep, until, root } from './runtime.mjs'

const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_PG_PORT: port='15432' } = process.env
assert.match(ns || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.match(process.env.COMPOSE_PROJECT_NAME || '', /^osci/)
assert.equal(root,'http://127.0.0.1:43161')
const roots = {'node-a':state,'node-b':join(process.argv[2],'.state')}
const sql = input => execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
  input:'SET search_path TO '+ns+'; SET lock_timeout TO 5000; '+input, encoding:'utf8', timeout:15000,
  env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(join(state,'pg-user'),'utf8').trim()}
}).trim()
const [user,admin] = await Promise.all([client(),client('admin')])
const policy = pressurePolicy => admin.ui('pools/pool-local',{pressurePolicy,reason:'验证迁移失败后单写和恢复'},'PATCH')
const original = (await admin.ui('pools')).find(p=>p.id==='pool-local').pressurePolicy
assert.equal(sql("SELECT count(*) FROM sessions WHERE state<>'deleted'"),'0')
assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
assert.equal((await user.quota()).active,0)
const host = await until(()=>sql(`SELECT min(health#>>'{memoryPressure,hostId}') FROM nodes
  HAVING count(*)=2 AND count(health#>>'{memoryPressure,hostId}')=2
  AND count(DISTINCT health#>>'{memoryPressure,hostId}')=1`),'真实心跳恢复为同一宿主',45)
assert.match(host,/^[a-f0-9]{64}$/)

function writers(sid,target,source) {
  return [target,source].filter(node=>{
    const dir = join(roots[node],'runs',ns,'worker',node,'runsc')
    const list = JSON.parse(execFileSync('.cache/runsc',['--root='+dir,'list','--format=json'],{encoding:'utf8',timeout:10000}))
    return list?.some(r=>r.id===sid && r.status==='running')
  })
}

function inject(sid,source,target,expire,restore) {
  // 在完整暂停提交的同一事务中记录预留，第一例令预留过期，第二例在路由改写后使交接事务回滚。
  // 序列不随事务回滚，能证明目标确实走到了交接点，而非预检失败。
  sql(`BEGIN;
    CREATE TABLE fault_sealed(rid text PRIMARY KEY);
    CREATE SEQUENCE fault_handoff;
    CREATE FUNCTION fault_checkpoint() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      INSERT INTO fault_sealed SELECT rid FROM pressure_reservations
        WHERE sid=NEW.id AND source='${source}' AND target='${target}' AND expires>extract(epoch FROM clock_timestamp());
      IF ${expire} THEN
        UPDATE pressure_reservations SET expires=0 WHERE sid=NEW.id;
      END IF;
      RETURN NEW;
    END; $$;
    CREATE TRIGGER fault_checkpoint AFTER UPDATE ON sessions FOR EACH ROW
      WHEN (NEW.id='${sid}' AND OLD.state='pausing' AND NEW.state='paused' AND NOT NEW.active)
      EXECUTE FUNCTION fault_checkpoint();
    CREATE FUNCTION fault_route() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      PERFORM nextval('fault_handoff');
      IF ${restore} THEN RETURN NEW; END IF;
      RAISE EXCEPTION 'test rollback after route update';
    END; $$;
    CREATE TRIGGER fault_route AFTER UPDATE OF node ON sessions FOR EACH ROW
      WHEN (NEW.id='${sid}' AND OLD.node='${source}' AND NEW.node='${target}' AND OLD.state='paused')
      EXECUTE FUNCTION fault_route();
    CREATE FUNCTION fault_sample() RETURNS trigger LANGUAGE plpgsql AS $$
    DECLARE busy bool;
    BEGIN
      busy:=NEW.id='${source}';
      NEW.health=jsonb_set(NEW.health,'{memoryPressure}',jsonb_build_object(
        'hostId',CASE WHEN busy THEN '${host}' ELSE md5('${sid}')||md5('${target}') END,
        'stage',CASE WHEN busy THEN 'migrate' ELSE 'normal' END,'migrating',busy,
        'usedPercent',CASE WHEN busy THEN 87 ELSE 40 END,'totalBytes',8589934592,
        'availableBytes',CASE WHEN busy THEN 687194767 ELSE 5153960755 END,
        'reason',CASE WHEN busy THEN 'threshold' ELSE 'healthy' END,'observedAt',extract(epoch FROM clock_timestamp())));
      RETURN NEW;
    END; $$;
    CREATE TRIGGER fault_sample BEFORE UPDATE OF health ON nodes FOR EACH ROW EXECUTE FUNCTION fault_sample();
    UPDATE nodes SET health=health;
    COMMIT;`)
}
function clear() {
  sql(`BEGIN;
    DROP TRIGGER fault_sample ON nodes;
    DROP TRIGGER fault_checkpoint ON sessions;
    DROP TRIGGER fault_route ON sessions;
    DROP FUNCTION fault_sample(),fault_checkpoint(),fault_route();
    DROP TABLE fault_sealed;
    DROP SEQUENCE fault_handoff;
    COMMIT;`)
}

const flag=name=>join(process.argv[2],name)
const labels={expired:'完整暂停后预留过期',handoff:'目标路由交接事务回滚',storage:'MinIO 拒绝发布完整快照清单',restore:'交接提交后目标恢复失败',
  write:'存储探测中用户抢先写入',delete:'存储探测中用户抢先删除',policy:'存储探测中管理员关闭自动迁移'}
async function exercise(mode) {
  const race=['write','delete','policy'].includes(mode)
  const expire=mode==='expired',restore=mode==='restore'
  // 只在测试空间内固定源节点，故障仅注入本轮临时解包的 Worker。
  const binary=flag('.cache/runsc')
  if(restore){
    assert.match(process.argv[2].slice(process.cwd().length),/^\/\.cache\/takeover\.[a-zA-Z0-9]+$/)
    assert.ok(process.argv[2].startsWith(process.cwd()+'/'))
    sql("UPDATE nodes SET mode='draining' WHERE id='node-b'")
  }
  await policy({mode:'auto',cooldownSeconds:300,pauseOnNoTarget:false})
  const {sandboxID:sid} = await user.api('/sandboxes',{timeout:600,idleSeconds:500,autoPause:true,protectBackground:false})
  assert.match(sid,/^rl-[a-f0-9]+$/)
  let armed=false
  try {
    const inspect = ()=>admin.ui('sandboxes/'+sid)
    const {node:source} = await inspect()
    assert.ok(Object.hasOwn(roots,source))
    const target = source==='node-a'?'node-b':'node-a'
    const live = ()=>writers(sid,target,source)
    if(restore){
      sql("UPDATE nodes SET mode='ready' WHERE id='node-b'")
      assert.equal(target,'node-b')
      renameSync(binary,binary+'.orig')
      writeFileSync(binary,`#!/bin/sh
for op; do
  if [ "$op" = restore ]; then touch "$0.blocked"; exit 1; fi
done
exec "$0.orig" "$@"
`,{flag:'wx',mode:0o700})
    }
    const marker = randomUUID(), file='/home/user/fault.txt'
    const box = await Sandbox.connect(sid,user.opts)
    await box.files.write(file,marker)
    assert.equal((await box.runCode('counter=41\ncounter',{language:'python'})).text,'41')
    assert.deepEqual(live(),[source])
    assert.equal((await user.quota()).active,1)
    await sleep(4000)
    if(mode==='storage') writeFileSync(flag('deny'),sid)
    if(race) writeFileSync(flag('delay'),'1')
    inject(sid,source,target,expire,restore)
    armed=true
    if(race) {
      await until(()=>existsSync(flag('inside')),'开始存储探测',30)
      assert.equal(sql(`SELECT count(*) FROM pressure_reservations WHERE sid='${sid}'`),'1')
      const start=performance.now()
      if(mode==='delete') await user.remove(sid)
      if(mode==='write') await box.files.write(file,marker+'-saved')
      if(mode==='policy') await policy({mode:'observe'})
      assert.ok(performance.now()-start<5000,'用户请求必须能在探测期间提交')
      rmSync(flag('delay'))
      await until(()=>sql(`SELECT count(*) FROM pressure_events WHERE sid='${sid}' AND result='skipped'
        AND reason='stale'`)==='1','放弃过期预检',15)
      await policy({mode:'observe'})
      assert.equal(sql('SELECT count(*) FROM fault_sealed'),'0')
      assert.equal(sql('SELECT is_called FROM fault_handoff'),'f')
      assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
      assert.deepEqual(live(),mode==='delete'?[]:[source])
      assert.equal((await user.quota()).active,mode==='delete'?0:1)
      if(mode!=='delete') {
        assert.equal(await box.files.read(file),mode==='write'?marker+'-saved':marker)
        assert.equal((await box.runCode('counter',{language:'python'})).text,'41')
      }
      console.log('PASS',labels[mode],'无冻结、无交接、无残留预留')
      return
    }
    // 清单上传失败时应先撤掉迁入权利，再将源端校验通过的本地快照记为可恢复。
    // 其余故障必须证明冻结时存在有效预留，不能用“仍在源端运行”冒充恢复。
    const sealed=mode==='storage'
      ?`EXISTS(SELECT FROM events WHERE sid='${sid}' AND action='pressure_local_checkpoint')
        AND NOT EXISTS(SELECT FROM fault_sealed)`
      :'EXISTS(SELECT FROM fault_sealed)'
    let samples=0
    await until(()=>{
      assert.ok(!live().includes(target),'交接未提交，目标不得启动实例')
      samples++
      return sql(`SELECT EXISTS(SELECT FROM pressure_events WHERE sid='${sid}' AND node='${source}'
        AND target='${target}' AND action='migrate' AND result='failed') AND ${sealed}`)==='t'
    },'完整暂停后迁移失败并记录事件',120)
    if(mode==='storage'){
      assert.equal(readFileSync(flag('rejected'),'utf8'),sid)
      rmSync(flag('deny'))
    }
    assert.equal(sql('SELECT is_called FROM fault_handoff'),mode==='handoff'||restore?'t':'f')
    assert.equal(sql(`SELECT count(*) FROM pressure_reservations WHERE sid='${sid}'`),'0')
    const failed=await inspect()
    assert.equal(failed.node,restore?target:source)
    if(restore){
      assert.ok(existsSync(binary+'.blocked'))
      assert.equal(failed.state,'paused')
      assert.equal(sql(`SELECT count(*) FROM events WHERE sid='${sid}' AND action='restore_failed'`),'1')
      renameSync(binary+'.orig',binary)
    }
    assert.ok(['paused','running'].includes(failed.state))
    const paused=failed.state==='paused'
    assert.deepEqual(live(),paused?[]:[source])
    assert.equal((await user.quota()).active,paused?0:1)
    clear()
    armed=false
    // 撤下模拟压力后等两端真实心跳覆盖旧值，再走正式唤醒准入。
    await until(()=>sql(`SELECT count(*) FROM nodes WHERE health#>>'{memoryPressure,hostId}'='${host}'
      AND health#>>'{memoryPressure,stage}'='normal'`)==='2','真实心跳解除压力',45)
    const restored=await Sandbox.connect(sid,user.opts)
    assert.equal(await restored.files.read(file),marker)
    assert.equal((await restored.runCode('counter+=1\ncounter',{language:'python'})).text,'42')
    assert.deepEqual(live(),[restore?target:source])
    assert.equal((await user.quota()).active,1)
    assert.equal(sql(`SELECT count(*) FROM pressure_events WHERE sid='${sid}' AND result='ok' AND action='migrate'`),'0')
    console.log('恢复验证',JSON.stringify({fault:mode,state:failed.state,samples}))
  } finally {
    if(restore&&existsSync(binary+'.orig')) renameSync(binary+'.orig',binary)
    for(const file of ['deny','rejected','delay','inside']) rmSync(flag(file),{force:true})
    if(armed) clear()
    await user.remove(sid)
  }
  assert.equal((await user.quota()).active,0)
  assert.equal(sql('SELECT count(*) FROM pressure_reservations'),'0')
  assert.equal(sql(`SELECT count(*)>=2 AND bool_and(until>=since AND (prev IS NULL OR prev<=since))
    FROM (SELECT since,until,lag(until) OVER (ORDER BY since) prev FROM usage_intervals WHERE sid='${sid}') u`),'t')
  console.log('PASS',labels[mode],'单写、内存与文件恢复、预留和配额释放、计量无重叠')
}

try {
  for(const fault of Object.keys(labels)) await exercise(fault)
} finally {
  await policy(original)
  await Promise.all([user.logout(),admin.logout()])
}
