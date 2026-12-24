// 用真实目录句柄延迟卸载，模拟实例退出后 gofer 清理晚于进程退出的窗口。
import { openSync, closeSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { assert, client } from './runtime.mjs'
const { OPENSANDBOX_STATE: state, OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_NODE: node } = process.env
assert.match(ns, /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client()
const {sandboxID} = await owner.api('/sandboxes', {templateID:'base',timeout:120})
const dir = join(state,'runs',ns,'worker',node || 'node-local',sandboxID,'hot')
let fd = openSync(dir,'r')
const timer = setTimeout(() => { closeSync(fd); fd = undefined }, 450)
try {
  await owner.remove(sandboxID)
  assert.equal(fd,undefined)
  assert.equal(existsSync(dir),false)
  console.log('PASS 短暂占用的实例挂载在单次删除请求内完成回收')
} finally {
  clearTimeout(timer)
  if (fd !== undefined) closeSync(fd)
  if (existsSync(dir)) await owner.remove(sandboxID)
  await owner.logout()
}
