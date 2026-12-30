// 同机第二个 Worker 只接收公钥。代理保留签名请求头，只统计本轮内容包的 Range 响应正文。
import {createServer,request} from 'node:http'
import {once} from 'node:events'
import {execFileSync,spawn} from 'node:child_process'
import {existsSync,mkdtempSync,readFileSync,rmSync} from 'node:fs'
import {join,resolve} from 'node:path'
import {assert,until} from './runtime.mjs'

export async function remote(admin,node,object){
  const e=process.env
  assert.match(e.COMPOSE_PROJECT_NAME,/^osciregistry[a-f0-9]+$/)
  const endpoint=new URL(e.OPENSANDBOX_ARTIFACT_ENDPOINT)
  assert.equal(endpoint.hostname,'127.0.0.1')
  assert.equal(endpoint.protocol,'http:')
  const lazy={...e,OPENSANDBOX_DISTRIBUTION_MODE:'lazy'}
  execFileSync('bash',['deploy/distribution.sh','check'],{env:lazy})
  const tmp=mkdtempSync(resolve('.cache/lazy-worker-')),state=join(tmp,'.state')
  const cache=join(state,'distribution')
  let bytes=0,invalid=0,worker,env
  const proxy=createServer((req,res)=>{
    const upstream=request(endpoint,{method:req.method,path:req.url,headers:req.headers},reply=>{
      if(req.url.includes('/oci/'))invalid++
      if(req.method==='GET' && req.url===object){
        if(!req.headers.range||reply.statusCode!==206)invalid++
        reply.on('data',chunk=>{bytes+=chunk.length})
      }
      res.writeHead(reply.statusCode,reply.headers)
      reply.pipe(res)
    })
    upstream.on('error',()=>res.destroy())
    req.pipe(upstream)
  })
  async function command(action,body={}){
    const {id}=await admin.ui('distribution/nodes/'+node,{action,...body})
    await until(async()=>{
      const row=(await admin.ui('distribution')).commands.find(c=>c.id===id)
      assert.notEqual(row?.status,'failed',action+' failed')
      return row?.status==='succeeded'
    },action,60)
  }
  async function close(){
    if(worker && worker.exitCode===null && !worker.signalCode){
      const done=once(worker,'exit')
      worker.kill('SIGTERM')
      await done
    }
    proxy.close()
    // 在线清理在磁盘压力下会保留引导镜像。停机后只用原测试节点身份拆除专属挂载和设备。
    if(worker)execFileSync('target/debug/opensandbox',['distribution','unmount-test'],{cwd:tmp,env,stdio:'inherit'})
    assert.ok(!readFileSync('/proc/self/mountinfo','utf8').includes(tmp+'/'),'临时 Worker 仍有挂载')
    rmSync(tmp,{recursive:true,force:true})
  }
  try{
    execFileSync('bash',['-ec','set -o pipefail; bash deploy/worker-pack.sh | tar -C "$1" -xz','--',tmp],
      {env:lazy})
    assert.ok(!existsSync(cache)&&!existsSync(join(state,'distribution.key')))
    assert.ok(!existsSync(join(tmp,'.cache/images'))&&!existsSync(join(tmp,'.cache/oci')))
    proxy.listen(0,'127.0.0.1')
    await once(proxy,'listening')
    env={...lazy,OPENSANDBOX_NODE:node,OPENSANDBOX_STATE:state,OPENSANDBOX_REMOTE_WORKER:'1',
      OPENSANDBOX_WORKER_PORT:String(Number(e.OPENSANDBOX_WORKER_PORT)+10),
      OPENSANDBOX_DISTRIBUTION_DIR:cache,
      OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:join(state,'distribution.pub'),
      OPENSANDBOX_ARTIFACT_ENDPOINT:'http://127.0.0.1:'+proxy.address().port}
    delete env.OPENSANDBOX_DISTRIBUTION_SIGNING_KEY
    delete env.OPENSANDBOX_CONFIG_DIR
    delete env.OPENSANDBOX_DRAGONFLY_PROXY
    worker=spawn('target/debug/opensandbox',['worker'],{cwd:tmp,env,stdio:'inherit'})
    await until(async()=>{
      assert.equal(worker.exitCode,null,'验签 Worker 启动失败')
      const nodes=(await admin.ui('pools')).flatMap(p=>p.nodes)
      return nodes.some(n=>n.id===node&&n.online&&n.schedulable)
    },'按需 Worker 注册',120)
    // 停止后台回填以区分首条命令触发的前台缺页。
    await command('stop')
    return {
      cache,close,
      async reset(scope,image){await command('clean',{scope,image});bytes=0},
      bytes(){assert.equal(invalid,0,'发现旧 OCI 请求或非 Range 回源');return bytes}
    }
  }catch(error){
    await close()
    throw error
  }
}
