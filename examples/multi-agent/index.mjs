import assert from 'node:assert/strict'
import { Sandbox } from 'e2b'
import { opts } from '../options.mjs'

const boxes = []
// 等待所有请求落地，避免一个创建失败时遗漏另一个已分配的沙箱。
async function parallel(tasks) {
  const results = await Promise.allSettled(tasks)
  for (const result of results) if (result.status === 'rejected') throw result.reason
}
try {
  await parallel(['alpha', 'beta'].map(async (name, i) => {
    const box = boxes[i] = await Sandbox.create('base', opts)
    await box.files.write('task.txt', name)
    await box.files.write(name, 'private')
  }))
  assert.notEqual(boxes[0].sandboxId, boxes[1].sandboxId)
  await parallel(boxes.map(async (box, i) => {
    assert.equal((await box.commands.run('cat task.txt')).stdout, i ? 'beta' : 'alpha')
    assert.equal(await box.files.exists(i ? 'alpha' : 'beta'), false)
  }))
  console.log('alpha and beta: isolated files')
} finally {
  await parallel(boxes.map(box => box.kill()))
}
