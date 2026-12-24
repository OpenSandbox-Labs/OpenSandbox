// 在原生节点核对内核压力、突发保持期限和缩容后的硬限制，避免只检查控制面推荐值。
import { readFileSync } from 'node:fs'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, sleep, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const user=await client()
assert.equal((await user.ui('me')).autoscalingEngine,'local-cgroup')
const min={cpuCount:.25,memoryMB:512},max={cpuCount:2,memoryMB:1024}
const {sandboxID:sid}=await user.api('/sandboxes',{autoscaling:{min,max},diskSizeMB:64,timeout:300,idleSeconds:300},'POST')
const read=name=>readFileSync('/sys/fs/cgroup/'+sid+'/'+name,'utf8').trim()
const cpu=()=>Number(read('cpu.max').split(' ')[0])/100000
const report={min,max,passed:false}
try{
  report.memoryHigh=await until(()=>{
    const high=Number(read('memory.high'))
    return high>0&&high<=min.memoryMB*.9*1048576&&high
  },'memory.high')
  const box=await Sandbox.connect(sid,{...user.opts,timeoutMs:300000})
  const start=performance.now()
  const job=await box.commands.run('exec node -e "for(;;){}"',{background:true,timeoutMs:0})
  await job.disconnect()
  report.burst=await until(async()=>{
    const row=await user.ui('sandboxes/'+sid)
    assert.ok(cpu()<=max.cpuCount)
    return row.lastResize?.burstUntil&&row.cpuCount===max.cpuCount&&row.lastResize
  },'CPU PSI 快速扩容',30)
  report.delayMs=Math.round(performance.now()-start)
  report.pressure=read('cpu.pressure')
  assert.match(report.pressure,/some .*total=[1-9]/)
  assert.equal(cpu(),max.cpuCount)
  await box.commands.kill(job.pid)
  await until(async()=>{
    const current=cpu()
    assert.ok(current>=min.cpuCount&&current<=max.cpuCount)
    if(Date.now()/1000<report.burst.burstUntil-.5)assert.equal(current,max.cpuCount)
    if(current===min.cpuCount)return true
    await sleep(500)
  },'保持期结束后低负载缩容',100)
  assert.match(read('memory.events'),/^oom_kill 0$/m)
  report.passed=true
}finally{
  try{await user.remove(sid)}finally{save('pressure',report)}
}
console.log('PASS PSI Burst',report)
