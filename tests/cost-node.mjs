import { assert, until } from './runtime.mjs'

// 共享宿主的 PSI 有十秒均值。仅在测试开始前等心跳恢复，创建、扩容和 Fork 不重试。
export async function waitForHealthyNode(admin) {
  await until(async () => (await admin.ui('pools')).flatMap(p => p.nodes)
    .some(n => n.schedulable && n.health.memoryPressure.stage === 'normal'), '内存验收需要健康节点', 60)
}

// 只调整独占测试空间的并发槽位，不改变节点的 CPU、内存、磁盘和超卖配置。
export async function reserveSlots(admin, count) {
  const pools = await admin.ui('pools')
  const nodes = pools.flatMap(p => p.nodes)
  assert.equal(nodes.length, 1)
  const [node] = nodes
  assert.equal(node.id, process.env.OPENSANDBOX_NODE || 'node-local')
  assert.equal(pools.find(p => p.nodes.length).allocated.active, 0)
  if (node.remaining.active < count) {
    await admin.ui('nodes/' + node.id, {
      revision:node.revision, reason:'独立性能验收空间', limits:{active:count}
    }, 'PATCH')
  }
}
