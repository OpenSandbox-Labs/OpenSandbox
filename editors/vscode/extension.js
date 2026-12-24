const v = require('vscode')
const {randomUUID} = require('node:crypto')
const {Sandbox,FileNotFoundError} = require('e2b')
const {endpoint,provider,terminal} = require('./remote')

exports.activate = context => {
  const sessions = new Map(), terminals = new Map()
  const key = id => 'connection.' + id
  async function connect(id) {
    if (!sessions.has(id)) {
      const pending = (async () => {
        const saved = await context.secrets.get(key(id))
        if (!saved) throw v.FileSystemError.Unavailable('请使用 OpenSandbox: Connect to Sandbox 重新连接')
        const {sid,origin,apiKey} = JSON.parse(saved)
        return Sandbox.connect(sid,{apiKey,apiUrl:origin,sandboxUrl:origin})
      })()
      sessions.set(id,pending)
      pending.catch(()=>sessions.delete(id))
    }
    return sessions.get(id)
  }
  function current() {
    const uri = v.workspace.workspaceFolders?.find(f=>f.uri.scheme==='opensandbox')?.uri
    if (!uri) throw Error('请先打开 OpenSandbox 工作目录')
    return uri.authority
  }
  const fs = provider(v,connect,e=>e instanceof FileNotFoundError)
  const command = (name,fn) => v.commands.registerCommand('opensandbox.'+name,fn)
  context.subscriptions.push(fs,
    v.workspace.registerFileSystemProvider('opensandbox',fs,{isCaseSensitive:true}),
    context.secrets.onDidChange(({key:k})=>{
      if (!k.startsWith('connection.')) return
      const id = k.slice('connection.'.length)
      sessions.delete(id)
      for (const [t,owner] of terminals) if (owner === id) t.dispose()
    }),
    v.window.onDidCloseTerminal(t=>terminals.delete(t)),
    command('connect', async ()=>{
      const input = await v.window.showInputBox({prompt:'OpenSandbox API 地址',value:'http://127.0.0.1:18789'})
      if (!input) return
      const origin = endpoint(input)
      const sid = await v.window.showInputBox({prompt:'Sandbox ID'})
      if (!sid) return
      if (!/^[a-zA-Z0-9_-]+$/.test(sid)) throw Error('实例 ID 无效')
      const apiKey = await v.window.showInputBox({prompt:'API Key · '+origin,password:true,ignoreFocusOut:true})
      if (!apiKey) return
      // 虚拟目录 URI 只放随机连接编号，防止工作区文件覆盖连接地址或泄露凭据。
      const id = randomUUID()
      await context.secrets.store(key(id),JSON.stringify({origin,sid,apiKey}))
      try {
        await connect(id)
        await v.commands.executeCommand('vscode.openFolder',v.Uri.from({scheme:'opensandbox',authority:id,path:'/home/user'}),true)
      } catch {
        await context.secrets.delete(key(id))
        throw Error('连接失败，请核对服务地址、实例和 API Key')
      }
    }),
    command('terminal', async ()=>{
      const id = current()
      const box = await connect(id)
      const t = v.window.createTerminal({name:'OpenSandbox · '+box.sandboxId,pty:terminal(v,box)})
      terminals.set(t,id)
      context.subscriptions.push(t)
      t.show()
    }),
    command('disconnect', async ()=>{
      const id = current()
      if (!await v.workspace.saveAll()) return
      await context.secrets.delete(key(id))
      await v.commands.executeCommand('workbench.action.closeFolder')
    }))
}
