//! 数据库记录每个密封文件的摘要。本地缓存丢失时只读取该版本，不能回退到其他代。
use super::*;
use crate::artifact;

const PARTS: [&str; 3] = ["work.enc", "memory.enc", "manifest"];

pub fn prefix(s: &Session) -> String {
    format!("checkpoints/{}/{}", s.id, s.generation)
}

pub fn upload(prefix: &str, dir: &Path, memory: bool) -> Result<V> {
    if !artifact::enabled() {
        return Ok(V::Null);
    }
    let mut hashes = json!({});
    for part in PARTS {
        if part == "memory.enc" && !memory {
            continue;
        }
        let sha = artifact::put(&format!("{prefix}/{part}"), &dir.join(part))
            .map_err(|_| Fault::worker("上传密封快照失败"))?;
        hashes[part] = json!(sha);
    }
    Ok(hashes)
}

pub fn fetch(prefix: &str, dir: &Path, hashes: &V) -> Result<()> {
    if hashes.is_null()
        || PARTS
            .iter()
            .all(|part| hashes[*part].is_null() || dir.join(part).is_file())
    {
        return Ok(());
    }
    let parent = dir.parent().ok_or_else(invalid)?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    for part in PARTS {
        if let Some(sha) = hashes[part].as_str() {
            artifact::get(&format!("{prefix}/{part}"), &stage.path().join(part), sha)
                .map_err(|_| Fault::worker("下载或校验密封快照失败"))?;
        }
    }
    // 所有分片通过摘要校验后才替换残缺缓存，解密仍由原恢复流程验证归属。
    disk::remove(dir)?;
    fs::rename(stage.path(), dir)?;
    Ok(())
}

pub fn remove(prefix: &str) -> Result<()> {
    if artifact::enabled() {
        for part in PARTS {
            artifact::remove(&format!("{prefix}/{part}"))
                .map_err(|_| Fault::worker("清理远端快照失败"))?;
        }
    }
    Ok(())
}
