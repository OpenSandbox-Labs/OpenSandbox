//! 只将已通过工作区审批和树摘要校验的应用制品转换为签名视图。
use super::{Artifact, layout, sha};
use crate::{distribution, model::digest};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

impl Artifact {
    pub(crate) fn distribution_key(&self, team: &str) -> (String, String) {
        let scope = distribution::scope(team);
        // 将应用制品与整机镜像分域，角色、顺序、树摘要和授权域均纳入签名索引。
        let binding = json!(["oci-app-v1", scope, self]);
        (scope, digest(binding.to_string()))
    }

    pub(super) async fn publish_view(
        &self,
        team: &str,
        stage: tempfile::TempDir,
    ) -> Result<(String, String)> {
        layout::validate(self)?;
        let (scope, image) = self.distribution_key(team);
        tokio::task::spawn_blocking(move || {
            // 发布机只需构建和回读验证，不依赖 Worker 的挂载设备。临时目录仅含本清单的两个角色。
            distribution::publish(&scope, &image, stage.path())?;
            distribution::verify_packs(&scope, &image)?;
            Ok((scope, image))
        })
        .await?
    }

    pub(super) fn view_mounts(&self, team: &str) -> Result<Vec<Value>> {
        layout::validate(self)?;
        let (scope, image) = self.distribution_key(team);
        let root = distribution::prepare(&scope, &image)?.context("缺少工作区签名应用制品")?;
        // 旧签名视图内部按 diff_id 命名。兼容读取仍限定在当前工作区已验签的整份视图内。
        let legacy = !root.join("app").try_exists()?;
        let mut mounts = Vec::new();
        for layer in &self.layers {
            let src = root.join(if legacy {
                sha(&layer.diff_id)?
            } else {
                &layer.role
            });
            ensure!(src.symlink_metadata()?.is_dir(), "签名视图缺少应用目录");
            mounts.push(layout::mount(&src, &layer.role));
        }
        Ok(mounts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oci::Layer;

    #[test]
    fn signed_view_binds_team_and_layer_descriptor() {
        let hash = format!("sha256:{}", digest("fixture"));
        let mut a = Artifact {
            digest: hash.clone(),
            layers: vec![Layer {
                role: "app".into(),
                digest: hash.clone(),
                diff_id: hash.clone(),
                tree_digest: hash,
                size: 1,
            }],
        };
        layout::validate(&a).unwrap();
        let original = a.distribution_key("first");
        assert_ne!(original.1, a.distribution_key("second").1);
        a.layers[0].tree_digest = format!("sha256:{}", digest("changed"));
        assert_ne!(original.1, a.distribution_key("first").1);
        let mut deps = a.layers[0].clone();
        deps.role = "deps".into();
        a.layers.insert(0, deps);
        assert!(layout::validate(&a).is_err());
        a.layers[0].diff_id = format!("sha256:{}", digest("deps"));
        layout::validate(&a).unwrap();
        a.layers.remove(0);
        for role in ["deps", "../app", "/etc"] {
            a.layers[0].role = role.into();
            assert!(layout::validate(&a).is_err());
        }
    }
}
