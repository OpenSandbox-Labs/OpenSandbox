-- 工作区沿用 team 主键。0..15 为默认桶，16..31 留给热点工作区。
CREATE TABLE IF NOT EXISTS event_routes (
 team text PRIMARY KEY, live int NOT NULL CHECK(live BETWEEN 0 AND 31),
 mirror int CHECK(mirror BETWEEN 0 AND 31 AND mirror <> live),
 switched boolean NOT NULL DEFAULT false
);
CREATE OR REPLACE FUNCTION event_bucket(text) RETURNS int LANGUAGE sql IMMUTABLE STRICT
 AS $$ SELECT get_byte(decode(md5($1),'hex'),0) % 16 $$;

DO $$
BEGIN
 IF to_regclass('event_rows') IS NOT NULL THEN RETURN; END IF;
 CREATE TABLE event_rows (
  seq bigserial, ts float8 NOT NULL, team text NOT NULL, sid text NOT NULL,
  template text NOT NULL, action text NOT NULL, state text NOT NULL, ms int NOT NULL,
  rid text NOT NULL, detail text NOT NULL, bucket int NOT NULL,
  PRIMARY KEY(bucket,team,seq)
 ) PARTITION BY LIST(bucket);
 FOR i IN 0..31 LOOP
  EXECUTE format('CREATE TABLE event_rows_%s PARTITION OF event_rows FOR VALUES IN (%s)',i,i);
 END LOOP;
 CREATE INDEX ON event_rows(team,ts DESC);
 CREATE INDEX ON event_rows(rid) WHERE rid <> '';
 CREATE INDEX ON event_rows(sid,ts DESC);
 CREATE INDEX ON event_rows(ts);
 -- 旧库首次升级在启动事务内完成，失败时原表及序列一并回滚。
 IF to_regclass('events') IS NOT NULL THEN
  LOCK TABLE events IN ACCESS EXCLUSIVE MODE;
  INSERT INTO event_rows SELECT e.*,event_bucket(team) FROM events e;
  PERFORM setval('event_rows_seq_seq',greatest(1,(SELECT last_value FROM events_seq_seq),(SELECT max(seq) FROM events)));
  DROP TABLE events;
 END IF;
END $$;

CREATE OR REPLACE VIEW events AS
 SELECT e.seq,e.ts,e.team,e.sid,e.template,e.action,e.state,e.ms,e.rid,e.detail
 FROM event_rows e LEFT JOIN event_routes r USING(team)
 WHERE e.bucket=coalesce(r.live,event_bucket(e.team));
ALTER VIEW events ALTER COLUMN detail SET DEFAULT '';

CREATE OR REPLACE FUNCTION event_write() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 w text := CASE WHEN TG_OP='DELETE' THEN OLD.team ELSE NEW.team END;
 route event_routes;
BEGIN
 -- 共享锁允许同工作区并发追加。迁移持排他锁，避免路由切换与旧写入交叉。
 PERFORM pg_advisory_xact_lock_shared(7351,hashtext(w));
 SELECT * INTO route FROM event_routes WHERE team=w;
 IF TG_OP='DELETE' THEN
  DELETE FROM event_rows WHERE team=w AND seq=OLD.seq;
  RETURN OLD;
 END IF;
 NEW.seq := nextval('event_rows_seq_seq');
 INSERT INTO event_rows SELECT NEW.*,coalesce(route.live,event_bucket(w));
 IF route.mirror IS NOT NULL THEN
  INSERT INTO event_rows SELECT NEW.*,route.mirror;
 END IF;
 RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS route_event ON events;
CREATE TRIGGER route_event INSTEAD OF INSERT OR DELETE ON events
 FOR EACH ROW EXECUTE FUNCTION event_write();

-- 运维通过 SELECT move_events('工作区','start',16) 开启双写，随后 copy、verify、switch、finish。
-- switch 后继续双写，finish 前可 rollback。每步单独提交。
CREATE OR REPLACE FUNCTION move_events(w text, op text, dest int DEFAULT NULL)
 RETURNS void LANGUAGE plpgsql AS $$
DECLARE r event_routes;
BEGIN
 PERFORM pg_advisory_xact_lock(7351,hashtext(w));
 INSERT INTO event_routes(team,live) VALUES(w,event_bucket(w)) ON CONFLICT DO NOTHING;
 SELECT * INTO STRICT r FROM event_routes WHERE team=w;
 IF op='start' AND r.mirror IS NULL AND dest IS NOT NULL THEN
  UPDATE event_routes SET mirror=dest WHERE team=w;
  RETURN;
 END IF;
 IF r.mirror IS NULL THEN RAISE EXCEPTION 'no active migration'; END IF;
 IF op='copy' AND NOT r.switched THEN
  INSERT INTO event_rows
   SELECT seq,ts,team,sid,template,action,state,ms,rid,detail,r.mirror
   FROM event_rows src WHERE team=w AND bucket=r.live
    AND NOT EXISTS (SELECT FROM event_rows dst WHERE dst.team=w AND dst.bucket=r.mirror AND dst.seq=src.seq);
  RETURN;
 END IF;
 IF op IN ('verify','switch','finish') OR (op='rollback' AND r.switched) THEN
  -- 同时检测缺失、多余和内容错写，不能只比较条数。
  IF EXISTS (
   SELECT FROM (SELECT * FROM event_rows WHERE team=w AND bucket=r.live) a
   FULL JOIN (SELECT * FROM event_rows WHERE team=w AND bucket=r.mirror) b USING(seq)
   WHERE (to_jsonb(a)-'bucket') IS DISTINCT FROM (to_jsonb(b)-'bucket')
  ) THEN RAISE EXCEPTION 'event shard mismatch'; END IF;
 END IF;
 IF op='verify' THEN RETURN;
 ELSIF op='switch' AND NOT r.switched THEN
  UPDATE event_routes SET live=r.mirror,mirror=r.live,switched=true WHERE team=w;
 ELSIF op='rollback' OR (op='finish' AND r.switched) THEN
  IF op='rollback' AND r.switched THEN
   DELETE FROM event_rows WHERE team=w AND bucket=r.live;
   UPDATE event_routes SET live=r.mirror,mirror=NULL,switched=false WHERE team=w;
  ELSE
   DELETE FROM event_rows WHERE team=w AND bucket=r.mirror;
   UPDATE event_routes SET mirror=NULL,switched=false WHERE team=w;
  END IF;
 ELSE RAISE EXCEPTION 'invalid migration step'; END IF;
END $$;
