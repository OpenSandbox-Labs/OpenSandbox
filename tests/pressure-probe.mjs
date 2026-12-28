// 只为验收脚本新建的临时 cgroup 施加匿名内存压力。标准输入断开或超时后进程退出。
import {execFileSync} from 'node:child_process'
import {readFileSync,writeFileSync} from 'node:fs'
import {createInterface} from 'node:readline'
import {join} from 'node:path'
import assert from 'node:assert/strict'

const [ns,node,sid,state]=process.argv.slice(2)
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(node,/^node-[ab]$/)
assert.match(sid,/^rl-[a-f0-9]+$/)
const group='/sys/fs/cgroup/'+ns+'-'+node
const read=path=>readFileSync(path,'utf8').trim()
const high=Number(read(group+'/memory.high'))
assert.equal(high,1024**3)
assert.equal(Number(read(group+'/memory.max')),1536*1024**2)
const root=join(state,'runs',ns,'worker',node,'runsc')
const pages=[]
const current=()=>Number(read(group+'/memory.current'))
const stats=()=>{
  const list=JSON.parse(execFileSync('.cache/runsc',['--root='+root,'list','--format=json'],{encoding:'utf8',timeout:10000}))
  const running=!!list?.some(r=>r.id===sid&&r.status==='running')
  const bytes=name=>running?Number(read('/sys/fs/cgroup/'+sid+'/memory.'+name)):0
  const events=Object.fromEntries(read(group+'/memory.events').split('\n').map(l=>l.split(' ')).map(([k,v])=>[k,Number(v)]))
  return {running,events,bytes:bytes('current'),peak:bytes('peak')}
}
const timeout=setTimeout(()=>process.exit(2),180000)
for await(const op of createInterface({input:process.stdin})){
  timeout.refresh()
  if(op==='stats')console.log(JSON.stringify(stats()))
  else {
    assert.ok(['72','82','87','92','96'].includes(op))
    assert.ok(Number(read('/proc/meminfo').match(/^MemAvailable:\s+(\d+)/m)[1])>4*1024**2)
    if(!pages.length)writeFileSync(group+'/cgroup.procs',String(process.pid))
    const delta=Math.floor(high*Number(op)/100)-current()
    assert.ok(delta>0 && delta<high)
    pages.push(Buffer.alloc(delta,1))
    console.log(JSON.stringify({charged:current()}))
  }
}
clearTimeout(timeout)
