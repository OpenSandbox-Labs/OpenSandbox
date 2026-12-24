const { posix } = require('node:path')

function endpoint(input) {
  const url = new URL(input)
  // 凭据只发往用户输入的源，明文仅允许本机隧道。
  if (url.origin !== input.replace(/\/$/, '') ||
      !(url.protocol === 'https:' || (url.protocol === 'http:' && ['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname))))
    throw Error('需要 HTTPS 服务地址或本机 HTTP 地址')
  return url.origin
}

function pathOf(uri) {
  const p = uri.path
  if (!(p === '/home/user' || p.startsWith('/home/user/')) || posix.normalize(p) !== p || p.includes('\0'))
    throw Error('路径超出工作目录')
  return p
}

function provider(v, connect, missing) {
  const changes = new v.EventEmitter()
  const type = entry => ({file:v.FileType.File, dir:v.FileType.Directory, symlink:v.FileType.SymbolicLink})[entry.type] || v.FileType.Unknown
  const err = v.FileSystemError
  const files = async uri => (await connect(uri.authority)).files
  async function info(uri) {
    const f = await files(uri)
    try { return await f.getInfo(pathOf(uri)) }
    catch (e) { if (!missing(e)) throw e }
  }
  const emit = (uri, kind) => changes.fire([{uri, type:v.FileChangeType[kind]}])
  return {
    onDidChangeFile: changes.event,
    dispose: () => changes.dispose(),
    watch(uri, options) {
      let stopped = false, handle
      files(uri).then(f => f.watchDir(pathOf(uri), e => {
        if (!stopped) emit(v.Uri.joinPath(uri,e.name), ({create:'Created',delete:'Deleted'})[e.type] || 'Changed')
      }, {recursive:options.recursive})).then(h => {
        handle = h
        if (stopped) return h.stop()
      }).catch(() => {})
      return {dispose() { stopped = true; handle?.stop().catch(() => {}) }}
    },
    async stat(uri) {
      const entry = await info(uri)
      if (!entry) throw err.FileNotFound(uri)
      return {type:type(entry), size:entry.size, mtime:entry.modifiedTime?.getTime() ?? 0, ctime:0}
    },
    async readDirectory(uri) {
      return (await (await files(uri)).list(pathOf(uri))).map(e => [e.name,type(e)])
    },
    async readFile(uri) {
      try { return await (await files(uri)).read(pathOf(uri),{format:'bytes'}) }
      catch (e) { if (missing(e)) throw err.FileNotFound(uri); throw e }
    },
    async createDirectory(uri) {
      await (await files(uri)).makeDir(pathOf(uri))
      emit(uri,'Created')
    },
    async writeFile(uri, bytes, options) {
      const old = await info(uri)
      if (!old && !options.create) throw err.FileNotFound(uri)
      if (old && !options.overwrite) throw err.FileExists(uri)
      // Buffer 可能只占共享内存池的一段，上传必须限定到当前文件。
      await (await files(uri)).write(pathOf(uri), Uint8Array.from(bytes).buffer,{useOctetStream:true})
      emit(uri,old?'Changed':'Created')
    },
    async delete(uri, options) {
      const stat = await this.stat(uri)
      if (uri.path === '/home/user' || (!options.recursive && stat.type === v.FileType.Directory && (await this.readDirectory(uri)).length))
        throw err.NoPermissions(uri)
      await (await files(uri)).remove(pathOf(uri))
      emit(uri,'Deleted')
    },
    async rename(from,to,options) {
      if (from.authority !== to.authority || from.path === '/home/user' || to.path === '/home/user') throw err.NoPermissions(from)
      if (!options.overwrite && await info(to)) throw err.FileExists(to)
      await (await files(from)).rename(pathOf(from),pathOf(to))
      emit(from,'Deleted')
      emit(to,'Created')
    }
  }
}

function terminal(v, box) {
  const output = new v.EventEmitter(), end = new v.EventEmitter()
  const decoder = new TextDecoder()
  const size = d => ({cols:d?.columns || 80,rows:d?.rows || 24})
  let handle, closed = false, queue = Promise.resolve()
  function close() {
    if (closed) return
    closed = true
    if (handle) box.pty.kill(handle.pid).catch(()=>{})
    end.fire()
  }
  // 串行转发输入，避免逐键 HTTP 请求乱序。
  const send = fn => { queue = queue.then(() => !closed && fn(handle.pid)).catch(close) }
  return {
    onDidWrite:output.event, onDidClose:end.event,
    open(d) {
      queue = box.pty.create({...size(d),timeoutMs:0,onData:b=>output.fire(decoder.decode(b,{stream:true}))}).then(h=>{
        if (closed) return box.pty.kill(h.pid)
        handle = h
        h.wait().then(close,close)
      }).catch(close)
    },
    handleInput:s=>send(pid=>box.pty.sendInput(pid,new TextEncoder().encode(s))),
    setDimensions:d=>send(pid=>box.pty.resize(pid,size(d))),
    close
  }
}
module.exports = {endpoint,pathOf,provider,terminal}
