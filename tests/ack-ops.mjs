// 复用当前安装的短期登录。只读取运维快照，不创建或删除沙箱，也不打印集群与会话标识。
import {assert,client,request,sleep} from "./runtime.mjs"
const endpoint="/admin/api/ack"
const [admin,viewer,tenant]=await Promise.all([client("admin"),client("viewer"),client()])
const reject=promise=>assert.rejects(promise,e=>[401,403].includes(e.status))
const only=(row,keys)=>assert.ok(Object.keys(row).every(k=>keys.includes(k)),"返回了未授权字段")
const resources=pair=>{
  if(!pair)return
  only(pair,["cpu","memoryBytes"])
  for(const value of Object.values(pair))assert.ok(value==null||Number.isFinite(value)&&value>=0)
}
async function verify(){
  await reject(request(endpoint))
  await reject(request(endpoint,tenant.login))
  const [a,b]=await Promise.all([admin.ui("ack"),viewer.ui("ack")])
  assert.equal(a.enabled,b.enabled)
  // 对照调度与租户视图。登记的连接只能做只读探测，用户端不能收到命名空间或集群凭据。
  const [pools,{placement}]=await Promise.all([admin.ui("pools"),tenant.api("/capabilities")])
  const [member,operator,observer]=await Promise.all([tenant.ui("me"),admin.ui("me"),viewer.ui("me")])
  for(const user of [member,operator,observer])assert.equal(user.region,placement.requirements.region)
  only(member,["account","teams","team","email","invitations","access","actor","role","pools","region","vpaEnabled","autoscalingEngine"])
  assert.equal(member.vpaEnabled,!a.enabled||process.env.OPENSANDBOX_VPA==="1")
  assert.equal(member.autoscalingEngine,!a.enabled?"local-cgroup":member.vpaEnabled?"kubernetes-vpa":null)
  for(const pool of member.pools){
    only(pool,["id","name","mode","execution","available"])
    assert.equal(pool.execution,placement.pools.find(p=>p.poolID===pool.id).execution)
  }
  const builtin=pools.find(p=>p.id==="pool-local")
  assert.equal(builtin.kind,a.enabled?"kubernetes":"gvisor")
  assert.equal(builtin.execution,a.enabled?"kubernetes":"local")
  assert.equal(placement.requirements.backend,builtin.execution)
  assert.equal(placement.requirements.runtime,"gvisor")
  if(builtin.readyNodes)assert.equal(builtin.profile.backend,builtin.execution)
  for(const pool of placement.pools){
    only(pool,["poolID","name","discovery","connected","execution","admission","available","profile"])
    if(pool.discovery==="kubernetes"&&pool.poolID!=="pool-local"){
      assert.equal(pool.execution,"probe_only")
      assert.equal(pool.available,false)
    }
  }
  if(!a.enabled){
    assert.ok(process.env.OPENSANDBOX_EXECUTOR!=="kubernetes"&&!process.env.OPENSANDBOX_ACK_EXPECT_SESSION)
    assert.deepEqual(a,{enabled:false})
    console.log("PASS 本机后端未查询集群，未登录和租户访问均被拒绝")
    return
  }
  const check=data=>{
    only(data,["enabled","namespace","observedAt","cacheSeconds","sources","nodes","pods"])
    assert.ok(data.namespace===builtin.namespace&&!builtin.hasCredential)
    assert.ok(data.namespace===(process.env.OPENSANDBOX_K8S_NAMESPACE||"opensandbox-sandboxes"))
    assert.equal(data.cacheSeconds,10)
    assert.deepEqual(data.sources,{nodes:"ok",pods:"ok",nodeMetrics:"ok",podMetrics:"ok"})
    assert.ok(data.nodes.length>0&&Array.isArray(data.pods))
    for(const n of data.nodes){
      only(n,["name","ready","cordoned","dedicated","pressure","allocatable","usage","sampledAt"])
      assert.equal(typeof n.dedicated,"boolean")
      assert.ok(n.name&&n.allocatable.cpu>0&&n.allocatable.memoryBytes>0)
      resources(n.allocatable)
      resources(n.usage)
    }
    assert.ok(data.nodes.some(n=>n.usage?.cpu!=null&&n.usage?.memoryBytes!=null),"缺少有效节点采样")
    for(const pod of data.pods){
      only(pod,["name","node","phase","sessionId","sessionState","ready","terminating","createdAt","restarts","sampledAt","usage","requests","limits","generation","podGeneration","diagnosis","details"])
      assert.ok([null,"scheduling","image","container","oom"].includes(pod.diagnosis))
      only(pod.details,["scheduled","reason","containers"])
      assert.ok([null,"True","False","Unknown"].includes(pod.details.scheduled))
      assert.ok([null,"Unschedulable","SchedulerError","SchedulingGated"].includes(pod.details.reason))
      for(const c of pod.details.containers){
        only(c,["name","init","state","restarts","exit","previousExit"])
        assert.equal(typeof c.init,"boolean")
        assert.ok([null,"running","waiting","terminated"].includes(c.state))
        assert.ok(c.restarts===null||Number.isSafeInteger(c.restarts)&&c.restarts>=0)
        for(const e of [c.exit,c.previousExit])if(e!==null){
          only(e,["code","oom"])
          assert.ok(e.code===null||Number.isSafeInteger(e.code))
          assert.equal(typeof e.oom,"boolean")
        }
      }
      if(pod.diagnosis==="oom")assert.ok(pod.details.containers.some(c=>c.exit?.oom))
      if(pod.ready)assert.equal(pod.details.scheduled,"True")
      for(const field of ["generation","podGeneration","restarts"])
        assert.ok(pod[field]===null||Number.isSafeInteger(pod[field])&&pod[field]>=0)
      assert.ok(pod.name&&(!pod.sessionState||pod.sessionId))
      for(const kind of ["usage","requests","limits"])resources(pod[kind])
    }
  }
  check(a)
  check(b)
  // 缓存临界点首次读取可能跨过十秒边界，后续请求应命中最新一轮结果。
  const last=await viewer.ui("ack")
  assert.ok(a.observedAt===b.observedAt||last.observedAt===Math.max(a.observedAt,b.observedAt))
  await sleep(10200)
  const next=await admin.ui("ack")
  assert.ok(next.observedAt>last.observedAt)
  check(next)
  if(process.env.OPENSANDBOX_ACK_EXPECT_SESSION){
    assert.ok(next.pods.some(p=>p.sessionId===process.env.OPENSANDBOX_ACK_EXPECT_SESSION&&p.generation>0&&p.sessionState&&
      next.nodes.some(n=>n.name===p.node&&n.dedicated)),"未找到预期沙箱的代次、专用节点和当前会话")
  }
  console.log("PASS 管理员与只读席位、租户隔离、四项只读采集、缓存过期及字段白名单")
  console.log("节点",next.nodes.length,"沙箱专用",next.nodes.filter(n=>n.dedicated).length,
    "沙箱 Pod",next.pods.length,"已关联",next.pods.filter(p=>p.sessionState).length)
}
try{await verify()}finally{await Promise.all([admin.logout(),viewer.logout(),tenant.logout()])}
