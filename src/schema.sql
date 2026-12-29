-- 所有账号子资源使用复合外键。模板、卷、快照与密钥不能跨 Team 解引用。
CREATE TABLE IF NOT EXISTS settings (name text PRIMARY KEY, data jsonb NOT NULL);
CREATE TABLE IF NOT EXISTS accounts (
 id text PRIMARY KEY, login text UNIQUE NOT NULL, title text NOT NULL, password text,
 enabled boolean NOT NULL DEFAULT true, blocked boolean NOT NULL DEFAULT false,
 epoch integer NOT NULL DEFAULT 1, limits jsonb NOT NULL, created double precision NOT NULL
);
CREATE TABLE IF NOT EXISTS teams (
 id text PRIMARY KEY, account text NOT NULL REFERENCES accounts(id), name text NOT NULL,
 plan text NOT NULL, enabled boolean NOT NULL DEFAULT true, created double precision NOT NULL,
 UNIQUE(account,name), UNIQUE(account,id)
);
-- 仅保存工作区特有的上限；旧工作区与未配置的项目随账号额度实时变化。
ALTER TABLE teams ADD COLUMN IF NOT EXISTS quota jsonb NOT NULL DEFAULT '{}';
-- 账号是邮箱身份和个人工作区的配额主体。邀请只授权一个工作区，不授予整个租户。
CREATE TABLE IF NOT EXISTS workspace_members (
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id), email text NOT NULL,
 role text NOT NULL CHECK (role IN ('editor','viewer')), revision integer NOT NULL DEFAULT 1,
 created double precision NOT NULL, accepted double precision, UNIQUE(team,email)
);
ALTER TABLE workspace_members ADD COLUMN IF NOT EXISTS notified_at double precision;
CREATE INDEX IF NOT EXISTS workspace_invites ON workspace_members(email,team);
CREATE TABLE IF NOT EXISTS objects (
 id text PRIMARY KEY, account text NOT NULL, team text NOT NULL, kind text NOT NULL, name text NOT NULL,
 data jsonb NOT NULL, created double precision NOT NULL, updated double precision NOT NULL,
 FOREIGN KEY(account,team) REFERENCES teams(account,id), UNIQUE(team,kind,name)
);
-- 只有平台管理员能按工作区授权清单。节点导入完成前，租户看不到该产物。
CREATE TABLE IF NOT EXISTS oci_artifacts (
 team text NOT NULL REFERENCES teams(id) ON DELETE CASCADE, digest text NOT NULL,
 name text NOT NULL, node text, artifact jsonb, PRIMARY KEY(team,digest)
);
-- 完整版本归属不可复用的模板 ID。失败构建仅保留日志，不进入可运行版本目录。
CREATE TABLE IF NOT EXISTS template_versions (
 template text NOT NULL REFERENCES objects(id) ON DELETE CASCADE, build text NOT NULL,
 data jsonb NOT NULL, created float8 NOT NULL, PRIMARY KEY(template,build)
);
CREATE INDEX IF NOT EXISTS object_owner ON objects(account,kind);
CREATE UNIQUE INDEX IF NOT EXISTS key_digest ON objects((data->>'_digest')) WHERE kind='key';
CREATE UNIQUE INDEX IF NOT EXISTS domain_host ON objects(name) WHERE kind='domain';
CREATE TABLE IF NOT EXISTS applications (
 id text PRIMARY KEY, account text NOT NULL, team text NOT NULL, metric text NOT NULL, current_value float8 NOT NULL,
 target float8 NOT NULL, used float8 NOT NULL, reason text NOT NULL, status text NOT NULL DEFAULT 'pending',
 result float8, review text, reviewer text, created float8 NOT NULL, reviewed float8,
 FOREIGN KEY(account,team) REFERENCES teams(account,id)
);
CREATE UNIQUE INDEX IF NOT EXISTS quota_pending ON applications(account,metric) WHERE status='pending';
CREATE TABLE IF NOT EXISTS nodes (
 id text PRIMARY KEY, port int NOT NULL UNIQUE, instance text NOT NULL, image text NOT NULL,
 heartbeat float8 NOT NULL, mode text NOT NULL DEFAULT 'ready', limits jsonb NOT NULL,
 health jsonb NOT NULL DEFAULT '{}'
);
ALTER TABLE nodes ADD COLUMN IF NOT EXISTS storage_id text;
ALTER TABLE nodes ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 1;
CREATE TABLE IF NOT EXISTS sessions (
 id text PRIMARY KEY, account text NOT NULL, team text NOT NULL, node text NOT NULL REFERENCES nodes(id),
 state text NOT NULL, revision bigint NOT NULL DEFAULT 0, template text NOT NULL,
 cpu float8 NOT NULL, memory_mb bigint NOT NULL, disk_mb bigint NOT NULL,
 active boolean NOT NULL, doc jsonb NOT NULL, idem text, fingerprint text,
 created float8 NOT NULL, changed float8 NOT NULL, expires float8 NOT NULL DEFAULT 0,
 FOREIGN KEY(account,team) REFERENCES teams(account,id), UNIQUE(team,idem)
);
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS cancel_requested boolean NOT NULL DEFAULT false;
CREATE INDEX IF NOT EXISTS account_live ON sessions(account,active) WHERE state <> 'deleted';
CREATE INDEX IF NOT EXISTS page_sessions ON sessions(team,created DESC,id) WHERE state <> 'deleted';
CREATE INDEX IF NOT EXISTS node_sessions ON sessions(node,state,expires) WHERE state <> 'deleted';
-- 回执只存工单、边界计数和进度，不保存用户输入。独立于 24 小时实例墓碑保留，历史墓碑不补造回执。
CREATE TABLE IF NOT EXISTS deletion_receipts (
 sid text PRIMARY KEY, id text NOT NULL UNIQUE, team text NOT NULL, audience text NOT NULL,
 rid text NOT NULL, cause text NOT NULL, started float8 NOT NULL, due_at float8 NOT NULL,
 kept jsonb NOT NULL, phase text NOT NULL, attempts int NOT NULL DEFAULT 1,
 retry_at float8, fault text, completed float8
);
CREATE INDEX IF NOT EXISTS receipt_team ON deletion_receipts(team,started DESC);
CREATE INDEX IF NOT EXISTS receipt_expiry ON deletion_receipts(completed);
CREATE TABLE IF NOT EXISTS admissions(account text NOT NULL, ts float8 NOT NULL, cores float8 NOT NULL);
-- 存量记录在滚动窗口内仍计入账号，不能猜测归属工作区。
ALTER TABLE admissions ADD COLUMN IF NOT EXISTS team text REFERENCES teams(id);
-- 只给执行中的 CPU 扩容做临时标记，确认失败后可精确退回本次增量。
ALTER TABLE admissions ADD COLUMN IF NOT EXISTS resize_sid text;
CREATE INDEX IF NOT EXISTS rate_window ON admissions(account,ts);
CREATE TABLE IF NOT EXISTS audit (
 seq bigserial PRIMARY KEY, ts float8 NOT NULL, team text NOT NULL, actor text NOT NULL,
 action text NOT NULL, target text NOT NULL, detail text NOT NULL, rid text NOT NULL
);
CREATE INDEX IF NOT EXISTS audit_time ON audit(ts DESC);
CREATE TABLE IF NOT EXISTS requests (
 rid text PRIMARY KEY, ts float8 NOT NULL, team text NOT NULL, account text NOT NULL, sid text NOT NULL,
 route text NOT NULL, status int NOT NULL, ms int NOT NULL, reason text NOT NULL, api text NOT NULL
);
ALTER TABLE requests ADD COLUMN IF NOT EXISTS actor text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS trace jsonb NOT NULL DEFAULT '{}';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS outcome text NOT NULL DEFAULT 'unknown';
CREATE INDEX IF NOT EXISTS req_trace ON requests((trace->>'id'));
CREATE INDEX IF NOT EXISTS req_node ON requests((trace->'worker'->>'node'),ts DESC);
CREATE INDEX IF NOT EXISTS req_time ON requests(team,ts DESC);
CREATE INDEX IF NOT EXISTS req_global ON requests(ts DESC);
CREATE INDEX IF NOT EXISTS req_sid ON requests(sid,ts DESC) WHERE sid <> '';
CREATE TABLE IF NOT EXISTS samples (
 ts float8 NOT NULL, node text NOT NULL, team text NOT NULL, sid text NOT NULL, values_json jsonb NOT NULL
);
CREATE INDEX IF NOT EXISTS samples_by_time ON samples(team,ts DESC);
CREATE INDEX IF NOT EXISTS samples_by_sid ON samples(sid,ts DESC);
CREATE TABLE IF NOT EXISTS usage_intervals (
 team text NOT NULL, sid text NOT NULL, since float8 NOT NULL, until float8 NOT NULL,
 cpu float8 NOT NULL, memory_mb bigint NOT NULL, disk_mb bigint NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_by_team ON usage_intervals(team,until);
CREATE TABLE IF NOT EXISTS incidents (
 id text PRIMARY KEY, team text NOT NULL, sid text NOT NULL, reason text NOT NULL, severity text NOT NULL,
 message text NOT NULL, state text NOT NULL DEFAULT 'open', first_at float8 NOT NULL, last_at float8 NOT NULL,
 hits int NOT NULL DEFAULT 1, assignee text, muted_until float8, resolved_at float8, rid text NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS open_incident ON incidents(team,sid,reason) WHERE resolved_at IS NULL;
ALTER TABLE incidents ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 1;
ALTER TABLE incidents ADD COLUMN IF NOT EXISTS escalated_at float8;
CREATE TABLE IF NOT EXISTS oncall_delivery (
 incident text NOT NULL REFERENCES incidents(id) ON DELETE CASCADE, kind text NOT NULL,
 attempts integer NOT NULL DEFAULT 0, next_try float8 NOT NULL DEFAULT 0, delivered float8, status int,
 PRIMARY KEY(incident,kind)
);
CREATE INDEX IF NOT EXISTS incident_delivery_due ON oncall_delivery(next_try) WHERE delivered IS NULL;
CREATE INDEX IF NOT EXISTS audit_target ON audit(target,ts);
CREATE INDEX IF NOT EXISTS audit_rid ON audit(rid);
CREATE TABLE IF NOT EXISTS commands (
 id text PRIMARY KEY, sid text NOT NULL, actor text NOT NULL, action text NOT NULL, params jsonb NOT NULL,
 reason text NOT NULL, before_state jsonb NOT NULL, after_state jsonb, status text NOT NULL, rid text NOT NULL UNIQUE,
 created float8 NOT NULL, finished float8
);

CREATE TABLE IF NOT EXISTS pools (
 id text PRIMARY KEY, name text NOT NULL UNIQUE, kind text NOT NULL,
 config jsonb NOT NULL, credential bytea, mode text NOT NULL DEFAULT 'ready',
 accounts jsonb NOT NULL DEFAULT '[]', threshold float8 NOT NULL DEFAULT 0.8,
 probe jsonb NOT NULL DEFAULT '{}', checked float8 NOT NULL DEFAULT 0, created float8 NOT NULL
);
-- 比例独立于探测配置，节点重注册与后端探测均不得重置调度策略。
ALTER TABLE pools ADD COLUMN IF NOT EXISTS overcommit jsonb NOT NULL DEFAULT '{"cpu":1,"memory":1,"disk":1}'
 CHECK (overcommit ?& array['cpu','memory','disk'] AND overcommit - array['cpu','memory','disk'] = '{}'::jsonb
 AND jsonb_typeof(overcommit->'cpu')='number' AND (overcommit->>'cpu')::numeric BETWEEN 1 AND 16
 AND jsonb_typeof(overcommit->'memory')='number' AND (overcommit->>'memory')::numeric BETWEEN 1 AND 4
 AND jsonb_typeof(overcommit->'disk')='number' AND (overcommit->>'disk')::numeric BETWEEN 1 AND 4);
-- 内置池由持有节点租约的 Worker 确定执行后端，普通 API 或 Exporter 重启不得修改资源池归属。
INSERT INTO pools(id,name,kind,config,created) VALUES('pool-local','本机 gVisor','gvisor',
 '{}',extract(epoch FROM now())) ON CONFLICT DO NOTHING;
ALTER TABLE nodes ADD COLUMN IF NOT EXISTS pool text NOT NULL DEFAULT 'pool-local' REFERENCES pools(id);
CREATE INDEX IF NOT EXISTS pool_by_node ON nodes(pool);
-- 老池保留已配置的三项比例，新增策略逐字段填默认值。预留只扣目标容量，不创建第二个租户实例。
ALTER TABLE pools ADD COLUMN IF NOT EXISTS pressure_policy jsonb NOT NULL DEFAULT '{}';
CREATE TABLE IF NOT EXISTS pressure_reservations (
 sid text PRIMARY KEY, rid text NOT NULL, source text NOT NULL, target text NOT NULL,
 cpu float8 NOT NULL, memory_mb bigint NOT NULL, disk_mb bigint NOT NULL, expires float8 NOT NULL,
 CHECK (source <> target)
);
CREATE INDEX IF NOT EXISTS pressure_holds ON pressure_reservations(target,expires);
CREATE TABLE IF NOT EXISTS pressure_events (
 node text NOT NULL, ts float8 NOT NULL, sid text, action text NOT NULL, result text NOT NULL,
 reason text NOT NULL, target text, duration_ms bigint, reclaimed_bytes bigint
);
CREATE INDEX IF NOT EXISTS pressure_by_node ON pressure_events(node,ts DESC);
CREATE INDEX IF NOT EXISTS pressure_by_session ON pressure_events(sid,ts DESC) WHERE sid IS NOT NULL;
CREATE TABLE IF NOT EXISTS watermarks (
 ts float8 NOT NULL, pool text NOT NULL, allocated jsonb NOT NULL, capacity jsonb NOT NULL, actual jsonb NOT NULL
);
CREATE INDEX IF NOT EXISTS watermark_time ON watermarks(pool,ts DESC);
-- 短暂的幂等记录只保存子实例 ID 或业务错误，不存取数凭据或环境变量。
CREATE TABLE IF NOT EXISTS forks (
 team text NOT NULL REFERENCES teams(id), operation text NOT NULL, fingerprint text NOT NULL,
 ts float8 NOT NULL, outcomes jsonb, error jsonb, PRIMARY KEY(team,operation)
);
CREATE INDEX IF NOT EXISTS forks_time ON forks(ts);

-- 只保存分享票据与发起人凭据的摘要。撤销后保留到自然过期，原 SDK 签名不可重复登记。
-- 分享仅保存随机票据摘要。代次阻止暂停恢复后旧链接重新获得访问权。
CREATE TABLE IF NOT EXISTS port_grants (
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id), sid text NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 port int NOT NULL CHECK(port BETWEEN 1 AND 65535), principal text NOT NULL, issuer text NOT NULL,
 proof text NOT NULL, signature_hash text UNIQUE NOT NULL, expires float8 NOT NULL, generation bigint NOT NULL
);
CREATE INDEX IF NOT EXISTS port_grant_session ON port_grants(team,sid,port);
CREATE INDEX IF NOT EXISTS port_grant_expiry ON port_grants(expires);
CREATE TABLE IF NOT EXISTS file_links (
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id), sid text NOT NULL, issuer text NOT NULL,
 proof text NOT NULL, signature_hash text UNIQUE NOT NULL, path text NOT NULL, method text NOT NULL,
 username text NOT NULL, max_bytes int NOT NULL, expires float8 NOT NULL, revoked boolean NOT NULL DEFAULT false
);
CREATE INDEX IF NOT EXISTS file_link_session ON file_links(team,sid);
CREATE INDEX IF NOT EXISTS file_link_expiry ON file_links(expires);
-- 分段上传和显式导出共用有界存储。交付物独立于会话寿命，故不级联删除源实例。
CREATE TABLE IF NOT EXISTS file_blobs (
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id), sid text NOT NULL, creator text NOT NULL,
 kind text NOT NULL CHECK(kind IN ('upload','artifact')), path text NOT NULL, version text NOT NULL,
 size int NOT NULL CHECK(size BETWEEN 0 AND 8388608), sha256 text NOT NULL,
 data bytea NOT NULL CHECK(octet_length(data)<=size), created float8 NOT NULL, expires float8 NOT NULL
);
CREATE INDEX IF NOT EXISTS file_blob_team ON file_blobs(team,kind);
CREATE INDEX IF NOT EXISTS file_blob_session ON file_blobs(team,sid);
CREATE INDEX IF NOT EXISTS file_blob_expiry ON file_blobs(expires);

