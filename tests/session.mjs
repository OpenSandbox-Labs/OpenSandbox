// 无需大模型。固定输入的编程 Agent 用官方 E2B SDK 读写、执行、修补并验证同一会话。
import { Sandbox, CommandExitError } from '@e2b/code-interpreter'
import { randomUUID } from 'node:crypto'
import { createInterface } from 'node:readline/promises'
import { assert, sleep, client, timed, until, save } from './runtime.mjs'
const step=process.env.OPENSANDBOX_STEP==='1' && process.stdin.isTTY
const keyboard=step?createInterface({input:process.stdin,output:process.stdout}):null
const next=async()=>{if(keyboard)await keyboard.question('按回车继续  ')}
const runId=randomUUID()
const small={cpuCount:1,memoryMB:256,diskSizeMB:64}
const large={cpuCount:1.5,memoryMB:512,diskSizeMB:128}
const input=[31,14,-3]
const report={timeUTC:new Date().toISOString(),task:'退款应按负数入账',sdk:'@e2b/code-interpreter 2.8.3',samples:1}
const shape=s=>[s.cpuCount,s.memoryMB,s.diskSizeMB]
const describe=s=>s.cpuCount+' 核 / '+s.memoryMB+' MiB 内存 / '+s.diskSizeMB+' MiB 工作盘'
async function run(c) {
  const before=await c.quota()
  let sid
  try{
    const cfg={templateID:'code-interpreter-v1',metadata:{task:'退款对账',run:runId},timeout:300,idleSeconds:60,autoPause:true,autoResume:true,...small}
    const [newBox,createMs]=await timed(()=>c.api('/sandboxes',cfg,'POST',{'idempotency-key':runId}))
    sid=newBox.sandboxID
    assert.match(sid,/^rl-/)
    const path='/sandboxes/'+sid
    const inspect=()=>c.ui('sandboxes/'+sid)
    const box=await Sandbox.connect(sid,c.opts)
    const evaluate=async code=>{
      const result=await box.runCode(code,{language:'javascript'})
      assert.equal(result.error,undefined)
      return result.text
    }
    const start=await inspect()
    assert.deepEqual(shape(start.actual),shape(small))
    console.log('\n01  接入任务    '+sid+'  ·  创建 '+createMs+' ms')
    console.log('    规格        '+describe(start.actual))
    const source="const rows=require('./orders.json')\nconsole.log(rows.reduce((sum,x)=>sum+Math.abs(x),0))\n"
    await box.files.write('/home/user/orders.json',JSON.stringify(input))
    await box.files.write('/home/user/total.js',source)
    const test="node total.js > result.txt && cat result.txt && test \"$(cat result.txt)\" = 42"
    const failed=await box.commands.run(test).catch(e=>e)
    assert.ok(failed instanceof CommandExitError)
    assert.equal(failed.exitCode,1)
    assert.equal(failed.stdout.trim(),'48')
    assert.equal(await evaluate('const prior = 48; let rounds=1; prior'),'48')
    console.log('    复现缺陷    31 + 14 − 3 应等于 42，现有程序返回 48，测试退出码 1')
    await next()
    const [up,upMs]=await timed(()=>c.api(path+'/resources',{...large,expected:small},'PATCH'))
    assert.deepEqual(shape(up.actual),shape(large))
    assert.equal(await evaluate('prior'),'48')
    const [down,downMs]=await timed(()=>c.api(path+'/resources',{...small,expected:large},'PATCH'))
    assert.deepEqual(shape(down.actual),shape(small))
    assert.equal(down.generation,start.generation)
    console.log('\n02  在线变配    '+describe(up.actual)+'  ·  '+upMs+' ms')
    console.log('    缩回原规格  '+describe(down.actual)+'  ·  '+downMs+' ms，代次未变')
    await c.api(path,{idleSeconds:3},'PATCH')
    console.log('\n03  等待审核    空闲 3 秒后自动暂停，控制台查询不会唤醒实例')
    const [paused,idleMs]=await timed(()=>until(async()=>{
      const s=await inspect()
      return s.state==='paused'?s:null
    },'等待自动暂停'))
    assert.equal(paused.populated,false)
    assert.ok(paused.snapshotBytes>0)
    const released=await c.quota()
    const occupied=['cpuCount','memoryMB','active']
    for (const metric of occupied) assert.equal(released[metric],before[metric])
    console.log('    计算归零    cgroup 无进程，活动实例增量 0，保留 '+(paused.snapshotBytes/1048576).toFixed(1)+' MiB 检查点')
    await sleep(1100)
    await next()
    const still=await inspect()
    assert.equal(still.state,'paused')
    assert.equal(still.computeSeconds,paused.computeSeconds)
    console.log('    计量停止    两次查询均为 '+still.computeSeconds.toFixed(3)+' 计算秒')
    // 不调用显式 resume。使用原 SDK 对象发起下一轮代码请求，验证它能自动唤醒原会话。
    const [oldResult,wakeMs]=await timed(()=>evaluate('rounds+=1; prior+rounds'))
    assert.equal(oldResult,'50')
    const awake=await inspect()
    assert.equal(awake.populated,true)
    assert.equal(awake.sandboxID,sid)
    await c.api(path,{idleSeconds:60},'PATCH')
    const file='/home/user/total.js'
    const original=await box.files.read(file)
    assert.equal(original,source)
    console.log('\n04  第二轮任务  首次工具请求 '+wakeMs+' ms，原内存 48、轮次 2、源文件一致')
    await box.files.write(file,original.replace('Math.abs(x)','x'))
    const success=await box.commands.run(test)
    assert.equal(success.exitCode,0)
    assert.equal(success.stdout.trim(),'42')
    assert.equal((await box.files.read('/home/user/result.txt')).trim(),'42')
    console.log('    修复复测    去掉 Math.abs，结果 42，退出码 0，已取回 result.txt')
    Object.assign(report,{createMs,upMs,downMs,idleMs,wakeMs,small,large,snapshotBytes:paused.snapshotBytes,pausedSeconds:still.computeSeconds,computedDuringWait:0,exitCodes:[1,0],amounts:[48,42]})
    await next()
  } finally {
    if (sid) await c.remove(sid)
  }
  const after=await c.quota()
  assert.equal(after.sessions,before.sessions)
  assert.equal(after.active,before.active)
  report.remaining=after.sessions-before.sessions
  save('session',report)
  console.log('\nPASS 两轮退款对账、在线扩缩、自动缩零、按需唤醒、结果取回与配额归还')
}
try {
  const c=await client()
  try {await run(c)} finally {await c.logout()}
} catch(e) {
  console.error('FAIL '+(e.status||e.code||e.name)+' '+String(e.message).slice(0,180))
  process.exitCode=1
} finally {keyboard?.close()}
