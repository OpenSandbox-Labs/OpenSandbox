// 只在全新的测试命名空间运行。两个管理员同时提交，只允许一个拿到明文。
import {assert,client,request} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const admin=await client('admin'),viewer=await client('viewer')
const input={email:'owner@example.org',title:'Initial workspace'}
const denied=status=>error=>error.status===status
assert.equal((await admin.ui('me')).setupRequired,true)
assert.equal((await viewer.ui('me')).setupRequired,false)
await assert.rejects(viewer.ui('setup',input),denied(403))
await assert.rejects(admin.ui('setup',{...input,email:'invalid'}),denied(400))
const results=await Promise.allSettled([admin.ui('setup',input),admin.ui('setup',{...input,email:'second@example.org'})])
assert.equal(results.filter(r=>r.status==='fulfilled').length,1)
assert.equal(results.find(r=>r.status==='rejected').reason.status,409)
const {apiKey,adminToken}=results.find(r=>r.status==='fulfilled').value
assert.ok(apiKey.startsWith('e2b_')&&adminToken.startsWith('ops_'))
await request('/sandboxes',{'x-api-key':apiKey})
await assert.rejects(request('/ops/login',{'x-admin-key':apiKey},{}),denied(401))
const {session}=await request('/ops/login',{'x-admin-key':adminToken},{})
const login={'x-opensandbox-session':session}
const me=await request('/admin/api/me',login)
assert.equal(me.role,'admin')
assert.equal(me.setupRequired,false)
await assert.rejects(admin.ui('setup',input),denied(409))
const accounts=await admin.ui('accounts')
assert.equal(accounts.filter(a=>a.title===input.title).length,1)
for(const secret of [adminToken,apiKey])assert.ok(!JSON.stringify([me,accounts]).includes(secret))
await request('/ops/login',login,undefined,'DELETE')
await Promise.all([admin.logout(),viewer.logout()])
console.log('PASS initial setup, concurrent creation, credential boundaries')