-- 接入任务独立于心跳，SSH 密码只交给安装进程，禁止写入任务和审计。
CREATE TABLE IF NOT EXISTS ssh_workers (
 node text PRIMARY KEY, host text NOT NULL, ssh_port int NOT NULL,
 pool text NOT NULL REFERENCES pools(id), port int UNIQUE NOT NULL,
 status text NOT NULL, message text NOT NULL, updated float8 NOT NULL,
 UNIQUE(host,ssh_port)
);

-- 撤销后保留身份记录，避免同名节点回退到旧的免签注册路径。
CREATE TABLE IF NOT EXISTS node_identities (
 node text PRIMARY KEY, public_key text NOT NULL UNIQUE, pool text NOT NULL,
 port int NOT NULL CHECK(port BETWEEN 1 AND 65535), revoked boolean NOT NULL DEFAULT false,
 last_ms bigint NOT NULL DEFAULT 0
);

-- 小型 OCI 应用层随发布入库。授权撤回后清除远端副本来源，已挂载的会话继续使用本机内容。
CREATE TABLE IF NOT EXISTS image_blobs(
 team text NOT NULL,digest text NOT NULL,artifact jsonb NOT NULL,
 archive bytea NOT NULL CHECK(octet_length(archive)<=67108872),PRIMARY KEY(team,digest),
 FOREIGN KEY(team,digest) REFERENCES oci_artifacts(team,digest) ON DELETE CASCADE
);
ALTER TABLE image_blobs ADD COLUMN IF NOT EXISTS archive_sha text;
CREATE TABLE IF NOT EXISTS image_cache_rules(
 template text PRIMARY KEY REFERENCES objects(id) ON DELETE CASCADE,
 mode text NOT NULL CHECK(mode IN ('all','replicas','smart','predict')), replicas int NOT NULL, pool text,
 revision text NOT NULL
);
-- 兼容已有策略，仅首次升级扩展模式约束。
DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_constraint WHERE conrelid='image_cache_rules'::regclass AND conname='image_cache_rules_mode_check' AND pg_get_constraintdef(oid) NOT LIKE '%predict%') THEN
 ALTER TABLE image_cache_rules DROP CONSTRAINT image_cache_rules_mode_check,
 ADD CONSTRAINT image_cache_rules_mode_check CHECK(mode IN ('all','replicas','smart','predict'));
 END IF;
