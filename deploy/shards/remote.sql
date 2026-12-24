-- 目标库。使用独立 schema 和受限表属主执行，禁止与其他控制面共用同一张表。
-- psql -X -v ns=opensandbox -v bucket=16 -f deploy/shards/remote.sql
\set ON_ERROR_STOP on
BEGIN;
SELECT 1 / ((:'bucket'::int BETWEEN 16 AND 31)::int);
SELECT format('event_rows_%s', :'bucket'::int) AS leaf \gset
CREATE SCHEMA IF NOT EXISTS :"ns";
CREATE TABLE :"ns".:"leaf" (
 seq bigint NOT NULL, ts float8 NOT NULL, team text NOT NULL, sid text NOT NULL,
 template text NOT NULL, action text NOT NULL, state text NOT NULL, ms int NOT NULL,
 rid text NOT NULL, detail text NOT NULL, bucket int NOT NULL CHECK(bucket=:'bucket'::int),
 PRIMARY KEY(bucket,team,seq)
);
CREATE INDEX ON :"ns".:"leaf"(team,ts DESC);
CREATE INDEX ON :"ns".:"leaf"(rid) WHERE rid <> '';
CREATE INDEX ON :"ns".:"leaf"(sid,ts DESC);
CREATE INDEX ON :"ns".:"leaf"(ts);
COMMIT;
