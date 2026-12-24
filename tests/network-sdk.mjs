// 只把一次性随机标记交给公网回显服务，不读取任何真实业务凭证。
import { client, assert } from './runtime.mjs'
import { Sandbox } from 'e2b'
import { randomUUID } from 'node:crypto'
assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_/)
const {opts,api,ui}=await client()
const marker=randomUUID()
const host='httpbingo.org'
const rule=headers=>[{transform:{headers}}]
const bearer='Bearer '+randomUUID()
const rules={[host]:rule({'X-OpenSandbox-Test':marker}),[host+':443']:rule({'X-OpenSandbox-Test':'tls-'+marker,Authorization:bearer})}
const box=await Sandbox.create('base',{...opts,timeoutMs:420000,envs:{STAGE:'initial'},metadata:{task:'network','fc.sandbox.identity.name':'agent'},allowInternetAccess:false,network:{allowOut:[host],denyOut:['0.0.0.0/0'],rules}})
try {
 const run=async(command,options={})=>(await box.commands.run(command,{timeoutMs:40000,...options})).stdout.trim()
 const id=box.sandboxId
 // 先执行普通 HTTPS 请求，避免 Git 初始化时间掩盖证书与回环代理的就绪竞态。
 assert.equal(await run('curl -q -fsS --max-time 25 -o /dev/null -w "%{http_code}" https://httpbingo.org/headers'),'200')
 console.log('PASS 首条命令可发起 HTTPS 请求')
 const detail=await api('/sandboxes/'+id)
 assert.ok(!JSON.stringify(detail).includes(marker)&&!JSON.stringify(detail).includes('_sealed'))
 assert.equal((await box.getInfo()).metadata.task,'network')
 assert.equal(await run('echo "$STAGE"',{envs:{STAGE:'override'}}),'override')
 assert.equal(await run('echo "$STAGE"'),'initial')
 assert.ok(!(await run('env')).includes(marker))
 console.log('PASS 创建、环境覆盖、元数据、凭证不回显')
 const repo='/home/user/project'
 await box.git.init(repo,{initialBranch:'main'})
 await box.git.configureUser('OpenSandbox Test','test@opensandbox.test',{scope:'local',path:repo})
 await box.files.write(repo+'/hello','session')
 await box.git.add(repo,{files:['hello']})
 await box.git.commit(repo,'first')
 assert.ok((await box.git.status(repo)).isClean)
 console.log('PASS Git init/config/add/commit/status')
 const curl='curl -q --max-time 24 --http1.1 -sS '
 // 凭证只由控制端配置，客体请求不携带真实值。
 assert.ok(!JSON.stringify(detail).includes(bearer)&&!(await run('env')).includes(bearer))
 const echo=JSON.parse(await run(curl+'https://'+host+'/headers'))
 assert.ok(Object.entries(echo.headers).some(([k,v])=>k.toLowerCase()==='authorization'&&v[0]===bearer))
 console.log('PASS E2B network.rules 在代理注入 Bearer，无需注册工具')
 const fetchHeader=async(protocol,extra='')=>{
  const body=await run(curl+extra+' '+protocol+'://'+host+'/headers')
  assert.ok(body.startsWith('{'),'回显服务未返回 JSON，长度 '+body.length)
  const headers=JSON.parse(body).headers
  return Object.entries(headers).find(([k])=>k.toLowerCase()==='x-opensandbox-test')?.[1]?.[0]
 }
 assert.equal(await fetchHeader('http'),marker)
 assert.equal(await fetchHeader('https'),'tls-'+marker)
 console.log('PASS HTTP、HTTPS 整头注入及端口优先级')
 await box.updateNetwork({rules:{[host]:rule({'fc.sandbox.network.header-value-replacements':JSON.stringify([{placeholder:'TEST_MARKER',value:marker}])})}})
 assert.equal(await fetchHeader('https',"-H 'X-OpenSandbox-Test: prefix-TEST_MARKER'"),'prefix-'+marker)
 console.log('PASS updateNetwork 占位符替换')
 const managed=randomUUID()
 const key=await ui('keys',{description:'出网测试',allowSecrets:true})
 const secret=await ui('secrets',{name:'agent--provider',value:managed})
 try {
  const managedRules={rules:{[host+':443']:rule({'X-OpenSandbox-Test':'${fc.sandbox.identity.apiKey:provider}'})}}
  await assert.rejects(box.updateNetwork(managedRules),e=>e.statusCode===403)
  const privileged=await Sandbox.connect(id,{...opts,apiKey:key.secret})
  await privileged.updateNetwork(managedRules)
  assert.equal(await fetchHeader('https'),managed)
  console.log('PASS 工作区托管凭证引用')
 } finally {await ui('keys/'+key.id,undefined,'DELETE');await ui('secrets/'+secret.id,undefined,'DELETE')}
 await box.updateNetwork({rules,allowOut:[host,'127.0.0.1']})
 assert.equal(await run(curl+'--noproxy "" -o /dev/null -w "%{http_code}" http://127.0.0.1:18761/'),'403')
 await box.pause()
 const next=await Sandbox.connect(id,opts)
 assert.equal(next.sandboxId,id)
 const response=await next.commands.run(curl+'https://'+host+'/headers')
 assert.ok(response.stdout.includes('tls-'+marker))
 console.log('PASS 本地地址拒绝、暂停唤醒后策略保持')
 await box.updateNetwork({allowOut:[],denyOut:['0.0.0.0/0'],rules:{}})
 assert.equal(await run(curl+'-o /dev/null -w "%{http_code}" http://'+host+'/headers'),'403')
 const events=await ui('events?q='+id+'&action=outbound_allowed,outbound_refused')
 assert.ok(events.some(e=>e.action==='outbound_allowed'&&e.state.includes(host)))
 assert.ok(events.some(e=>e.action==='outbound_refused'))
 assert.ok(!JSON.stringify(events).includes(marker)&&!JSON.stringify(events).includes(managed))
 console.log('PASS 撤销出网权限、放行与拒绝审计')
} finally {await box.kill()}
