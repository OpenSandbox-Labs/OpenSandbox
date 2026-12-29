//! 只将已通过工作区审批和树摘要校验的应用层转换为签名视图。
use super::{Artifact, layout, sha};
use crate::{distribution, model::digest, store::run_root};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl Artifact {
    pub(crate) fn distribution_key(&self, team: &str) -> (String, String) {
        let scope = distribution::scope(team);
        // 将应用层与整机镜像分域，角色、顺序、树摘要和授权域均纳入签名索引。
        let binding = json!(["oci-app-v1", scope, self]);
        (scope, digest(binding.to_string()))
    }

    pub(super) async fn publish_view(&self, team: &str, archive: Vec<u8>) -> Result<Vec<u8>> {
        if std::env::var_os("OPENSANDBOX_DISTRIBUTION_DIR").is_none() {
            return Ok(archive);
        }
        let (scope, image) = self.distribution_key(team);
        let artifact = self.clone();
        tokio::task::spawn_blocking(move || {
            // 宿主 oci 目录混合了多个租户。仅在独立目录重建当前清单指定的层。
            let stage = tempfile::tempdir_in(run_root())?;
            let mut input = archive.as_slice();
            artifact.receive_layers(&mut input, stage.path())?;
            ensure!(input.is_empty(), "应用层归档有尾随内容");
            distribution::publish(&scope, &image, &stage.path().join("oci"))?;
            Ok(archive)
        })
        .await?
    }

    pub(super) fn view_mounts(&self, team: &str) -> Result<Option<Vec<Value>>> {
        layout::validate(self)?;
        let (scope, image) = self.distribution_key(team);
        let Some(root) = distribution::prepare(&scope, &image)? else {
            return Ok(None);
        };
        // 元数据已验签，内容由 verity 按页验证；这里只检查挂载边界，避免读取全部数据。
        let mut mounts = Vec::new();
        for layer in &self.layers {
            let src = root.join(sha(&layer.diff_id)?);
            ensure!(src.symlink_metadata()?.is_dir(), "签名视图缺少应用目录");
            mounts.push(layout::mount(&src, &layer.role));
        }
        Ok(Some(mounts))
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
