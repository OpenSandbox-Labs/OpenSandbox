// 直接调用生产 User 和 manage。仅替换不参与鉴权的构建、运行时等依赖。
// 连接池在调用前关闭，授权成功应进入存储并返回 503。无权访问必须更早返回 403。
#[path = "../../src/model.rs"]
mod model;
mod builds {
    #[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
    pub struct Hooks {
        pub periodic: String,
        pub interval: u32,
    }
}
mod recovery {
    pub type Point = serde_json::Value;
}
mod resize {
    #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
    pub struct Record {
        pub target: crate::model::Shape,
    }
}
mod key_scope {
    pub type Scope = serde_json::Value;
}
mod outbound {
    pub fn public<T>(_: &T) -> serde_json::Value {
        unreachable!()
    }
}
mod oci {
    #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
    pub struct Artifact;
    impl Artifact {
        pub fn digest(&self) -> String {
            unreachable!()
        }
    }
}
mod gateway {
    pub struct Call {
        pub user: crate::model::User,
        pub st: crate::store::Store,
        pub method: String,
        pub rid: String,
    }
}
mod store {
    #[derive(Clone)]
    pub struct Store {
        pub db: sqlx::PgPool,
        pub node: String,
        pub instance: String,
    }
    pub async fn audit_tx(
        _: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        _: &crate::model::User,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> crate::model::Result<()> {
        unreachable!()
    }
    pub fn env_or(_: &str, v: &str) -> String {
        v.to_owned()
    }
}
mod placement {
    pub fn region() -> String {
        String::new()
    }
}
fn check_scope(_: &str) -> anyhow::Result<()> {
    unreachable!()
}
fn check_digest(_: &str) -> anyhow::Result<()> {
    unreachable!()
}
async fn maintenance(
    _: &crate::store::Store,
    _: &serde_json::Value,
    _: &[serde_json::Value],
) -> anyhow::Result<serde_json::Value> {
    unreachable!()
}
#[path = "../../src/distribution/control.rs"]
mod control;
#[tokio::test]
async fn rbac_before_storage() {
    let db =
        sqlx::PgPool::connect_lazy_with(sqlx::postgres::PgConnectOptions::new_without_pgpass());
    db.close().await;
    let st = store::Store {
        db,
        node: "n".into(),
        instance: "i".into(),
    };
    for role in ["tenant", "reviewer", "viewer", "ops", "admin"] {
        for team in ["a", "b"] {
            for access in ["owner", "editor", "viewer"] {
                for (method, path) in [
                    ("GET", vec![]),
                    ("POST", vec!["nodes", "n"]),
                    ("PUT", vec!["pools", "p"]),
                ] {
                    let user = model::User {
                        role: role.into(),
                        team: team.into(),
                        access: access.into(),
                        ..Default::default()
                    };
                    let req = gateway::Call {
                        user,
                        st: st.clone(),
                        method: method.into(),
                        rid: "test".into(),
                    };
                    let err = control::manage(
                        &req,
                        &path,
                        &serde_json::json!({"role":"admin","team":"b","action":"clean"}),
                    )
                    .await
                    .unwrap_err();
                    let allowed = role == "admin" || role == "ops" && method == "GET";
                    assert_eq!(
                        err.code,
                        if allowed { 503 } else { 403 },
                        "{role} {access} {team} {method}"
                    );
                }
            }
        }
    }
}
