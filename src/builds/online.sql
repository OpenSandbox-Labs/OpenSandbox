CREATE TABLE IF NOT EXISTS template_jobs(
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
 name text NOT NULL, status text NOT NULL CHECK(status IN ('queued','building','ready','failed')),
 created float8 NOT NULL, started float8, payload jsonb, image text
);
CREATE INDEX IF NOT EXISTS template_jobs_team ON template_jobs(team,created DESC);
CREATE INDEX IF NOT EXISTS template_jobs_queue ON template_jobs(created) WHERE status='queued';

-- 凭证密文与队列分离。任务只保存凭证 ID，每次从仓库拉取前重新核对工作区。
CREATE TABLE IF NOT EXISTS registry_credentials(
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
 name text NOT NULL, registry text NOT NULL, secret bytea NOT NULL, UNIQUE(team,name)
);
CREATE TABLE IF NOT EXISTS image_imports(
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
 actor text NOT NULL, issuer text, ip text NOT NULL, epoch integer NOT NULL,
 created float8 NOT NULL, started float8, next_check float8,
 spec jsonb NOT NULL, state jsonb NOT NULL, archive bytea
);
CREATE INDEX IF NOT EXISTS imports_by_team ON image_imports(team,created DESC);
CREATE INDEX IF NOT EXISTS imports_queue ON image_imports(created) WHERE state->>'status'='queued';
CREATE INDEX IF NOT EXISTS imports_watch ON image_imports(next_check) WHERE next_check IS NOT NULL;
