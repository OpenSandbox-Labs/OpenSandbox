use crate::{catalog, domains, e2b, gateway::*, identity, model::*, observe, quota, resources};
use axum::response::Response;
use serde_json::{Value as V, json};

pub async fn dispatch(c: &Call, path: &[&str]) -> Result<Response> {
    let st = &c.st;
    let u = &c.user;
    if u.role != "tenant" {
        return Err(Fault::denied());
    }
    let value = match (c.method.as_str(), path) {
        ("GET", ["me"]) => identity::profile(st, u).await?,
        ("GET", ["members"]) => crate::workspace::members(c).await?,
        ("POST", ["members"]) => crate::workspace::invite(c).await?,
        ("POST", ["members", mid, "remind"]) => crate::workspace::remind(c, mid).await?,
        ("PATCH" | "DELETE", ["members", mid]) => crate::workspace::update(c, mid).await?,
        ("POST", ["invitations", mid]) => crate::workspace::respond(c, mid).await?,
        ("POST", ["teams"]) => identity::team(st, u, &c.body()?, None, &c.rid).await?,
        ("PATCH", ["teams", uid]) => identity::team(st, u, &c.body()?, Some(uid), &c.rid).await?,
        ("GET", ["quota"]) => quota::summary(st, &u.account).await?,
        ("GET", ["teams", team, "quota"]) => quota::team_summary(st, u, team).await?,
        ("PATCH", ["teams", team, "quota"]) => {
            quota::set_team(st, u, &u.account, team, &c.body()?, &c.rid).await?
        }
        ("GET", ["applications"]) => quota::applications(st, u, Some(&u.account)).await?,
        ("POST", ["applications"]) => quota::apply(st, u, &c.body()?, &c.rid).await?,
        ("POST", ["applications", uid, "withdraw"]) => {
            quota::decide(st, u, uid, &json!({}), &c.rid).await?
        }
        ("GET", ["market"]) => {
            let mut entries = catalog::builtins();
            if crate::builds::image::remote() && crate::desktop::discover(st, u).await?.is_none() {
                entries.retain(|t| t["id"] != "desktop");
            }
            for t in &mut entries {
                t["visibility"] = json!("official");
                crate::builds::runtime(t);
            }
            json!(entries)
        }
        ("GET", ["artifacts"]) => crate::oci::list(c).await?,
        ("GET", ["templates"]) => resources::list(c, "template").await?,
        ("POST", ["templates"]) => resources::build(c, None).await?,
        ("PATCH", ["templates", uid]) | ("POST", ["templates", uid, "build"]) => {
            resources::build(c, Some(uid)).await?
        }
        ("GET" | "POST", ["templates", "dockerfile"]) => crate::builds::online::api(c).await?,
        ("GET", ["templates", "community"]) => crate::builds::community(c).await?,
        ("POST" | "DELETE", ["templates", uid, mode @ ("community" | "canary")]) => {
            crate::builds::rollout(c, uid, *mode == "community").await?
        }
        ("GET", ["templates", uid, "versions"]) => crate::builds::versions(c, uid).await?,
        ("POST", ["templates", uid, "aliases"]) => crate::builds::point(c, uid, true, None).await?,
        ("DELETE", ["templates", uid, "aliases", tag]) => {
            crate::builds::point(c, uid, true, Some(tag)).await?
        }
        ("POST", ["templates", uid, "rollback"]) => {
            crate::builds::point(c, uid, false, None).await?
        }
        ("GET" | "POST" | "DELETE", ["templates", uid, "image-cache"]) => {
            crate::image_cache::manage(c, uid).await?
        }
        ("POST", ["templates", uid, "prewarm", "scale"]) => crate::prewarm::scale(c, uid).await?,
        ("GET" | "POST" | "DELETE", ["templates", uid, "prewarm"]) => {
            crate::prewarm::manage(c, uid).await?
        }
        ("GET", ["keys"]) => resources::list(c, "key").await?,
        ("POST", ["keys"]) => resources::save_key(c, None, false).await?,
        ("POST", ["sandboxes", sid, "debug-key"]) => resources::debug_key(c, sid).await?,
        ("PATCH", ["keys", uid]) => resources::save_key(c, Some(uid), false).await?,
        ("POST", ["keys", uid, "reset"]) => resources::save_key(c, Some(uid), true).await?,
        ("GET", ["secrets"]) => resources::list(c, "secret").await?,
        (_, ["s3", tail @ ..]) => crate::s3::manage(c, tail).await?,
        ("POST", ["secrets"]) => resources::secret(c).await?,
        ("GET", ["snapshots"]) => resources::list(c, "snapshot").await?,
        ("GET", ["domains"]) => resources::list(c, "domain").await?,
        ("POST", ["domains"]) => domains::bind(c).await?,
        ("PATCH", ["domains", uid]) => domains::replace(c, uid).await?,
        ("GET", ["volumes"]) => resources::list(c, "volume").await?,
        ("POST", ["volumes"]) => resources::volume(c).await?,
        ("GET", ["volumes", uid]) => {
            let v = st.item(&u.team, "volume", uid).await?;
            c.job(v["id"].as_str().unwrap(), "inspect_volume", V::Null)
                .on_node(st, v["node"].as_str().unwrap())
                .await?
        }
        ("PATCH", ["volumes", uid, "access"]) => resources::volume_access(c, uid).await?,
        ("PATCH", ["volumes", uid]) => {
            let v = st.item(&u.team, "volume", uid).await?;
            let out = c
                .job(v["id"].as_str().unwrap(), "resize_volume", c.body()?)
                .on_node(st, v["node"].as_str().unwrap())
                .await?;
            st.audit(
                u,
                "volume.resize",
                uid,
                &format!("{} → {} MiB", v["sizeMB"], out["sizeMB"]),
                &c.rid,
            )
            .await?;
            out
        }
        (
            "DELETE",
            [
                what @ ("templates" | "keys" | "snapshots" | "secrets" | "volumes" | "domains"
                | "rules"),
                uid,
            ],
        ) => {
            resources::delete(c, what.trim_end_matches('s'), uid).await?;
            if *what == "rules" {
                sqlx::query("UPDATE incidents SET state='resolved',resolved_at=$1 WHERE reason=$2 AND team=$3 AND resolved_at IS NULL")
                    .bind(now()).bind(uid).bind(&u.team).execute(&st.db).await?;
            }
            return Ok(empty());
        }
        (_, ["runtime-logs"]) => crate::runtime_logs::manage(c).await?,
        ("GET", ["monitor"]) => observe::monitor(c).await?,
        ("GET", ["billing"]) => crate::billing::report(c).await?,
        ("PUT", ["billing", "budget"]) => crate::billing::budget(c).await?,
        ("GET", [kind @ ("events" | "requests" | "incidents" | "audit")]) => {
            observe::history(c, kind).await?
        }
        ("GET", ["rules"]) => resources::list(c, "rule").await?,
        ("POST", ["rules"]) => observe::rule(c).await?,
        ("POST", ["incidents", uid]) => observe::acknowledge(c, uid).await?,
        ("GET", ["sandboxes"]) => instances(c).await?,
        ("GET", ["sandboxes", sid, "network"]) => {
            crate::outbound::meter::diagnostics(st, u, sid).await?
        }
        ("GET", ["governance"]) => crate::governance::report(c).await?,
        ("GET", ["sandboxes", sid]) => c.job(sid, "inspect", V::Null).route(st).await?,
        ("POST", ["sandboxes", sid, "tool"]) => tool(c, sid).await?,
        ("GET", ["images"]) => images(c).await?,
        _ => return Err(Fault::absent()),
    };
    Ok(ok(value))
}

