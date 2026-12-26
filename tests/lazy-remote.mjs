// 仅用于独立 MinIO 验收。每轮新建只读 FUSE 挂载，统计对象存储实际返回的镜像数据字节。
import {createServer,request} from 'node:http'
import {once} from 'node:events'
import {promisify} from "node:util"
import {execFile,execFileSync,spawn,spawnSync} from 'node:child_process'
import {mkdirSync,readFileSync} from 'node:fs'
import {assert,until} from './runtime.mjs'

export async function remote(dir,shared) {
  const e=process.env
  assert.match(e.COMPOSE_PROJECT_NAME,/^osciregistry[a-f0-9]+$/)
  const endpoint=new URL(e.OPENSANDBOX_ARTIFACT_ENDPOINT)
  assert.equal(endpoint.hostname,'127.0.0.1')
  const key=name=>readFileSync(e.OPENSANDBOX_STATE+'/'+name,'utf8').trim()
  const config={PATH:e.PATH,HOME:e.OPENSANDBOX_STATE,RCLONE_CONFIG:'/dev/null',
    RCLONE_CONFIG_TEST_TYPE:'s3',RCLONE_CONFIG_TEST_PROVIDER:'Minio',RCLONE_CONFIG_TEST_REGION:'us-east-1',
    RCLONE_CONFIG_TEST_ENDPOINT:endpoint.origin,RCLONE_CONFIG_TEST_NO_CHECK_BUCKET:'true',
    RCLONE_CONFIG_TEST_ACCESS_KEY_ID:key('artifact-access'),RCLONE_CONFIG_TEST_SECRET_ACCESS_KEY:key('artifact-secret')}
  const target='test:'+e.OPENSANDBOX_ARTIFACT_BUCKET+'/lazy'
  execFileSync('rclone',['copy',dir,target],{env:config,timeout:180000})
  mkdirSync(shared)
  let bytes=0,child
  const proxy=createServer((req,res)=>{
    const upstream=request(endpoint,{method:req.method,path:req.url,headers:req.headers},reply=>{
      res.writeHead(reply.statusCode,reply.headers)
      if(req.method==='GET'&&req.url.includes('/root.'))reply.on('data',chunk=>{bytes+=chunk.length})
      reply.pipe(res)
    })
    upstream.on('error',()=>res.destroy())
    req.pipe(upstream)
  })
  proxy.listen(0,'127.0.0.1')
  await once(proxy,'listening')
  config.RCLONE_CONFIG_TEST_ENDPOINT='http://127.0.0.1:'+proxy.address().port
  const mounted=()=>spawnSync('mountpoint',['-q',shared]).status===0
  async function stop(){
    if(!child)return
    if(mounted())await promisify(execFile)('umount',[shared])
    if(child.exitCode===null && !child.signalCode){child.kill();await once(child,'exit')}
    child=null
  }
  return {
    async reset(){
      await stop()
      bytes=0
      child=spawn('rclone',['mount',target,shared,'--read-only','--vfs-read-chunk-size','256K',
        '--vfs-read-chunk-size-limit','512K','--buffer-size','0'],{env:config,stdio:'inherit'})
      await until(()=>{assert.equal(child.exitCode,null);return mounted()},'只读对象存储挂载')
    },
    bytes:()=>bytes,
    async close(){proxy.close();await stop()}
  }
}
