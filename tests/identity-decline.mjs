// 回环 SMTP 只在内存中接收验证码，验证拒绝邀请后无法再使用旧链接。
import {assert,client,root,request} from './runtime.mjs'
import {createInterface} from 'node:readline'
import {createServer} from 'node:net'
import {randomBytes} from 'node:crypto'
import {once} from 'node:events'
const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_TEST_SMTP,/^[1-5][0-9]{4}$/)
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
  smtp.listen(Number(env.OPENSANDBOX_TEST_SMTP),'127.0.0.1')
  await once(smtp,'listening')
  await admin.ui('mailer',{email:'opensandbox@portal.test',appPassword:randomBytes(8).toString('hex')},'PUT')
  const owner=await client()
  const invite=await owner.ui('members',{email,role:'viewer'})
  const {challengeID}=await request('/console/login/code',{},{email})
  assert.ok(code)
  const {session}=await request('/console/login',{},{email,challengeID,code})
  const auth={'x-opensandbox-session':session}
  const me=()=>request('/console/me',auth)
  assert.ok((await me()).invitations.some(x=>x.id===invite.id))
  const path='/console/invitations/'+invite.id
  const response=await request(path,auth,{accept:false})
  assert.equal(response.accepted,false)
  assert.equal(response.team,'demo')
  assert.ok(!(await me()).invitations.some(x=>x.id===invite.id))
  await assert.rejects(request(path,auth,{accept:true}),e=>e.status===404)
  await assert.rejects(request('/console/me',{...auth,'x-opensandbox-team':'demo'}),e=>e.status===404)
  console.log('PASS 拒绝邀请后待办消失、旧邀请不可再接受且无团队访问权')
}finally{smtp.close()}
