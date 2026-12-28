// 仅在独立测试库注入节点遥测，不向宿主实际施压。创建、变配和暂停恢复均走真实 API。
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { assert, client } from './runtime.mjs'

const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_PG_PORT: port='15432' } = process.env
assert.match(ns || '', /^opensandbox_test_[a-f0-9]{12}$/)
const sql = input => execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
  input:'SET search_path TO '+ns+'; '+input,
  env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(state+'/pg-user','utf8').trim()}
})
const owner = await client(), admin = await client('admin')
const initial = await owner.quota()
const pool = async () => (await admin.ui('pools')).find(p=>p.id==='pool-local')
const original = await pool()
assert.equal(original.nodes.length,1)
const mode = mode => admin.ui('pools/pool-local',{pressurePolicy:{mode},reason:'内存安全线验收'},'PATCH')
const ids = []
async function create() {
  const {sandboxID} = await owner.api('/sandboxes',{timeout:300,idleSeconds:300,cpuCount:.5,memoryMB:256,diskSizeMB:64})
  ids.push(sandboxID)
  return '/sandboxes/'+sandboxID
}
// 让之后的心跳保留指定遥测，避免定时覆盖造成偶发通过。
function sample(stage,used,age=0,available=1073741824) {
  sql(`UPDATE admission_sample SET stage='${stage}',used=${used},age=${age},available=${available};
       UPDATE nodes SET health=health;`)
}
try {
  await mode('observe')
  const path = await create()
  sql(`CREATE TABLE admission_sample(stage text,used int,age int,available bigint);
       INSERT INTO admission_sample VALUES ('normal',40,0,1073741824);
       CREATE FUNCTION inject_pressure() RETURNS trigger LANGUAGE plpgsql AS $$
       BEGIN
         NEW.health=jsonb_set(NEW.health,'{memoryPressure}',
           (SELECT jsonb_build_object('stage',stage,'usedPercent',used,'availableBytes',available,'totalBytes',1073741824,
             'observedAt',extract(epoch FROM clock_timestamp())-age,'migrating',false)
           FROM admission_sample));
         RETURN NEW;
       END; $$;
       CREATE TRIGGER test_admission BEFORE UPDATE OF health ON nodes
         FOR EACH ROW EXECUTE FUNCTION inject_pressure();`)
  sample('stop',80)
  await assert.rejects(create(),{status:503})
  await assert.rejects(owner.api(path+'/resources',{memoryMB:512},'PATCH'),{status:503})
  assert.equal((await owner.api(path)).memoryMB,256)
  await mode('off')
  await assert.rejects(create(),{status:503})
  await owner.api(path+'/pause',{})
  await assert.rejects(owner.api(path+'/connect',{}),{status:503})
  assert.equal((await owner.api(path)).state,'paused')
  sample('unknown',0)
  await assert.rejects(create(),{status:503})
  sample('normal',40,120)
  await assert.rejects(create(),{status:503})
  // 仅按宿主 MemAvailable 会放行。父级只剩 256 MiB 时，扣掉紧急保留后无法完整恢复。
  sample('reclaim',75,0,256*1024*1024)
  await assert.rejects(owner.api(path+'/connect',{}),{status:503})
  sample('normal',40)
  await owner.api(path+'/connect',{})
  assert.equal((await owner.api(path)).state,'running')
  assert.equal((await owner.quota()).active,initial.active+1)
  console.log('PASS 注入压力观测下停调、观察与关闭模式安全线、扩容和唤醒拒绝、缺失或陈旧观测拒绝、恢复后继续')
} finally {
  sql('DROP TRIGGER IF EXISTS test_admission ON nodes; DROP FUNCTION IF EXISTS inject_pressure(); DROP TABLE IF EXISTS admission_sample;')
  await Promise.all(ids.map(id=>owner.remove(id)))
  await mode(original.pressurePolicy.mode)
  await Promise.all([owner.logout(),admin.logout()])
}
