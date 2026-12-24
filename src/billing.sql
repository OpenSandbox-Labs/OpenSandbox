-- 会话墓碑一天后清理。保留模板和用途用于对账，明细不复制业务标签、环境变量或命令。
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS template text;
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS phase text;
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS rid text;
CREATE TABLE IF NOT EXISTS retained_usage (
 team text NOT NULL REFERENCES teams(id), kind text NOT NULL, resource text NOT NULL,
 sid text, template text, since float8 NOT NULL, until float8, bytes bigint NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS one_retained_span ON retained_usage(team,kind,resource) WHERE until IS NULL;
CREATE INDEX IF NOT EXISTS retained_by_team ON retained_usage(team,until);
CREATE TABLE IF NOT EXISTS spending_budgets (
 team text PRIMARY KEY REFERENCES teams(id), amount float8 NOT NULL, threshold int NOT NULL, revision bigint NOT NULL
);

-- 快照发布、卷变配确认和最终删除分散在 API、Worker 和故障恢复路径。
-- 用同一行事务记账，跳过 creating/resizing 的临时预留值和回滚后的相同容量。
CREATE OR REPLACE FUNCTION meter_object() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE capacity bigint;
BEGIN
 IF TG_OP='DELETE' THEN
   IF OLD.kind IN ('volume','snapshot') THEN
     UPDATE retained_usage SET until=greatest(since,extract(epoch FROM clock_timestamp())::float8)
       WHERE team=OLD.team AND kind=OLD.kind AND resource=OLD.id AND until IS NULL;
   END IF;
 ELSIF NEW.kind IN ('volume','snapshot') AND NEW.data->>'status'='ready' THEN
   capacity := CASE WHEN NEW.kind='volume' THEN (NEW.data->>'sizeMB')::bigint*1048576 ELSE (NEW.data->>'size')::bigint END;
   UPDATE retained_usage SET until=greatest(since,NEW.updated)
     WHERE team=NEW.team AND kind=NEW.kind AND resource=NEW.id AND until IS NULL AND bytes<>capacity;
   INSERT INTO retained_usage(team,kind,resource,sid,template,since,bytes)
     VALUES(NEW.team,NEW.kind,NEW.id,NEW.data->>'source',NEW.data->>'template',NEW.updated,capacity)
     ON CONFLICT DO NOTHING;
 END IF;
 RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER meter_object AFTER INSERT OR UPDATE OF data OR DELETE ON objects
 FOR EACH ROW EXECUTE FUNCTION meter_object();

-- 暂停时间与计算段使用同一状态机时钟。恢复失败、暂停时变配、重复恢复点检查都不能重复开段。
CREATE OR REPLACE FUNCTION meter_pause() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.state='paused' THEN
   INSERT INTO retained_usage(team,kind,resource,sid,template,since,bytes)
     VALUES(NEW.team,'paused',NEW.id,NEW.id,NEW.template,NEW.changed,(NEW.doc->>'size')::bigint)
     ON CONFLICT DO NOTHING;
 ELSE
   UPDATE retained_usage SET until=greatest(since,NEW.changed)
     WHERE team=NEW.team AND kind='paused' AND resource=NEW.id AND until IS NULL;
 END IF;
 RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER meter_pause AFTER UPDATE OF state ON sessions
 FOR EACH ROW WHEN (OLD.state<>NEW.state AND NEW.state IN ('paused','running','failed','deleted'))
 EXECUTE FUNCTION meter_pause();

-- 只从升级时刻纳入存量资源，不以当前容量倒推历史；重启其他副本不重复补录。
WITH cutover AS (
 INSERT INTO settings(name,data) VALUES('storageMeterSince',to_jsonb(extract(epoch FROM clock_timestamp())::float8))
 ON CONFLICT DO NOTHING RETURNING data::text::float8 AS ts
)
INSERT INTO retained_usage(team,kind,resource,sid,template,since,bytes)
 SELECT team,kind,id,data->>'source',data->>'template',cutover.ts,
 CASE WHEN kind='volume' THEN coalesce(data->>'priorMB',data->>'sizeMB')::bigint*1048576 ELSE (data->>'size')::bigint END
 FROM objects o CROSS JOIN cutover WHERE kind IN ('volume','snapshot') AND data->>'status' IN ('ready','resizing','deleting')
 AND (kind='volume' OR data->>'size' IS NOT NULL)
 UNION ALL
 SELECT team,'paused',id,id,template,cutover.ts,(doc->>'size')::bigint
 FROM sessions CROSS JOIN cutover WHERE state IN ('paused','resuming','deleting') AND (doc->>'metered')::float8=0 AND (doc->>'size')::bigint>0
 ON CONFLICT DO NOTHING;

-- 统一使用一版明示的示例单价重算所选区间，不产生支付记录。
CREATE OR REPLACE VIEW billing_prices AS
 SELECT 'sample-v1'::text version, 'CNY'::text currency, 0.08::float8 cpu, 0.02::float8 memory,
  0.001::float8 disk, 0.001::float8 paused, 0.001::float8 snapshot, 0.001::float8 volume;
CREATE OR REPLACE FUNCTION billing_phase(doc jsonb) RETURNS text LANGUAGE sql IMMUTABLE AS $$
 SELECT CASE WHEN nullif(doc->'cfg'->>'warm','') IS NOT NULL THEN 'warm'
             WHEN doc->'cfg'->>'trial'='true' THEN 'build' ELSE 'running' END
$$;
CREATE OR REPLACE VIEW billing_spans AS
 WITH spans AS (
  SELECT team,coalesce(phase,'legacy') kind,sid AS resource,sid,template,since,until,cpu,memory_mb,disk_mb,0::bigint AS bytes,rid
  FROM usage_intervals
  UNION ALL
  SELECT team,billing_phase(doc),id,id,template,(doc->>'metered')::float8,NULL,(doc#>>'{cfg,shape,cpuCount}')::float8,(doc#>>'{cfg,shape,memoryMB}')::bigint,disk_mb,0,NULL
  FROM sessions WHERE active AND (doc->>'metered')::float8>0
  UNION ALL
  SELECT team,kind,resource,sid,template,since,until,0,0,0,bytes,NULL FROM retained_usage
 )
 SELECT s.*,t.account,
  (s.cpu*p.cpu+s.memory_mb*p.memory/1024+s.disk_mb*p.disk/1024+
   s.bytes*(CASE s.kind WHEN 'paused' THEN p.paused WHEN 'snapshot' THEN p.snapshot WHEN 'volume' THEN p.volume ELSE 0 END)/1073741824) AS hourly
 FROM spans s JOIN teams t ON t.id=s.team CROSS JOIN billing_prices p;

-- 在结算时固定上限和池归属，历史无依据的区间留空，不回填当前规格。
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS scale_pool text;
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS ceiling_cpu float8;
ALTER TABLE usage_intervals ADD COLUMN IF NOT EXISTS ceiling_memory_mb bigint;
