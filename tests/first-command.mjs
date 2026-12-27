import {client,assert} from './runtime.mjs'
const user=await client()
const create=(firstCommand,headers)=>user.api('/sandboxes',{templateID:'base',firstCommand},'POST',headers)
try {
  if ((process.env.OPENSANDBOX_EXECUTOR || 'local') === 'local' && process.env.OPENSANDBOX_COMMAND_PRECONNECT !== '0') {
    await (await import('./command-channel.mjs')).checkChannel(user)
  }
  for(const cmd of [null,{}, {cmd:'x',timeoutMs:0},{cmd:'x',timeoutMs:30001},{cmd:'x',args:['\0']}]){
    await assert.rejects(create(cmd),e=>e.status===400)
  }
  for(const prefer of ['respond-async','return=representation']){
    await assert.rejects(create({cmd:'true'},{prefer,'idempotency-key':'command'}),e=>e.status===400)
  }
  for(const [cmd,check] of [
    [{cmd:'/bin/echo',args:['$(id)']},r=>assert.equal(Buffer.from(r.stdout,'base64').toString(),'$(id)\n')],
    [{cmd:'/bin/sh',args:['-c','exit 17']},r=>assert.equal(r.exitCode,17)],
    [{cmd:'/bin/sleep',args:['5'],timeoutMs:100},r=>assert.equal(r.exitCause,'timeout')],
    [{cmd:'/missing-executable'},r=>assert.ok(r.error.code>=400)]
  ]){
    const box=await create(cmd)
    try {
      assert.ok(box.sandboxID && box.envdAccessToken)
      check(box.firstCommand)
    }finally{await user.remove(box.sandboxID)}
  }
  console.log('PASS 同步首命令、字面参数、退出状态、超时、失败后释放、拒绝重放')
} finally {await user.logout()}
