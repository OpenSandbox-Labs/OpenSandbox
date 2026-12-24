-- 在已完成迁移的测试命名空间执行，结束后自动回滚。
BEGIN;
INSERT INTO events(ts,team,sid,template,action,state,ms,rid)
 VALUES(1,'shard-test','s','t','create','ok',1,'r'),(1,'control-test','s','t','create','ok',1,'r');
SELECT move_events('shard-test','start',16);
INSERT INTO events(ts,team,sid,template,action,state,ms,rid)
 VALUES(2,'shard-test','s','t','exec','ok',2,'r');
DO $$
BEGIN
 BEGIN
  PERFORM move_events('shard-test','switch');
  RAISE EXCEPTION 'missing rows accepted';
 EXCEPTION WHEN raise_exception THEN
  IF SQLERRM <> 'event shard mismatch' THEN RAISE; END IF;
 END;
END $$;
SELECT move_events('shard-test','copy');
SELECT move_events('shard-test','verify');
SELECT move_events('shard-test','switch');
DELETE FROM events WHERE team='shard-test' AND ts=1;
INSERT INTO events(ts,team,sid,template,action,state,ms,rid)
 VALUES(3,'shard-test','s','t','stop','ok',3,'r');
SELECT move_events('shard-test','rollback');
DO $$ BEGIN
 IF (SELECT count(*) FROM events WHERE team='shard-test')<>2 OR
    EXISTS(SELECT FROM event_rows WHERE team='shard-test' AND bucket<>event_bucket(team)) THEN
  RAISE EXCEPTION 'rollback failed';
 END IF;
END $$;
SELECT move_events('shard-test','start',17);
SELECT move_events('shard-test','copy');
SELECT move_events('shard-test','switch');
SELECT move_events('shard-test','finish');
DO $$ BEGIN
 IF (SELECT count(*) FROM event_rows_17 WHERE team='shard-test')<>2 OR
    (SELECT count(*) FROM events WHERE team='control-test')<>1 THEN
  RAISE EXCEPTION 'incorrect destination or collateral changes';
 END IF;
END $$;
ROLLBACK;
