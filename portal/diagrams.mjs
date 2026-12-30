import fs from 'node:fs'
// 统一使用 SVG 坐标绘制部署边界和跨层连线，双语图复用同一布局。
const ink = '#10213d',
  blue = '#2357d8',
  teal = '#00786e',
  violet = '#7052b5',
  grey = '#526681'
const icons = {
  api: 'M8 4 1 12l7 8M16 4l7 8-7 8M14 3l-4 18',
  lock: 'M6 10V7a6 6 0 0 1 12 0v3M4 10h16v12H4zM12 14v4',
  db: 'M3 6a9 4 0 1 0 18 0 9 4 0 1 0-18 0M3 6v12a9 4 0 0 0 18 0V6M3 12a9 4 0 0 0 18 0',
  stack: 'M1 7 12 2l11 5-11 5zM2 12l10 5 10-5M2 17l10 5 10-5',
  shield: 'M12 2 3 5v6q0 7 9 11 9-4 9-11V5zM8 12l3 3 5-6',
  box: 'M2 7 12 2l10 5v11l-10 5L2 18zM2 7l10 5 10-5M12 12v11',
  shell: 'M2 4h20v16H2zM6 9l3 3-3 3M12 15h5',
  node: 'M2 3h20v7H2zM2 14h20v7H2zM6 6h1M6 17h1',
  cpu: 'M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3M19 9h3m-3 6h3',
  route: 'M2 9h6v6H2zM16 2h6v6h-6zM16 16h6v6h-6zM8 12h4V5h4M12 12v7h4',
  pulse: 'M1 12h5l4-10 4 20 4-10h5',
  key: 'M14 10a6 6 0 1 1 2 2L7 21H2v-5zM18 6h.5',
  world: 'M2 12a10 10 0 1 0 20 0 10 10 0 1 0-20 0M2 12h20M12 2q-9 10 0 20 9-10 0-20',
  file: 'M5 2h9l5 5v15H5zM14 2v6h5M9 12h6M9 16h6',
}
export function diagram(kind, zh = false) {
  const lang = (s) => s.split('|')[zh ? 1 : 0] || s.split('|')[0]
  let svg = ''
  const rect = (x, y, w, h, fill, stroke = 'none', r = 10) =>
    (svg += `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${r}" fill="${fill}" stroke="${stroke}"/>`)
  const text = (x, y, s, size = 18, c = ink, weight = 600, anchor = 'start') =>
    (svg += `<text x="${x}" y="${y}" text-anchor="${anchor}" font-size="${size}" font-weight="${weight}" fill="${c}">${lang(s)}</text>`)
  const icon = (x, y, k, c) =>
    (svg += `<path transform="translate(${x} ${y})" d="${icons[k]}" fill="none" stroke="${c}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>`)
  const line = (d, c = blue, dash = false) =>
    (svg += `<path d="${d}" fill="none" stroke="${c}" stroke-width="2" stroke-linejoin="round" ${dash ? 'stroke-dasharray="5 4"' : ''} marker-end="url(#a${c.slice(1)})"/>`)
  function section(x, y, w, h, label, c) {
    const [bg, edge] =
      c === blue ? ['#edf3ff', '#b8ccf5'] : c === teal ? ['#e9f8f5', '#abdcd1'] : ['#f4f0ff', '#d5c8f3']
    rect(x, y, w, h, bg, edge, 15)
    rect(x + 17, y + 17, 4, 16, c, 'none', 2)
    text(x + 31, y + 31, label, 16, c, 700)
  }
  function card(x, y, w, title, sub, k, c = blue) {
    rect(x, y + 3, w, 68, '#162e5410')
    rect(x, y, w, 68, 'white', '#ccd7e8')
    icon(x + 14, y + 22, k, c)
    text(x + 50, y + 29, title, 18)
    text(x + 50, y + 50, sub, 15, grey, 450)
  }
  const label = (x, y, s, c = grey) => text(x, y, s, 15, c, 550, 'middle')
  const main = kind === 'overview'
  const height = main ? 692 : 488
  rect(0, 0, 900, height, '#fafcff', '#d8e1ed', 18)
  const titles = {
    overview: 'Runtime architecture|运行时架构',
    routing: 'Session routing|会话路由',
    isolation: 'Guest isolation|客体隔离',
    placement: 'Placement and ownership|调度与会话归属',
    checkpoint: 'Session persistence|会话状态持久化',
    network: 'Network boundaries|网络边界',
    credentials: 'Credential injection|出站凭证注入',
    recovery: 'Worker takeover|跨节点接管',
    scaling: 'Worker resource control|节点弹性控制',
    observability: 'Telemetry pipeline|可观测性链路',
    layers: 'Signed template images|签名模板镜像',
  }
  text(26, 39, titles[kind], 24)
  text(872, 37, 'OpenSandbox', 18, grey, 600, 'end')
  if (main) {
    section(
      24,
      65,
      550,
      200,
      'CONTROL PLANE    /    Rust API replicas|控制面    /    Rust API 多副本',
      blue,
    )
    section(612, 65, 264, 365, 'SHARED STATE|共享状态', violet)
    section(24, 310, 550, 357, 'WORKER|执行面', teal)
    text(548, 341, 'Linux host|Linux 宿主机', 16, teal, 600, 'end')
    card(42, 116, 239, 'E2B gateway|E2B 网关', 'SDK · HTTP · Connect', 'api')
    card(317, 116, 239, 'Admission|准入控制', 'Identity · Quotas|鉴权 · 配额', 'lock')
    line('M281 150H315')
    rect(42, 207, 514, 40, '#2453bc')
    text(
      299,
      233,
      'Scheduler    /    Placement + reservations|调度器    /    节点选择与容量预留',
      18,
      'white',
      600,
      'middle',
    )
    line('M437 184V205')
    card(630, 116, 228, 'Redis', 'One-time tickets|一次性票据', 'stack', violet)
    card(630, 205, 228, 'PostgreSQL', 'Session ownership|会话归属与预留', 'db', violet)
    card(630, 342, 228, 'S3 storage|S3 对象存储', 'Images · Checkpoints|镜像 · 检查点', 'box', violet)
    line('M556 150H628', violet, true)
    line('M556 227H628', violet)
    line('M160 247V359')
    label(226, 291, 'Worker RPC', blue)
    card(42, 361, 239, 'Worker agent|Worker 代理', 'Jobs · Heartbeat|作业 · 心跳', 'node', teal)
    card(317, 361, 239, 'Artifact cache|本地制品缓存', 'Digest verification|摘要校验', 'stack', teal)
    line('M281 395H315', teal)
    line('M630 386H558', violet)
    line('M258 361V300H594V253H628', violet, true)
    label(418, 286, 'Session state|会话状态', violet)
    section(612, 452, 264, 215, 'OBSERVABILITY|可观测性', blue)
    card(630, 500, 228, 'Prometheus', 'Exporter · Metrics|Exporter · 指标', 'pulse')
    card(630, 585, 228, 'Grafana', 'Dashboards|运行大盘', 'route')
    line('M744 568V583')
    line('M858 254H887V534H860', blue, true)
    rect(42, 456, 514, 191, 'white', '#acd8d1', 12)
    text(60, 486, 'gVisor   /   runsc · systrap', 19, teal)
    line('M160 429V454', teal)
    line('M436 429V454', teal)
    card(59, 503, 223, 'Guest processes|客体进程', 'Shell · Interpreter|命令 · 解释器', 'shell', teal)
    card(308, 503, 231, 'Work disk|工作盘', 'Private filesystem|实例私有文件系统', 'db', teal)
    rect(59, 591, 480, 39, '#0d7169')
    text(299, 617, 'Linux    /    cgroup v2 · PSI', 18, 'white', 600, 'middle')
  } else if (kind === 'isolation') {
    section(24, 66, 852, 394, 'LINUX HOST    /    Worker|Linux 宿主机    /    Worker', teal)
    card(44, 132, 230, 'Worker agent|节点代理', 'OCI configuration|OCI 配置', 'node', teal)
    card(44, 245, 230, 'Resource limits|资源限制', 'cgroup v2', 'cpu', teal)
    section(325, 112, 530, 225, 'gVisor    /    runsc', blue)
    card(344, 170, 228, 'Guest process|沙箱进程', 'Shell · Interpreter|命令 · 解释器', 'shell')
    card(608, 170, 228, 'Sentry', 'Userspace kernel|用户态内核', 'shield')
    rect(344, 265, 492, 48, '#2453bc')
    text(
      590,
      295,
      'systrap    /    System call interception|systrap    /    系统调用拦截',
      18,
      'white',
      600,
      'middle',
    )
    line('M274 166H323', teal)
    line('M274 279H323', teal, true)
    line('M458 238V263')
    line('M722 265V240')
    card(44, 372, 230, 'Host kernel|宿主机内核', 'Linux', 'cpu', teal)
    card(344, 372, 228, 'Work disk|工作盘', 'Private filesystem|实例私有文件系统', 'db', violet)
    card(608, 372, 228, 'Gofer', 'File access proxy|文件访问代理', 'file', violet)
    line('M836 205H864V406H838', violet)
    line('M608 406H574', violet)
    line('M160 313V370', teal)
  } else if (kind === 'scaling') {
    section(23, 66, 235, 394, 'HOST SIGNALS|本机信号', teal)
    section(297, 66, 327, 394, 'WORKER    /    Local policy|Worker    /    本地弹性策略', blue)
    section(664, 66, 212, 394, 'CGROUP V2|资源限制', violet)
    card(38, 134, 205, 'PSI', 'some avg10', 'pulse', teal)
    card(38, 254, 205, 'Utilization|利用率', 'CPU · Memory|CPU · 内存', 'cpu', teal)
    card(
      314,
      134,
      293,
      'Pressure burst|压力触发扩容',
      'Raise to reserved ceiling|升至对应资源的预留上限',
      'pulse',
    )
    card(
      314,
      254,
      293,
      'Utilization policy|利用率策略',
      'Hold time · Sample history|冷却时间 · 连续采样',
      'route',
    )
    rect(314, 356, 293, 49, '#2453bc')
    text(460, 386, 'Apply bounds|按配置上下限裁剪', 18, 'white', 600, 'middle')
    card(678, 134, 184, 'CPU', 'cpu.max', 'cpu', violet)
    card(678, 254, 184, 'Memory|内存', 'memory.max', 'stack', violet)
    line('M243 168H312', teal)
    line('M243 288H312', teal)
    line('M607 168H636V380H609')
    line('M459 322V354')
    line('M607 394H650V168H676', violet)
    line('M650 288H676', violet)
    line('M770 322V434H140V324', teal, true)
    rect(372, 422, 180, 24, '#fafcff')
    label(462, 439, 'Next sample|下一轮采样', teal)
  } else if (kind === 'layers') {
    // 两种模式只改变取包时机，共用签名清单和读时校验。
    section(22, 70, 258, 302, 'PUBLISHER|发布机', blue)
    section(321, 70, 258, 302, 'WORKER|执行节点', violet)
    section(620, 70, 258, 302, 'READ-ONLY ROOT|只读根文件系统', teal)
    card(35, 116, 232, 'Image input|镜像输入', 'Dockerfile · Hub · OCI', 'box')
    card(35, 200, 232, 'Index files|按文件索引', 'ComposeFS · EROFS', 'stack')
    card(35, 284, 232, 'Sign manifest|签名清单', 'Ed25519', 'key')
    line('M151 184V198')
    line('M151 268V282')
    line('M267 318H298V150H332')
    card(334, 116, 232, 'Verify manifest|清单验签', 'Scope · Digest|共享域 · 摘要', 'shield', violet)
    card(334, 200, 232, 'lazy · default|lazy · 默认', 'NBD · dm-clone', 'world', violet)
    card(334, 284, 232, 'local', 'Complete packs|完整内容包', 'db', violet)
    line('M450 184V192H313V318H332', violet)
    line('M313 234H332', violet)
    card(633, 116, 232, 'Verify blocks|按块校验', 'dm-verity', 'shield', teal)
    card(633, 200, 232, 'Resolve paths|解析路径', 'OverlayFS', 'file', teal)
    card(633, 284, 232, 'gVisor', 'OCI Runtime Bundle', 'shell', teal)
    line('M566 234H599V150H631', violet)
    line('M566 318H599V234', violet)
    line('M749 184V198', teal)
    line('M749 268V282', teal)
    rect(24, 392, 852, 76, '#edf2fa')
    rect(24, 392, 4, 76, blue, 'none', 2)
    text(46, 423, 'Templates in one scope can share file contents across paths and versions.|同一共享域的模板可跨路径、跨版本复用内容相同的文件。', 17)
    text(46, 449, 'Each sandbox writes to its own work disk. Mounted volumes remain separate.|每个沙箱写入自己的工作盘。挂载卷独立管理。', 16, grey, 450)
  } else {
    const specs = {
      routing: [
        'CLIENT|调用方',
        'API REPLICAS|API 副本',
        'STATE|共享状态',
        ['E2B SDK', 'Create · Connect|创建 · 连接', 'api'],
        ['Command|命令请求', 'Sandbox ID|沙箱 ID', 'shell'],
        ['Replica A|副本 A', 'Reserve capacity|预留容量', 'route'],
        ['Replica B|副本 B', 'Resolve owner|查询会话归属', 'route'],
        ['PostgreSQL', 'Owner · Session|归属节点 · 会话', 'db'],
        ['Worker RPC', 'Owner endpoint|归属节点地址', 'node'],
        'Commit the reservation before starting the guest.|先提交容量预留，再启动客体。',
        'A different API replica can route the next command to the same worker.|后续请求可经其他 API 副本路由到同一个 Worker。',
      ],
      placement: [
        'ADMISSION|调度输入',
        'SCHEDULER|调度器',
        'COMMIT|事务与派发',
        ['Workspace|工作区', 'Quota · Lease|配额 · 租期', 'lock'],
        ['Worker pool|节点池', 'Capacity · Affinity|容量 · 亲和性', 'node'],
        ['Request identity|请求标识', 'Key · Fingerprint|幂等键 · 请求指纹', 'key'],
        ['Placement|节点选择', 'Warm claim · Lock|预热认领 · 加锁', 'route'],
        ['PostgreSQL', 'Reservation · Owner|预留 · 会话归属', 'db'],
        ['Worker', 'Start after commit|提交后启动', 'cpu'],
        'A retry checks the saved fingerprint under the same key.|重试时用相同幂等键核对已保存的请求指纹。',
        'A matching retry reuses the reservation. A changed payload returns 409.|请求相同则复用原记录，内容变化则返回 409。',
      ],
      checkpoint: [
        'SESSION|会话',
        'WORKER|节点执行器',
        'STORAGE|状态存储',
        ['Pause|暂停', 'Idle · Explicit|空闲 · 主动暂停', 'cpu'],
        ['Reconnect|重新连接', 'Reserve capacity|重新申请容量', 'api'],
        ['Capture|采集状态', 'Disk · Optional RAM|工作盘 · 可选内存', 'stack'],
        ['Restore|恢复运行', 'Verify generation|校验检查点代次', 'shield'],
        ['Checkpoint|检查点', 'Sealed artifacts|加密制品', 'db'],
        ['Guest|客体', 'Resume · Restart|恢复进程 · 冷启动', 'shell'],
        'Full checkpoints preserve guest execution. Disk-only restores start new processes.|完整检查点保留客体执行状态，只盘恢复会创建新进程。',
        'Mounted volumes have a separate lifetime. External streams must reconnect.|挂载卷独立管理，外部流连接需要重新建立。',
      ],
      network: [
        'ENTRY|访问来源',
        'WORKER|节点边界',
        'TARGET|目标',
        ['Port client|端口客户端', 'Access token|访问令牌', 'api'],
        ['Guest|客体', 'Outbound request|出站请求', 'shell'],
        ['Port gateway|端口网关', 'Authorized bridge|授权桥接', 'route'],
        ['Egress proxy|出站代理', 'Destination policy|目标策略', 'shield'],
        ['Loopback|客体回环', 'Guest port|沙箱端口', 'node'],
        ['Upstream|上游服务', 'Pinned address|固定解析地址', 'world'],
        'Inbound authorization and outbound access use separate policies.|入站端口授权与出站访问策略相互独立。',
        'Transparent IPv4 uses host networking rules instead of the HTTP proxy path.|透明 IPv4 由宿主机网络规则管控，使用独立的数据路径。',
      ],
      credentials: [
        'POLICY|控制策略',
        'WORKER PROXY|宿主机代理',
        'DATA PATH|请求路径',
        ['Network ACL|出站访问控制', 'Host · Port|主机 · 端口', 'route'],
        ['Credential rule|凭证规则', 'Header · Token|请求头 · 令牌', 'key'],
        ['Validate|校验目标', 'Authority · Address|主机 · 解析地址', 'shield'],
        ['Transform|改写请求头', 'Replace · Inject|替换 · 注入', 'lock'],
        ['Guest request|沙箱请求', 'Placeholder|凭证占位符', 'shell'],
        ['HTTPS origin|HTTPS 上游', 'Authenticated call|带凭证的请求', 'world'],
        'Only the worker needs the real credential to construct the upstream request.|Worker 在沙箱外构造携带真实凭证的上游请求。',
        'An injection rule cannot grant network access. Avoid upstreams that echo headers.|注入规则不会放行网络，请避免使用会回显请求头的上游。',
      ],
      recovery: [
        'SOURCE|原节点',
        'DURABLE STATE|持久状态',
        'TAKEOVER|接管节点',
        ['Worker A', 'Last heartbeat|末次心跳', 'node'],
        ['Recovery point|恢复点', 'Disk · Guest state|工作盘 · 客体状态', 'stack'],
        ['PostgreSQL', 'Owner · Generation|归属 · 代次', 'db'],
        ['Object storage|对象存储', 'Encrypted blocks|加密数据块', 'box'],
        ['Scheduler|调度器', 'Fence old owner|隔离旧节点', 'route'],
        ['Worker B', 'Verify · Restore|校验 · 恢复', 'node'],
        'Recovery starts from a committed checkpoint.|接管从已提交的检查点开始。',
        'Uncaptured writes can be lost. Ambiguous commands are not replayed.|未纳入检查点的写入可能丢失，结果未知的命令不会被重放。',
      ],
      observability: [
        'POSTGRESQL',
        'EXPORTER',
        'MONITORING|监控系统',
        ['Requests|请求记录', 'Stage timings|阶段耗时', 'file'],
        ['Sessions|会话记录', 'State · Owner|状态 · 归属', 'db'],
        ['Latency|延迟分布', 'P95 by phase|各阶段 P95', 'pulse'],
        ['Capacity|容量统计', 'Count by state|按状态聚合', 'stack'],
        ['Prometheus', 'Scrape · Store|采集 · 存储', 'db'],
        ['Grafana', 'Query · Visualize|查询 · 展示', 'pulse'],
        'Stage percentiles do not add up to end-to-end latency.|各阶段的分位数不能相加得到端到端延迟。',
        'Use a single request ID to investigate a slow execution.|通过同一请求 ID 追踪慢请求的完整执行路径。',
      ],
    }
    const [l, m, r, a, b, c, d, e, f, cap, note] = specs[kind]
    const independent = ['network', 'checkpoint', 'credentials'].includes(kind)
    ;[l, m, r].forEach((name, i) => {
      const x = [22, 321, 620][i],
        color = [blue, violet, teal][i]
      section(x, 70, 258, 276, name, color)
      card(x + 13, 132, 232, ...[a, c, e][i], color)
      card(x + 13, 254, 232, ...[b, d, f][i], color)
    })
    const right = 'M566 166H631',
      down = 'M749 200V252'
    line('M267 166H332', blue)
    line('M267 288H332', blue, kind === 'credentials')
    if (kind === 'credentials') line('M633 166H568', teal)
    else line(right, violet)
    if (kind === 'observability') line('M566 288H598V166H631', violet)
    else if (kind === 'placement') line('M566 288H598V166H631', violet)
    else line('M566 288H631', violet)
    if (!independent && kind !== 'routing') line(down, teal)
    if (['placement', 'credentials'].includes(kind)) line('M450 200V252', violet)
    if (kind === 'routing' || kind === 'checkpoint') line('M678 200V227H518V252', teal, true)
    if (kind === 'recovery') line('M151 200V252', blue)
    rect(24, 392, 852, 76, '#edf2fa')
    rect(24, 392, 4, 76, blue, 'none', 2)
    text(46, 423, cap, 17)
    text(46, 449, note, 16, grey, 450)
  }
  const markers = [blue, teal, violet]
    .map(
      (c) =>
        `<marker id="a${c.slice(1)}" markerWidth="6" markerHeight="6" refX="5" refY="3" orient="auto"><path fill="${c}" d="M0 0L6 3 0 6Z"/></marker>`,
    )
    .join('')
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 900 ${height}" font-family="Inter, Arial, PingFang SC, Microsoft YaHei, sans-serif"><title>${lang(titles[kind])}</title><defs>${markers}</defs>${svg}</svg>\n`
}

for (const name of [
  'overview',
  'routing',
  'placement',
  'isolation',
  'checkpoint',
  'scaling',
  'network',
  'credentials',
  'recovery',
  'observability',
  'layers',
]) {
  for (const zh of [false, true]) {
    const file = new URL('../docs/diagrams/' + name + (zh ? '.zh-CN' : '') + '.svg', import.meta.url)
    const data = diagram(name, zh)
    if (process.argv.includes('--check')) {
      if (fs.readFileSync(file, 'utf8') !== data)
        throw Error('Run node portal/diagrams.mjs to refresh ' + file)
    } else fs.writeFileSync(file, data)
  }
}
