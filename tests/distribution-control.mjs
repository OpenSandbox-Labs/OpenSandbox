// npm install --prefix .cache/control-sql @electric-sql/pglite@0.6.4
// NODE_PATH=$PWD/.cache/control-sql/node_modules node tests/distribution-control.mjs
// 使用内存 PostgreSQL 验证迁移和调度 SQL，不接触运行中的控制面。
import { createRequire } from 'node:module'
import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
const { PGlite } = createRequire(import.meta.url)('@electric-sql/pglite')
const db = new PGlite()
const src = file => readFileSync('src/' + file, 'utf8')
try {
  await db.exec(src('schema.sql'))
  await db.exec(src('schema.sql'))
  for (const [, sql] of src('distribution/control.rs').matchAll(/"((?:SELECT|UPDATE|INSERT|DELETE)[^"]+)"/g)) {
    await db.exec('PREPARE q AS ' + sql + '; DEALLOCATE q;')
  }
  const scheduler = src('scheduler.rs')
  const eligible = scheduler.match(/let eligible = "([^"]+)"/)[1]
  const query = scheduler.match(/"(WITH fresh AS[^"]+)"/)[1]
    .replace('{eligible}', eligible).replaceAll('{{','{').replaceAll('}}','}')
  const time = Date.now()/1000 + 1
  await db.exec(`
    INSERT INTO pools(id,name,kind,config,created,checked,probe)
      VALUES ('p','p','gvisor','{}',0,${time},'{"connected":true}');
    INSERT INTO nodes(id,port,instance,image,heartbeat,limits,pool)
      VALUES ('a',1,'i','x',${time},'{}','p'),('b',2,'i','x',${time},'{}','p');
    INSERT INTO distribution_reports VALUES('b','i','z',${time},'{}',
      '{"images":[{"scope":"t","image":"x","bytes":10,"cachedBytes":8}]}');`)
  const order = async (scope,app=null,shared=false) => (await db.query(query, [
    time-15,null,'account',null,time-120,shared,'team','template','build',time-120,null,'x',scope,app,null
  ])).rows.map(r => r.id)
  assert.deepEqual(await order('t'), ['b','a'])
  assert.deepEqual(await order('other'), ['a','b'])
  // 缓存亲和不能把带共享卷的请求派给未挂载 JuiceFS 的节点。
  assert.deepEqual(await order('t',null,true), [])
  await db.exec(`UPDATE nodes SET health=jsonb_build_object('juicefs',id='a')`)
  assert.deepEqual(await order('t',null,true), ['a'])
  assert.deepEqual(await order('t'), ['b','a'])
  await db.exec("UPDATE nodes SET mode='drain' WHERE id='b'")
  assert.deepEqual(await order('t'), ['a'])
  await db.exec("UPDATE nodes SET mode='ready'; UPDATE distribution_reports SET stats=stats||'{\"queue\":10}'")
  assert.deepEqual(await order('t'), ['a','b'])
  await db.exec("UPDATE distribution_reports SET stats=stats-'queue',instance='old'")
  assert.deepEqual(await order('t'), ['a','b'])
  await db.exec("UPDATE distribution_reports SET instance='i',updated=0")
  assert.deepEqual(await order('t'), ['a','b'])

  // a 持有目标清单，b 只下载过另一个模板。属于目标清单、同域且已经落盘的包才应得分。
  const report = (node,stats,effective={},zone='z') => db.query(
    `INSERT INTO distribution_reports VALUES($1,'i',$2,$3,$4,$5)
     ON CONFLICT(node) DO UPDATE SET instance='i',zone=$2,updated=$3,effective=$4,stats=$5`,
    [node,zone,time,JSON.stringify(effective),JSON.stringify(stats)])
  const target = {scope:'t',image:'x',bytes:100,cachedBytes:30,packIds:['base','app']}
  const base = {scope:'t',id:'base',bytes:60}
  const other = {scope:'t',image:'y',bytes:90,cachedBytes:60,packIds:['base','tools']}
  await report('a',{images:[target]})
  await report('b',{images:[other],packs:[base]})
  assert.deepEqual(await order('t'), ['b','a'])
  for (const pack of [{...base,scope:'other'},{...base,id:'tools'},{...base,bytes:15}]) {
    await report('b',{images:[other],packs:[pack]})
    assert.deepEqual(await order('t'), ['a','b'])
  }
  // 清单引用量和启动热点总量都不能代表已缓存的数据。
  await report('b',{images:[{...target,cachedBytes:0,sharedBytes:100,hotBytes:100}]})
  assert.deepEqual(await order('t'), ['a','b'])
  // 精确命中已包含共享包，不能二次加分。相同缺失量时优先热点命中率高的节点。
  await report('a',{images:[{...target,cachedBytes:75}]})
  await report('b',{images:[{...target,cachedBytes:60}],packs:[base]})
  assert.deepEqual(await order('t'), ['a','b'])
  await report('a',{images:[{...target,hotCachedBytes:20,hotBytes:100}]})
  await report('b',{images:[{...target,hotCachedBytes:10,hotBytes:10}]})
  assert.deepEqual(await order('t'), ['b','a'])
  // 完整副本覆盖全部热点，不能因只有 b 上报过热点样本而改变同分排序。
  await report('a',{images:[{...target,cachedBytes:100}]})
  await report('b',{images:[{...target,cachedBytes:100,hotCachedBytes:10,hotBytes:10}]})
  assert.deepEqual(await order('t'), ['a','b'])
  // 私有应用只有同一授权域的完整键才能命中，另一工作区的同名应用不能获得亲和。
  await db.exec(`UPDATE nodes SET health='{"placement":{"privateImages":["t/application"]}}' WHERE id='b'`)
  assert.deepEqual(await order('t','t/application'), ['b','a'])
  assert.deepEqual(await order('other','other/application'), ['a','b'])
  await db.exec("UPDATE nodes SET health='{}'")
  // b 的同区对端能上传，跨区或对端停传时恢复原有排序。
  await report('b',{images:[target]},{p2p:true})
  await report('a',{images:[target]},{uploads:true})
  assert.deepEqual(await order('t'), ['b','a'])
  await report('a',{images:[target]},{uploads:true},'west')
  assert.deepEqual(await order('t'), ['a','b'])
  await report('a',{images:[target]},{uploads:false})
  assert.deepEqual(await order('t'), ['a','b'])
  await db.exec("DELETE FROM distribution_reports WHERE node='a'")
  const peerQuery = src('distribution/control.rs').match(/"(SELECT r.stats->>'wgIp'[^"]+)"/)[1]
  const peers = async cross => (await db.query(peerQuery,['a',time-15,'west',cross])).rows.length
  await db.exec(`UPDATE distribution_reports SET updated=${time},stats='{"wgIp":"10.0.0.2"}',
    effective='{"p2p":true,"uploads":true,"crossZone":false}'`)
  assert.equal(await peers(true),0)
  await db.exec("UPDATE distribution_reports SET effective=effective||'{\"crossZone\":true}'")
  assert.equal(await peers(false),0)
  assert.equal(await peers(true),1)
  const [approved] = (await db.query(peerQuery,["a",time-15,"west",true])).rows
  assert.deepEqual([approved.node,approved.instance,approved.zone],["b","i","z"])
  await db.exec("UPDATE distribution_reports SET zone='west'")
  assert.equal(await peers(false),1)
  await db.exec("UPDATE distribution_reports SET instance='old'")
  assert.equal(await peers(true),0)

  // 自动启用需要同区两台独立且在线的节点。报告新鲜不能掩盖 Worker 心跳失效。
  const defaults = async () => (await db.query("SELECT policy FROM distribution_policies WHERE pool='p'")).rows[0].policy
  const online = {p2p:true,uploads:true,crossZone:false,seed:false}
  const nodeStats = last => ({wgIp:'10.0.0.'+last,packs:[base]})
  await report('a',nodeStats(1),online)
  assert.deepEqual(await defaults(),{})
  await report('b',nodeStats(1),online)
  assert.deepEqual(await defaults(),{})
  await report('b',nodeStats(2),online,'west')
  assert.deepEqual(await defaults(),{})
  await report('b',nodeStats(2),online)
  assert.deepEqual(await defaults(),{p2p:true,uploads:true})
  await db.exec("UPDATE nodes SET heartbeat=0 WHERE id='b'")
  assert.deepEqual(await defaults(),{})
  assert.deepEqual(await order('t'),['a'])
  await db.exec(`UPDATE nodes SET heartbeat=${time},mode='drain' WHERE id='b'`)
  assert.deepEqual(await defaults(),{})
  await db.exec("UPDATE nodes SET mode='ready'; UPDATE distribution_reports SET updated=0 WHERE node='b'")
  assert.deepEqual(await defaults(),{})
  await report('b',nodeStats(2),online)
  await db.query("UPDATE pools SET distribution=$1 WHERE id='p'",[JSON.stringify({p2p:false,uploads:false})])
  assert.deepEqual(await defaults(),{p2p:false,uploads:false})

  // 其他账号独占的池即使命中完整镜像也不能候选，工作区内私有镜像与公共镜像分开验证。
  await db.exec(`UPDATE pools SET accounts='["another-account"]',distribution='{}' WHERE id='p'`)
  assert.deepEqual(await order('t'),[])
  await db.exec(`UPDATE pools SET accounts='["account"]' WHERE id='p'`)
  await report('b',{images:[{...target,cachedBytes:100}]})
  assert.deepEqual(await order('other'),['a','b'])
  await report('b',{images:[{...target,cachedBytes:100,scope:'public'}]})
  assert.deepEqual(await order('other'),['b','a'])

  // 转池和停止心跳应立即剔除来源，种子仅在其余条件均满足时有优先级。
  await db.exec(`INSERT INTO pools(id,name,kind,config,created,checked,probe)
    VALUES ('q','q','gvisor','{}',0,${time},'{"connected":true}');
    INSERT INTO nodes(id,port,instance,image,heartbeat,limits,pool)
    VALUES ('c',3,'i','x',${time},'{}','p'),('d',4,'i','x',${time},'{}','q')`)
  await report('b',nodeStats(2),online)
  await report('c',nodeStats(3),{...online,seed:true})
  await report('d',nodeStats(4),{...online,seed:true})
  const sources = async () => (await db.query(peerQuery,['a',time-15,'z',false])).rows.map(r=>r.node)
  assert.deepEqual(await sources(),['c','b'])
  await db.exec("UPDATE nodes SET pool='q' WHERE id='c'")
  assert.deepEqual(await sources(),['b'])
  await db.exec("UPDATE nodes SET heartbeat=0 WHERE id='b'")
  assert.deepEqual(await sources(),[])

  // 从产品源码提取实际命令 SQL，模拟预热中途实例更换。旧 owner 无法确认新实例的任务。
  const findSQL = prefix => {
    const statements = Array.from(src('distribution/control.rs').matchAll(/"((?:SELECT|UPDATE|INSERT|DELETE)[^"]+)"/g),m=>m[1])
    const matches = statements.filter(s=>s.startsWith(prefix))
    assert.equal(matches.length,1,prefix)
    return matches[0]
  }
  const insert = findSQL('INSERT INTO distribution_commands')
  const claim = findSQL("UPDATE distribution_commands c SET status='running'")
  const finish = findSQL('UPDATE distribution_commands SET status=$1')
  const lease = findSQL('SELECT id FROM nodes WHERE id=$1 AND instance=$2')
  await db.query(insert,['warm','a','preheat','x','t',time])
  await db.query(insert,['clean','a','clean','','',time+1])
  await db.query(insert,['other','d','preheat','x','other',time])
  const take = async (owner,paused) => (await db.query(claim,['a',owner,paused])).rows.map(r=>r.to_jsonb.id).sort()
  assert.deepEqual(await take('i',true),['clean'])
  await db.query(finish,['succeeded','clean','i'])
  assert.deepEqual(await take('i',false),['warm'])
  await db.exec("UPDATE nodes SET instance='new' WHERE id='a'")
  assert.equal((await db.query(lease,['a','i'])).rows.length,0)
  assert.equal((await db.query(lease,['a','new'])).rows.length,1)
  assert.deepEqual(await take('new',false),['warm'])
  assert.equal((await db.query(finish,['succeeded','warm','i'])).affectedRows,0)
  assert.equal((await db.query(finish,['failed','warm','new'])).affectedRows,1)
  assert.deepEqual(await take('new',false),[])
  const commands = (await db.query(findSQL('SELECT to_jsonb(c)'))).rows.map(r=>r['?column?'])
  assert.ok(commands.every(c=>!('owner' in c)))
  assert.equal(commands.find(c=>c.id==='other').status,'queued')
  const nodes = (await db.query(findSQL("SELECT jsonb_build_object('id',n.id"))).rows.map(r=>r.jsonb_build_object)
  assert.ok(nodes.every(n=>!('wgIp' in n.stats)))
  assert.deepEqual(nodes.find(n=>n.id==='a').stats,{})
  console.log('Distribution schema, SQL and cache affinity passed')
} finally {
  await db.close()
}
