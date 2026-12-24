-- 源库管理员预建 postgres_fdw、SERVER 和应用角色 USER MAPPING，生产连接应校验 TLS。
-- psql -X -v ns=opensandbox -v bucket=16 -v server=event_pg2 -f deploy/shards/attach.sql
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout='5s';
SET LOCAL search_path TO :"ns";
SELECT format('event_rows_%s', :'bucket'::int) AS leaf \gset
SELECT set_config('opensandbox.new_bucket', :'bucket',true);
LOCK TABLE event_routes, event_rows IN ACCESS EXCLUSIVE MODE;
DO $$
DECLARE b int := current_setting('opensandbox.new_bucket')::int;
BEGIN
 IF b NOT BETWEEN 16 AND 31 OR EXISTS(SELECT FROM event_routes WHERE b IN (live,mirror))
    OR EXISTS(SELECT FROM event_rows WHERE bucket=b)
    OR NOT EXISTS(SELECT FROM pg_inherits i JOIN pg_class c ON i.inhrelid=c.oid
                  WHERE i.inhparent='event_rows'::regclass AND c.relkind='r'
                    AND c.relname=format('event_rows_%s',b))
 THEN RAISE EXCEPTION 'expected an unused local hotspot bucket'; END IF;
 -- PostgreSQL 不允许外部分区挂在唯一索引下。首次挂载改为每个叶表独立约束，
 -- 分区键包含在唯一键内，因此相同键仍只可能写入同一个叶表。
 IF EXISTS(SELECT FROM pg_constraint WHERE conrelid='event_rows'::regclass AND contype='p') THEN
  ALTER TABLE event_rows DROP CONSTRAINT event_rows_pkey;
  FOR i IN 0..31 LOOP
   IF i <> b THEN
    EXECUTE format('ALTER TABLE event_rows_%s ADD PRIMARY KEY(bucket,team,seq)',i);
   END IF;
  END LOOP;
 END IF;
END $$;
DROP TABLE :"leaf";
CREATE FOREIGN TABLE :"leaf" PARTITION OF event_rows FOR VALUES IN (:'bucket')
 SERVER :"server" OPTIONS (schema_name :'ns', table_name :'leaf');
-- 探测真实连接并拒绝复用非空目标。失败会连同本地索引变更一起撤销。
DO $$
DECLARE occupied boolean;
BEGIN
 EXECUTE format('SELECT EXISTS(SELECT FROM event_rows_%s)',current_setting('opensandbox.new_bucket')::int)
 INTO occupied;
 IF occupied THEN RAISE EXCEPTION 'destination must be empty'; END IF;
END $$;
COMMIT;
