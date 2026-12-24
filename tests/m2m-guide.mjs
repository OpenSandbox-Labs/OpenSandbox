// 隔离签发站只生成无权限的随机标记。公网目标仅返回 HTTP 状态，不回显请求头。
import {randomBytes} from 'node:crypto'
import {execFileSync} from 'node:child_process'
import {once} from 'node:events'
import {readFileSync,rmSync} from 'node:fs'
import {createServer} from 'node:https'
import {Sandbox} from 'e2b'
import {assert,client} from './runtime.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client()
const run=state+'/runs/'+ns, hostname=ns.replaceAll('_','-')+'.opensandbox-id.test'
const random=()=>randomBytes(24).toString('hex')
const agent='agent'+random().slice(0,8), alias=agent+'--service'
const target='httpbingo.org', tokenUrl='https://'+hostname+':22415/token'
const config={tokenUrl,target,clientId:random(),clientSecret:random(),scopes:['report.read','items.read'],audience:'urn:test:reports'}
const headers={Authorization:'Bearer ${fc.sandbox.identity.oauth.m2m:service}'}
const rules=(host=target,h=headers)=>({rules:{[host]:[{transform:{headers:h}}]}})
const options=providers=>({rules:{...rules().rules,'@fc.sandbox.identity':[{transform:{headers:{
  'fc.sandbox.identity.oauth.m2m.options':JSON.stringify(providers)
}}}]}})
let expectedScope=config.scopes.join(' ')
const openssl=(...args)=>execFileSync('openssl',args,{cwd:run,stdio:'ignore'})
const fixtures=['m2m-ca.key','m2m-ca.pem','m2m.key','m2m.csr','m2m.pem']
const seen=new Set([config.clientSecret,config.clientId])
const clean=data=>{for(const value of seen)assert.ok(!JSON.stringify(data).includes(value),'可见内容包含凭据')}
let mode='ok', calls=0, redirects=0, box, key, secret, issuer
const issue=()=>owner.ui('secrets',{name:alias,value:JSON.stringify(config)})
const rejected=(promise,...statuses)=>assert.rejects(promise,e=>statuses.includes(e.statusCode??e.status))
try {
  openssl('req','-x509','-newkey','rsa:2048','-nodes','-keyout','m2m-ca.key','-out','m2m-ca.pem','-days','1','-subj','/CN=OpenSandbox M2M Test','-addext','basicConstraints=critical,CA:TRUE')
  openssl('req','-newkey','rsa:2048','-nodes','-keyout','m2m.key','-out','m2m.csr','-subj','/CN='+hostname,'-addext','subjectAltName=DNS:'+hostname)
  openssl('x509','-req','-in','m2m.csr','-CA','m2m-ca.pem','-CAkey','m2m-ca.key','-set_serial','1','-copy_extensions','copy','-days','1','-out','m2m.pem')
  issuer=createServer({key:readFileSync(run+'/m2m.key'),cert:readFileSync(run+'/m2m.pem')},async(req,res)=>{
    if(req.url!=='/token'){redirects++;return res.writeHead(403).end()}
    let raw=''
    for await(const chunk of req)raw+=chunk
    const form=new URLSearchParams(raw)
    if(req.method!=='POST'||req.headers.host!==hostname+':22415'||req.headers.authorization||
      req.headers['x-api-key']||req.headers['x-opensandbox-session']||form.get('grant_type')!=='client_credentials'||
      form.get('client_id')!==config.clientId||form.get('client_secret')!==config.clientSecret||
      form.get('scope')!==expectedScope||form.get('audience')!==config.audience){
      return res.writeHead(400).end()
    }
    calls++
    if(mode==='redirect')return res.writeHead(307,{location:'/forbidden'}).end()
    const token=random()
    seen.add(token)
    const response={access_token:token,token_type:'Bearer',expires_in:60}
    if(mode==='oversize')response.extra='x'.repeat(66000)
    if(mode==='expired')response.expires_in=0
    res.writeHead(200,{'content-type':'application/json'})
    res.end(JSON.stringify(response))
  })
  issuer.listen(22415,'127.0.0.1')
  await once(issuer,'listening')
  key=await owner.ui('keys',{description:'隔离 M2M 测试',allowSecrets:true})
  secret=await issue()
  clean(secret)
  box=await Sandbox.create('base',{...owner.opts,timeoutMs:420000,metadata:{'fc.sandbox.identity.name':agent},
    allowInternetAccess:false,network:{allowOut:[target],denyOut:['0.0.0.0/0'],rules:{}}})
  await rejected(box.updateNetwork(rules()),403)
  const authorized=await Sandbox.connect(box.sandboxId,{...owner.opts,apiKey:key.secret})
  await rejected(authorized.updateNetwork(rules('wrong.example.org')),400,403)
  await rejected(authorized.updateNetwork(rules(target+':80')),400,403)
  await rejected(authorized.updateNetwork(rules(target,{...headers,'fc.sandbox.network.tls-skip-verify':'true'})),400,403)
  await rejected(authorized.updateNetwork(rules(target,{Authorization:'${fc.sandbox.identity.apiKey:service}'})),400,403)
  for(const bad of [
    {unrelated:{scopes:['report.read']}},
    {service:{scopes:['admin']}},
    {service:{scopes:[]}},
    {service:{scopes:['report.read','report.read']}},
    {service:{customParameters:{audience:'urn:other'}}},
    {service:{customParameters:{audience:config.audience,resource:'other'}}},
    {service:{tokenUrl:'https://other.example.com/token'}},
  ])await rejected(authorized.updateNetwork(options(bad)),400,403)
  const malformed=options({})
  malformed.rules['@fc.sandbox.identity'][0].transform.headers.unrelated='invalid'
  await rejected(authorized.updateNetwork(malformed),400,403)
  assert.equal(calls,0)
  await authorized.updateNetwork(rules())
  const status=async(protocol='https')=>{
    const r=await authorized.commands.run('curl -q --http1.1 -s --max-time 20 -o /dev/null -w "%{http_code}" '+protocol+'://'+target+'/status/200 || true',{timeoutMs:30000})
    clean(r.stdout)
    assert.match(r.stdout,/^\d{3}$/)
    return r.stdout
  }
  assert.equal(await status(),'200')
  assert.ok(calls>0)
  const first=calls
  assert.equal(await status(),'200')
  assert.ok(calls>first)
  await authorized.updateNetwork(options({service:{scopes:['report.read'],customParameters:{audience:config.audience}}}))
  expectedScope='report.read'
  const fullCalls=calls
  assert.equal(await status(),'200')
  assert.ok(calls>fullCalls)
  await authorized.updateNetwork(options({}))
  expectedScope=config.scopes.join(' ')
  assert.equal(await status(),'200')
  assert.notEqual(await status('http'),'200')
  for(mode of ['redirect','oversize','expired']){
    const before=calls
    assert.notEqual(await status(),'200')
    assert.ok(calls>before)
  }
  assert.equal(redirects,0)
  mode='ok'
  assert.equal(await status(),'200')
  clean(await owner.ui('sandboxes/'+box.sandboxId))
  clean(await owner.ui('events?q='+box.sandboxId))
  await owner.ui('secrets/'+secret.id,undefined,'DELETE')
  secret=await issue()
  const before=calls
  assert.notEqual(await status(),'200')
  assert.equal(calls,before)
  console.log('PASS M2M 模拟签发、目标绑定、降级拒绝、异常响应与同名重建撤权')
} finally {
  if(issuer?.listening)issuer.close()
  for(const file of fixtures)rmSync(run+'/'+file,{force:true})
  if(box)await owner.remove(box.sandboxId)
  if(secret)await owner.ui('secrets/'+secret.id,undefined,'DELETE')
  if(key)await owner.ui('keys/'+key.id,undefined,'DELETE')
  await owner.logout()
}
