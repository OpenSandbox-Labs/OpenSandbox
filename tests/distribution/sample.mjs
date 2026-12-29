// 仅在隔离测试机以 root 调用。比较两个指定实例的文件页，输出汇总，绝不输出物理页号。
import {readFileSync,openSync,closeSync,readSync} from 'node:fs'
import assert from 'node:assert/strict'

const ids=process.argv.slice(2)
assert.equal(ids.length,2)
assert.notEqual(ids[0],ids[1])
function sample(id) {
  assert.match(id,/^[a-z0-9-]+$/)
  for (const pid of readFileSync('/sys/fs/cgroup/'+id+'/cgroup.procs','utf8').trim().split('\n')){
    const dir='/proc/'+pid
    let maps
    try{maps=readFileSync(dir+'/smaps','utf8')}catch(e){if(e.code==='ENOENT'||e.code==='ESRCH')continue;throw e}
    for(const part of maps.split(/\n(?=[a-f0-9]+-)/)){
      const header=part.split('\n')[0]
      const metrics=Object.fromEntries([...part.matchAll(/^(\w+):\s+(\d+) kB/gm)].map(m=>[m[1],Number(m[2])]))
      if(metrics.Rss!==16384 || metrics.Anonymous!==0 || !header.endsWith('/node'))continue
      assert.equal(metrics.KernelPageSize,4)
      const offset=parseInt(header.split('-')[0],16)/4096*8
      const fd=openSync(dir+'/pagemap','r'),data=Buffer.alloc(4096*8)
      try{assert.equal(readSync(fd,data,0,data.length,offset),data.length)}finally{closeSync(fd)}
      const pages=Array.from({length:4096},(_,i)=>{
        const entry=data.readBigUInt64LE(i*8)
        assert.equal(entry>>63n,1n)
        const page=entry&((1n<<55n)-1n)
        assert.ok(page>0n,'需在宿主机拥有 CAP_SYS_ADMIN')
        return page
      })
      return {pages,usage:{rss:metrics.Rss,pss:metrics.Pss,shared:metrics.Shared_Clean+metrics.Shared_Dirty,anonymous:metrics.Anonymous}}
    }
  }
  throw Error('未找到 16 MiB 的只读文件映射')
}
// 两个 OverlayFS 挂载的表观 inode 可能不同。逐页比较 MMU 映射，排除同一实例内重复映射导致的 PSS 误判。
const [a,b]=ids.map(sample)
const sharedPages=a.pages.filter((page,i)=>page===b.pages[i]).length
console.log(JSON.stringify({samples:[a.usage,b.usage],sharedPages}))
