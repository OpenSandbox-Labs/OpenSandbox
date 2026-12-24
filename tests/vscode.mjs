// 仅模拟 VS Code 事件接口。文件、PTY 和实例生命周期走真实 SDK 与服务。
import {Sandbox,FileNotFoundError} from 'e2b'
import {randomBytes} from 'node:crypto'
import {assert,client,until,save} from './runtime.mjs'
import remote from '../editors/vscode/remote.js'
class EventEmitter {
  event = fn => { this.fn = fn }
  fire = value => this.fn?.(value)
  dispose() {}
}
const v={EventEmitter, FileType:{Directory:2,File:1},FileChangeType:{Created:2,Changed:1,Deleted:3},
  FileSystemError:{FileExists:()=>Error('exists'),NoPermissions:()=>Error('denied'),FileNotFound:()=>Error('missing')}}
const me=await client()
const instance=await Sandbox.create('base',{...me.opts,timeoutMs:180000})
let term
try {
  const box=await Sandbox.connect(instance.sandboxId,me.opts)
  const fs=remote.provider(v,async()=>box,e=>e instanceof FileNotFoundError)
  const uri=name=>({authority:'test',path:'/home/user/vscode'+name})
  const dir=uri(''), src=uri('/abc'), dst=uri('/renamed')
  await fs.createDirectory(dir)
  const bytes=randomBytes(100).subarray(2,80)
  await fs.writeFile(src,bytes,{create:true,overwrite:false})
  await assert.rejects(fs.writeFile(src,bytes,{create:true,overwrite:false}),/exists/)
  assert.deepEqual(Buffer.from(await fs.readFile(src)),bytes)
  assert.equal((await fs.stat(src)).size,bytes.length)
  await fs.rename(src,dst,{overwrite:false})
  assert.deepEqual(await fs.readDirectory(dir),[['renamed',1]])
  await assert.rejects(fs.delete(dir,{recursive:false}),/denied/)
  await fs.writeFile(dst,Buffer.from('42'),{create:false,overwrite:true})
  term=remote.terminal(v,box)
  let output=''
  term.onDidWrite(data=>output+=data)
  term.open({columns:90,rows:24})
  term.setDimensions({columns:100,rows:26})
  term.handleInput('printf "remote=%s\\n" "$(cat /home/user/vscode/renamed)"\n')
  await until(()=>output.includes('remote=42'),'远程终端读取文件',45)
  await fs.delete(dst,{recursive:false})
  await fs.delete(dir,{recursive:false})
  save('vscode',{files:true,pty:true,vscodeHost:false})
} finally {
  term?.close()
  await me.remove(instance.sandboxId)
}