END $$;
CREATE TABLE IF NOT EXISTS image_cache_entries(
 template text NOT NULL REFERENCES image_cache_rules(template) ON DELETE CASCADE,
 node text NOT NULL REFERENCES nodes(id) ON DELETE CASCADE, team text NOT NULL,
 build text NOT NULL, digest text, revision text NOT NULL, instance text NOT NULL,
 status text NOT NULL, duration_ms int NOT NULL, hit boolean NOT NULL, error text, touched float8 NOT NULL,
 PRIMARY KEY(template,node)
);
CREATE INDEX IF NOT EXISTS image_cache_node ON image_cache_entries(node,digest);
CREATE INDEX IF NOT EXISTS image_demand ON sessions(team,template,created DESC);
-- 仅在策略存在时计算目标。版本变更和节点扩缩自动重算，稳定散列避免多个模板挤在同一台主机。
CREATE OR REPLACE VIEW image_targets AS
WITH rules AS (
 SELECT r.*,o.team,o.account,o.data->>'build' AS build,o.data->>'_image' AS base,
 o.data->>'artifactDigest' AS digest,
 CASE r.mode WHEN 'all' THEN 2147483647 WHEN 'replicas' THEN r.replicas
 -- 预测下一分钟：当前窗口加上相对前一分钟的增长量，下降时不超前缩容。
 WHEN 'predict' THEN least(r.replicas,(SELECT recent + greatest(0,recent-previous) FROM (
 SELECT count(*) FILTER(WHERE s.created>extract(epoch FROM now())::float8-60) AS recent,
 count(*) FILTER(WHERE s.created<=extract(epoch FROM now())::float8-60) AS previous
 FROM sessions s WHERE s.team=o.team AND s.template=o.id
 AND s.created>extract(epoch FROM now())::float8-120 AND s.doc->'cfg'->>'build'=o.data->>'build'
 AND s.doc->'cfg'->>'warm' IS NULL AND s.doc->'cfg'->>'trial'='false') demand))
 ELSE
 least(r.replicas,(SELECT count(*) FROM sessions s WHERE s.team=o.team AND s.template=o.id
 AND s.created>extract(epoch FROM now())::float8-60 AND s.doc->'cfg'->>'build'=o.data->>'build'
 AND s.doc->'cfg'->>'warm' IS NULL AND s.doc->'cfg'->>'trial'='false')) END AS goal
 FROM image_cache_rules r JOIN objects o ON o.id=r.template
 JOIN teams t ON t.id=o.team JOIN accounts a ON a.id=o.account
 WHERE o.kind='template' AND o.data->>'status'='ready' AND t.enabled AND a.enabled AND NOT a.blocked
), ranked AS (
 SELECT r.*,n.id AS node,n.instance,
 n.heartbeat>extract(epoch FROM now())::float8-15 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
 AND n.mode='ready' AND p.mode='ready' AS online
 FROM rules r JOIN pools p ON (r.pool IS NULL OR p.id=r.pool) AND p.kind='gvisor'
 AND (p.accounts='[]'::jsonb OR p.accounts ? r.account) JOIN nodes n ON n.pool=p.id
)
SELECT ranked.*,online AND row_number() OVER (PARTITION BY template ORDER BY online DESC,
 md5(template||':'||node),node)<=goal AS wanted FROM ranked;