pub async fn instances(c: &Call) -> Result<V> {
    let owner = observe::team(c);
    let rows:Vec<(V,Option<V>,i64)>=sqlx::query_as("SELECT s.doc,
        (SELECT values_json FROM samples a WHERE a.sid=s.id AND ts>$2 ORDER BY ts DESC LIMIT 1),
        (SELECT count(*) FROM objects o WHERE o.team=s.team AND o.kind='snapshot' AND data->>'source'=s.id)
        FROM sessions s WHERE s.state<>'deleted' AND ($1::text IS NULL OR s.team=$1)
        AND ($1::text IS NULL OR s.doc->'cfg'->>'warm' IS NULL)
        AND ($5 OR coalesce(s.doc->'cfg'->>'exclusive','') IN ('',$4))
        AND ($3='' OR s.account=$3 OR s.id=$3 OR s.team=$3 OR s.node=$3 OR s.template=$3 OR s.doc->'cfg'->>'pool'=$3)
        ORDER BY s.created DESC LIMIT 1000")
        .bind(owner).bind(now()-16.).bind(c.q("q")).bind(c.user.subject()).bind(c.user.admin()).fetch_all(&c.st.db).await?;
    let mut list = vec![];
    for (doc, stats, count) in rows {
        let s: Session = serde_json::from_value(doc)?;
        let mut row = s.detail(c.user.admin());
        if s.state == "running" {
            row["actual"] = stats.unwrap_or(V::Null);
        }
        row["snapshotCount"] = json!(count);
        list.push(row)
    }
    Ok(json!(list))
}

async fn tool(c: &Call, sid: &str) -> Result<V> {
    let b = c.body()?;
    let task = match b["type"].as_str() {
        Some("python" | "javascript") => {
            e2b::cell(&json!({"code":b["code"],"language":b["type"],"seconds":15}))?
        }
        Some("shell" | "background") => {
            let mut job = e2b::command(
                &json!({"cmd":"/bin/bash","args":["-c",b["code"]]}),
                false,
                15.,
            )?;
            if b["type"] == "shell" {
                job["op"] = json!("command");
            }
            job
        }
        Some("terminal") => {
            let cwd = b["cwd"].as_str().unwrap_or("/home/user");
            if !(cwd == "/home/user" || cwd.starts_with("/home/user/") || cwd.starts_with("/mnt/"))
                || cwd.split('/').any(|part| part == "..")
            {
                return Err(Fault::denied());
            }
            json!({"op":"spawn","argv":["/bin/bash","-i"],"env":{"TERM":"xterm-256color"},
            "cwd":cwd,"stdin":true,"pty":{"rows":int(&b["rows"],24,1,1000)?,"cols":int(&b["cols"],80,1,1000)?}})
        }
        Some("runFile") => {
            json!({"op":"RunFile","path":b["path"],"version":b["version"],"seconds":15})
        }
        Some("input") => json!({"op":"input","pid":b["pid"],"data":b["data"]}),
        Some("resize_pty") => {
            json!({"op":"resize_pty","pid":b["pid"],"rows":b["rows"],"cols":b["cols"]})
        }
        Some("signal") => json!({"op":"signal","pid":b["pid"],"signal":9}),
        Some("preview") => json!({"op":"preview","port":int(&b["port"],8000,1,65535)?,
            "path":b["path"].as_str().unwrap_or("/"),"seconds":5}),
        Some("ListDir" | "Stat" | "read" | "Remove" | "MakeDir" | "Move") => json!({"op":b["type"],
            "path":b["path"],"newPath":b["newPath"],"depth":1}),
        Some("write") => {
            json!({"op":"write","path":b["path"],"data":b["data"],"version":b["version"]})
        }
        _ => return Err(Fault::bad("工具类型无效")),
    };
    c.job(sid, "call", task).route(&c.st).await
}

async fn images(c: &Call) -> Result<V> {
    let items:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',n.image,'name','opensandbox:python-node',
        'status',CASE WHEN n.heartbeat>$1 THEN 'ready' ELSE 'offline' END,'pool',p.name,'nodes',count(*),
        'size',max((n.health->>'imageBytes')::bigint),'updated',max(n.heartbeat),
        'hits',(SELECT count(*) FROM sessions s WHERE s.team=$2 AND s.doc->'cfg'->>'image'=n.image))
        FROM nodes n JOIN pools p ON p.id=n.pool WHERE p.accounts='[]'::jsonb OR p.accounts ? $3
        GROUP BY n.image,p.name,(n.heartbeat>$1)")
        .bind(now()-15.).bind(&c.user.team).bind(&c.user.account).fetch_all(&c.st.db).await?;
    Ok(json!(items))
}
