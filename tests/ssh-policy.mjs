// 仅在隔离环境运行，所有 POST 都限定在无法接入 SSH 的 Docker 探测池。
import { assert, client, request } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const path = '/admin/api/workers/ssh'
const admin = await client('admin')
let pool
try {
  const rows = await admin.ui('workers/ssh')
  for (const row of rows) {
    assert.deepEqual(Object.keys(row).sort(), ['ip','message','node','pool','port','status'])
  }
  for (const role of ['demo','viewer']) {
    const user = await client(role)
    try {
      for (const url of [path, path+'/'+(rows[0]?.node??'ssh-test')]) {
        await assert.rejects(request(url,user.login), e => [401,403].includes(e.status))
      }
    } finally { await user.logout() }
  }

  pool = (await admin.ui('pools',{kind:'docker',name:'SSH 策略验收'})).id
  assert.ok(pool && (await admin.ui('pools')).some(p=>p.id===pool && p.kind==='docker'))
  // 文档保留地址与虚构凭据。按错误内容验证拒绝原因，防止其它参数错误掩盖漏检。
  const body = {pool,ip:'192.0.2.42',port:22,username:'opensandbox-test',password:'invalid-test-only'}
  async function reject(fields, expected) {
    const result = await request(path,admin.login,{...body,...fields},'POST',[400])
    assert.match(result.message,expected)
  }
  for (const ip of ['localhost','127.0.0.1','169.254.169.254','100.100.100.200','224.0.0.1','255.255.255.255','0.0.0.0']) {
    await reject({ip},/IPv4/)
  }
  for (const port of [0,65536,1.5]) await reject({port},/端口/)
  for (const username of ['-root','bad user']) await reject({username},/用户名/)
  await reject({},/gVisor 资源池/)
  console.log('SSH 策略通过，权限 4 项，地址 7 项，端口 3 项，用户名 2 项，资源池 1 项，列表字段检查',rows.length,'条')
} finally {
  try {
    if (pool) await admin.ui('pools/'+pool,{reason:'SSH 策略验收结束'},'DELETE')
  } finally { await admin.logout() }
}