-- 对象存储继续遵守旧版本已设置的实例出站封禁，升级时不自动解封。
CREATE TABLE IF NOT EXISTS egress_blocks (
 sid text PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE, ts float8 NOT NULL
);

-- 存量租户沿用原配额，新维度按快照可恢复的逻辑容量计量。
UPDATE settings SET data=data||'{"snapshotMB":8192}'::jsonb WHERE name='quotas' AND NOT data ? 'snapshotMB';
UPDATE accounts SET limits=limits||'{"snapshotMB":8192}'::jsonb WHERE NOT limits ? 'snapshotMB';
UPDATE objects SET data=data||jsonb_build_object('sizeMB',(data->>'diskSizeMB')::int+
 CASE WHEN data->>'memory'='true' THEN (data->>'memoryMB')::int ELSE 0 END)
 WHERE kind='snapshot' AND NOT data ? 'sizeMB';

CREATE TABLE IF NOT EXISTS worker_scale_requests (
 pool text PRIMARY KEY REFERENCES pools(id) ON DELETE CASCADE, ts float8 NOT NULL
);
-- 仅保留最近一次扩缩请求的脱敏摘要，提供方回执不能代表节点已上线或释放。
ALTER TABLE worker_scale_requests ADD COLUMN IF NOT EXISTS operation jsonb;

