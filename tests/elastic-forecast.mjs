// 在 accept.sh 的隔离环境内，用独立管理接口验证水位、预测及未用预留的单位。
import {assert,client} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[0-9a-f]{12}$/)
const admin=await client('admin')
const pool=(await admin.ui('pools')).find(p=>p.id==='pool-local')
const {forecast,allocated,actual,capacity,threshold,onlineNodes}=pool
assert.ok(onlineNodes>0)
assert.equal(forecast.horizonSeconds,300)
let peak=0
for(const key of ['cpuCount','memoryMB','diskSizeMB','active']){
  assert.ok(forecast.projected[key]>=allocated[key])
  peak=Math.max(peak,forecast.projected[key]/capacity[key])
}
assert.equal(forecast.desiredWorkers,Math.max(1,Math.ceil(onlineNodes*peak/threshold)))
if(forecast.desiredWorkers>onlineNodes)assert.equal(forecast.action,'expand')
if(forecast.samples<10)assert.notEqual(forecast.action,'consolidate')
for(const [key,metric,unit] of [['cpuCount','cpuCount',1],['memoryMB','memoryBytes',1048576],['diskSizeMB','diskBytes',1048576]]){
  const value=actual?.[metric]
  assert.equal(forecast.unusedReservation[key],value==null?null:Math.max(0,allocated[key]-value/unit))
}
for(const key of ['cpu','memory','disk'])assert.ok(pool.effectiveOvercommit[key]>=1&&pool.effectiveOvercommit[key]<=pool.overcommit[key])
console.log('elastic forecast passed',forecast.action)
