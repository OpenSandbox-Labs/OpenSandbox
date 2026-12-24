#!/usr/bin/env bash
# 仅在一次性验收空间使用演示密钥。客户二进制在空目录中以无特权 UID 运行，无服务端源码或状态目录权限。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ && ${OPENSANDBOX_URL:-} == "http://127.0.0.1:$OPENSANDBOX_PORT" && $OPENSANDBOX_PORT =~ ^[1-5][0-9]{4}$ && ${OPENSANDBOX_SECOND_PORT:-} =~ ^[1-5][0-9]{4}$ ]]
umask 077
cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin opensandboxctl --example quickstart
tmp=$(mktemp -d /tmp/opensandbox-cli-XXXXXXXX)
trap 'rm -rf -- "$tmp"' EXIT
install -m 755 client/target/debug/{opensandboxctl,examples/quickstart} "$tmp"
# 仅将临时证书交给客户，TLS 在回环上转发到实际验收服务，私钥由测试进程持有。
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -subj /CN=opensandbox-test-ca -addext 'basicConstraints=critical,CA:TRUE' \
  -keyout "$tmp/ca.key" -out "$tmp/ca.crt" 2>/dev/null
openssl req -new -nodes -newkey rsa:2048 -subj /CN=opensandbox.test -keyout "$tmp/leaf.key" -out "$tmp/leaf.csr" 2>/dev/null
openssl x509 -req -in "$tmp/leaf.csr" -CA "$tmp/ca.crt" -CAkey "$tmp/ca.key" -days 1 -set_serial 1 \
  -extfile <(printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n') \
  -out "$tmp/leaf.crt" 2>/dev/null
chmod 711 "$tmp"
chmod 444 "$tmp/ca.crt"
node --input-type=module - "$tmp" <<'JS'
import {execFile} from 'node:child_process'
import {promisify} from 'node:util'
import {readFileSync,writeFileSync,mkdirSync,chownSync,statSync} from 'node:fs'
import {createServer} from 'node:tls'
import {connect} from 'node:net'
import {once} from 'node:events'
import {randomInt,randomUUID} from 'node:crypto'
import assert from 'node:assert/strict'

const base=process.argv[2],cwd=base+'/work',uid=randomInt(500000,200000000)
mkdirSync(cwd,{mode:0o700})
chownSync(cwd,uid,uid)
const {OPENSANDBOX_STATE:state,OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_URL:url,OPENSANDBOX_SECOND_PORT:port}=process.env
const second='http://127.0.0.1:'+port
for(const origin of [url,second]){
  const marker=readFileSync(state+'/runs/'+ns+'/api-'+new URL(origin).port+'.instance','utf8').trim()
  const ready=await fetch(origin+'/readyz',{redirect:'error',signal:AbortSignal.timeout(5000)})
  assert.ok(marker&&(await ready.json()).instance===marker)
}
const key=name=>readFileSync(state+'/'+name+'.key','utf8').trim()
const owner=key('demo'),other=key('other')
async function run(args,expected=0,extra={},program='opensandboxctl'){
  const env={PATH:'/usr/bin:/bin',HOME:cwd,OPENSANDBOX_URL:url,E2B_API_KEY:owner,...extra}
  const flags=['--reuid='+uid,'--regid='+uid,'--clear-groups','--no-new-privs',base+'/'+program,...args]
  const result=await promisify(execFile)('/usr/bin/setpriv',flags,{cwd,env,timeout:60000})
      .then(r=>({...r,code:0})).catch(e=>e)
  const output=result.stdout+result.stderr
  assert.ok(!output.includes(owner)&&!output.includes(other)&&!/envdAccessToken|trafficAccessToken/.test(output),'凭据出现在输出中')
  const v=JSON.parse(result.stdout||result.stderr)
  assert.equal(result.code,expected,args[0]+' '+(v.reason||'')+' '+(v.status||'')+' '+(v.requestID||''))
  if(program==='opensandboxctl'&&(!v.reason||v.status))assert.ok(v.requestID,'缺少请求编号')
  return v
}
const server=createServer({key:readFileSync(base+'/leaf.key'),cert:readFileSync(base+'/leaf.crt')},s=>{
  const upstream=connect(Number(new URL(url).port),'127.0.0.1')
  s.on('error',()=>upstream.destroy()).on('close',()=>upstream.destroy())
  upstream.on('error',()=>s.destroy())
  s.pipe(upstream).pipe(s)
})
server.listen(0,'127.0.0.1')
await once(server,'listening')
let sid,snap,extra
try {
  const endpoint='https://127.0.0.1:'+server.address().port
  for(const [k,v] of [['OPENSANDBOX_URL','http://untrusted.invalid'],['OPENSANDBOX_URL',url+'/sandboxes'],
                     ['OPENSANDBOX_CA_CERT','missing'],['OPENSANDBOX_HTTP_TIMEOUT_SECS','0'],['E2B_API_KEY','']]){
    const failure=await run(['list'],2,{[k]:v})
    assert.equal(failure.reason,'input')
    assert.ok(failure.message.includes(k))
  }
  assert.equal((await run(['list'],1,{OPENSANDBOX_URL:endpoint})).reason,'transport')
  const tls={OPENSANDBOX_URL:endpoint,OPENSANDBOX_CA_CERT:base+'/ca.crt'}
  await run(['list'],0,tls)
  console.log('PASS CLI · 无特权运行、拒绝明文外网及不受信证书、显式信任临时根证书')
  assert.equal((await run(['create','--idempotency-key','键'],2)).reason,'input')
  const nonce=randomUUID()
  const args=['create','--lease-secs','120','--idempotency-key',nonce]
  sid=(await run(args)).data.sandboxID
  assert.equal((await run(args,0,{OPENSANDBOX_URL:second})).data.sandboxID,sid)
  assert.equal((await run([...args,'--template','node'],1)).status,409)
  assert.equal((await run(['info',sid],1,{E2B_API_KEY:other})).status,404)
  extra=(await run(['create'])).data.sandboxID
  const page=await run(['list','--limit','1'])
  assert.equal(page.data[0].sandboxID,extra)
  assert.equal((await run(['list','--limit','1','--next-token',page.nextToken])).data[0].sandboxID,sid)
  await run(['kill',extra])
  extra=null
  const exec=(cmd,exit=0)=>run(['exec',sid,'--','/bin/sh','-c',cmd],exit)
  const failed=await exec('echo out; echo err >&2; exit 17',17)
  assert.equal(failed.data.exitCode,17)
  assert.equal(failed.data.stdout,'out\n')
  assert.equal(failed.data.stderr,'err\n')
  assert.equal((await exec("printf '\\377'")).data.stdoutBase64,'/w==')
  const timed=await run(['exec',sid,'--timeout-ms','750','--','/bin/sleep','5'],124)
  assert.equal(timed.data.exitCode,124)
  // 读取超时后远端任务可继续。二次核对真实文件，确保没有把请求重放一遍。
  const interrupted=await run(['exec',sid,'--','/bin/sh','-c','sleep 2; printf x >> once'],124,{OPENSANDBOX_HTTP_TIMEOUT_SECS:'1'})
  assert.equal(interrupted.reason,'timeout')
  assert.ok(interrupted.requestID)
  assert.equal((await exec('sleep 2; cat once')).data.stdout,'x')
  const path='/home/user/数据 +#?.bin', payload=Buffer.from([0,255,1,2,10,128])
  writeFileSync(cwd+'/local',payload)
  chownSync(cwd+'/local',uid,uid)
  await run(['upload',sid,'local',path],0,tls)
  assert.equal((await run(['resize',sid,'--cpu','1.5','--memory-mb','512','--disk-mb','128'])).data.actual.cpuCount,1.5)
  await run(['renew',sid,'180'])
  const renewed=(await run(['info',sid])).data
  assert.ok(Math.abs(renewed.deadline-Date.now()/1000-180)<5)
  await run(['pause',sid])
  assert.equal((await run(['info',sid])).data.state,'paused')
  assert.equal((await run(['connect',sid])).data.state,'running')
  await run(['download',sid,path,'downloaded'])
  assert.deepEqual(readFileSync(cwd+'/downloaded'),payload)
  assert.equal(statSync(cwd+'/downloaded').uid,uid)
  assert.equal((await run(['download',sid,path,'downloaded'],1)).reason,'io')
  snap=(await run(['snapshot',sid,'cli-'+nonce])).data.id
  await run(['delete-snapshot',snap])
  snap=null
  await run(['kill',sid])
  assert.equal((await run(['info',sid],1)).status,404)
  sid=null
  console.log('PASS CLI · 双副本幂等、翻页、冲突与越权、分流输出、退出码 17/124、请求超时不重放、二进制传输、变配、续租、缩零、恢复、快照及释放')
  const demo=await run([],0,{},'quickstart')
  assert.equal(demo.count,'3')
  assert.ok(demo.requestID)
  assert.equal((await run(['info',demo.sandboxID],1)).status,404)
  console.log('PASS Rust 样例 · 上传、命令、暂停恢复、下载核对、清理回读')
} finally {
  server.close()
  if(extra)await run(['kill',extra])
  if(snap)await run(['delete-snapshot',snap])
  if(sid)await run(['kill',sid])
}
JS