-- 分发策略跟随资源池，操作意图跨 Worker 重启保留，缓存位置按实例失效。
ALTER TABLE pools ADD COLUMN IF NOT EXISTS distribution jsonb NOT NULL DEFAULT '{}';
ALTER TABLE nodes ADD COLUMN IF NOT EXISTS distribution_paused boolean NOT NULL DEFAULT false;
CREATE TABLE IF NOT EXISTS distribution_reports (
 node text PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE, instance text NOT NULL,
 zone text NOT NULL, updated float8 NOT NULL, effective jsonb NOT NULL, stats jsonb NOT NULL
);
-- 显式接入同区 WireGuard/Dragonfly 的两个健康节点才采用多节点默认值。
-- 管理员保存的策略始终优先；单机和未配置对等传输的节点不发起 P2P。
CREATE OR REPLACE VIEW distribution_policies AS
SELECT p.id AS pool, CASE WHEN p.distribution <> '{}'::jsonb THEN p.distribution
 WHEN EXISTS (SELECT 1 FROM nodes n JOIN distribution_reports r ON n.id=r.node AND n.instance=r.instance
 WHERE n.pool=p.id AND n.mode='ready' AND coalesce(r.stats->>'wgIp','')<>''
 -- 启用互传必须有两台独立且存活的节点，不能把旧心跳或重复注册算作可供下载的对端。
 AND n.heartbeat > extract(epoch FROM now())::float8-15
 AND r.updated > extract(epoch FROM now())::float8-15
 GROUP BY r.zone HAVING count(DISTINCT r.stats->>'wgIp')>=2)
 THEN '{"p2p":true,"uploads":true}'::jsonb ELSE '{}'::jsonb END AS policy
FROM pools p;
CREATE TABLE IF NOT EXISTS distribution_commands (
 id text PRIMARY KEY, node text NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
 action text NOT NULL, image text NOT NULL, scope text NOT NULL, created float8 NOT NULL,
 status text NOT NULL DEFAULT 'queued', owner text
);
CREATE INDEX IF NOT EXISTS distribution_pending ON distribution_commands(node,created)
 WHERE status IN ('queued','running');
-- 所有节点共享回源预算。令牌按数据库时钟补充，并发租约在进程异常退出后自动到期。
CREATE TABLE IF NOT EXISTS distribution_origin (
 singleton boolean PRIMARY KEY CHECK(singleton), available float8 NOT NULL, updated float8 NOT NULL
);
INSERT INTO distribution_origin VALUES(true,0,0) ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS distribution_leases (id text PRIMARY KEY, expires float8 NOT NULL);
