// 从手册读取公共调用函数，使用一次性租户与回环 SMTP 验证。验证码仅留在内存。
import {assert,client,root} from './runtime.mjs'
import {spawn,execFileSync} from 'node:child_process'
import {readFileSync,mkdtempSync,writeFileSync,rmSync} from 'node:fs'
import {createInterface} from 'node:readline'
import {createServer} from 'node:net'
import {randomBytes} from 'node:crypto'
import {once} from 'node:events'
import {resolve} from 'node:path'
const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_TEST_SMTP,/^[1-5][0-9]{4}$/)
const dir='portal/manual-source/'
const examples=page=>[...readFileSync(dir+page+'.md','utf8').matchAll(/^```javascript\n([\s\S]*?)^```/gm)].map(m=>m[1])
const [helper]=examples('接口调用准备')
const workspace=examples('工作区')
const test=resolve(mkdtempSync('tests/.manual-api-'))
const admin=await client('admin')
const email='guide-'+randomBytes(6).toString('hex')+'@opensandbox.test'
let code
const smtp=createServer(socket=>{
  socket.setTimeout(15000,()=>socket.destroy())
  socket.on('error',()=>socket.destroy())
  socket.write('220 localhost ESMTP\r\n')
  let message
  createInterface({input:socket}).on('line',line=>{
    if(message){
      if(line!=='.'){message.push(line);return}
      const separator=message.indexOf('')
      const headers=message.slice(0,separator).join('\n')
      const body=message.slice(separator+1).join('\n')
      if(headers.match(/^To: (\S+)$/im)?.[1]===email){
        const content=/encoding: base64/i.test(headers)?Buffer.from(body,'base64').toString():body
        code=content.match(/^\d{6}$/m)?.[0]
      }
      message=null
    }else if(/^EHLO|^HELO/.test(line))return socket.write('250-localhost\r\n250 8BITMIME\r\n')
    else if(line==='QUIT')return socket.end('221 bye\r\n')
    else if(line==='DATA'){message=[];return socket.write('354 data\r\n')}
    socket.write('250 ok\r\n')
  })
})
try {
  for(const page of ['接口调用准备','工作区','实例','应用与用量','数据与网络','执行工具']){
    for(const snippet of examples(page))execFileSync(process.execPath,['--input-type=module','--check'],{input:snippet})
  }
  console.log('PASS API 示例语法')
  smtp.listen(Number(env.OPENSANDBOX_TEST_SMTP),'127.0.0.1')
  await once(smtp,'listening')
  await admin.ui('mailer',{email:'opensandbox@portal.test',appPassword:randomBytes(8).toString('hex')},'PUT')
  writeFileSync(test+'/opensandbox.mjs',helper)
  const team=workspace.find(s=>s.startsWith('const workspace ='))
  const quota=workspace.find(s=>s.startsWith('const {team}'))
  assert.ok(team&&quota)
  writeFileSync(test+'/test.mjs',`
    import {login,logout,opensandbox} from './opensandbox.mjs'
    import assert from 'node:assert/strict'
    await login()
    try {
      const profile=await opensandbox('/console/me')
      assert.equal(profile.access,'owner')
      ${team}
      assert.equal(renamed.name,'研发联调')
      assert.equal((await opensandbox('/console/me',{team:workspace.id})).team,workspace.id)
      ${quota}
      assert.ok(limit>0)
      ${workspace.find(s=>s.startsWith('const appKey ='))}
      const k=appKey
      assert.ok(k.secret)
      await opensandbox('/console/keys/'+k.id,{method:'PATCH',body:{enabled:false}})
      for(const path of ['keys','members','applications','templates','market','images','volumes','snapshots','events','requests','monitor','billing','rules','domains','sandboxes']){
        await opensandbox('/console/'+path)
      }
    } finally {await logout()}
    await assert.rejects(opensandbox('/console/me'),/login/)
  `)
  const child=spawn(process.execPath,['test.mjs'],{cwd:test,timeout:45000})
  let err=''
  child.stderr.on('data',data=>err+=data)
  child.stdout.setEncoding('utf8')
  child.stdout.on('data',s=>{
    if(s.includes('邮箱'))child.stdin.write(email+'\n')
    if(s.includes('验证码')&&code){child.stdin.end(code+'\n');code=null}
  })
  const [status]=await once(child,'close')
  if(status!==0)throw Error('手册 API 失败 '+(err.match(/(?:Error: |test.mjs:)\d+[^\n]{0,45}/g)||[]))
  console.log('PASS 回环邮箱登录、工作区创建切换、配额、密钥、15 项查询与注销')
} finally {
  smtp.close()
  await admin.logout()
  rmSync(test,{recursive:true,force:true})
}
