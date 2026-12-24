// 官方 E2B SDK 按名称创建，运行中按阿里云追加协议挂载。受管卷不依赖外部云账号。
import {randomBytes} from 'node:crypto'
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,root} from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const owner=await client(),other=await client('other')
const suffix=randomBytes(6).toString('hex'),volumes=[]
const volume=async(user,name,readOnly=false)=>{
  const v=await user.ui('volumes',{name:name+'-'+suffix,sizeMB:16,readOnly})
  volumes.push([user,v.id])
  return v
}
const reject=(promise,status)=>assert.rejects(promise,e=>e.status===status)
let box
try {
  await reject(owner.ui('volumes',{name:'external-'+suffix,type:'oss'}),400)
  const seed=await volume(owner,'seed'),data=await volume(owner,'data')
  const ro=await volume(owner,'readonly',true),foreign=await volume(other,'foreign')
  const create=volumeMounts=>Sandbox.create({...owner.opts,timeoutMs:600000,volumeMounts})
  box=await create({'/mnt/seed':seed.name})
  await box.files.write('/mnt/seed/marker',suffix)
  const path='/sandboxes/'+box.sandboxId,route=path+'/fc-volume-mounts'
  const generation=(await owner.api(path)).generation
  const mount={name:data.name,path:'/mnt/live/data'}
  const append=(...namedVolumeMounts)=>owner.api(route,{namedVolumeMounts})
  await reject(append(),400)
  await reject(append({...mount,name:data.id}),404)
  await reject(append({...mount,path:'/mnt/live/../data'}),400)
  await reject(append(mount,{name:foreign.name,path:'/mnt/live/other'}),404)
  await reject(append(mount,{name:ro.name,path:mount.path}),400)
  for(const provider of ['oss','agenticfs','agenticbucket','juicefs']){
    for(const [url,body] of [
      ['/sandboxes',{metadata:{['fc.sandbox.storage.'+provider]:'{}'}}],
      [route,{namedVolumeMounts:[mount],inlineVolumeMounts:{[provider]:{}}}]
    ]){
      const fault=await owner.api(url,body,'POST',{},[400])
      assert.equal(fault.reason,'unsupported_volume_backend')
    }
  }
  assert.equal((await box.getInfo()).volumeMounts.length,1)
  const response=await fetch(root+route,{
    method:'POST',redirect:'error',signal:AbortSignal.timeout(240000),
    headers:{'x-api-key':owner.opts.apiKey,'content-type':'application/json'},
    body:JSON.stringify({namedVolumeMounts:[mount,{name:ro.name,path:'/mnt/live/readonly'}]})
  })
  assert.equal(response.status,204)
  assert.equal(await response.text(),'')
  await reject(append(mount),400)
  assert.equal((await owner.api(path)).generation,generation)
  assert.deepEqual((await box.getInfo()).volumeMounts.map(m=>m.path).sort(),
    ['/mnt/live/data','/mnt/live/readonly','/mnt/seed'])
  assert.equal(await box.files.read('/mnt/seed/marker'),suffix)
  await box.files.write('/mnt/live/data/marker',suffix)
  await assert.rejects(box.commands.run('touch /mnt/live/readonly/blocked'))
  await owner.remove(box.sandboxId)
  box=await create({'/mnt/reused':data.name})
  assert.equal(await box.files.read('/mnt/reused/marker'),suffix)
  console.log('PASS SDK 按卷名创建、批量追加 204、重复拒绝、只读与跨团队隔离、外部后端拒绝、跨实例读回')
} finally {
  if(box)await owner.remove(box.sandboxId)
  for(const [user,id] of volumes)await user.ui('volumes/'+id,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
