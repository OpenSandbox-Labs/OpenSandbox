CREATE TABLE IF NOT EXISTS template_jobs(
 id text PRIMARY KEY, team text NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
 name text NOT NULL, status text NOT NULL CHECK(status IN ('queued','building','ready','failed')),
 created float8 NOT NULL, started float8, payload jsonb, image text
);
CREATE INDEX IF NOT EXISTS template_jobs_team ON template_jobs(team,created DESC);
CREATE INDEX IF NOT EXISTS template_jobs_queue ON template_jobs(created) WHERE status='queued';
