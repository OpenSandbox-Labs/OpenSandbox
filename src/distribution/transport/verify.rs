use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    os::unix::fs::{FileExt, OpenOptionsExt},
};

const BLOCK: u64 = 4096;
const FANOUT: u64 = BLOCK / 32;
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Tree {
    pub path: PathBuf,
    pub root: [u8; 32],
    pub size: u64,
}
impl Tree {
    // veritysetup v1、无盐、无超级块：根层在文件开头，每个哈希块记录 128 个子摘要。
    // 下载时 trust::fetch 已验整棵树的文件摘要；这里逐层回溯到签名根，防止本地树被替换。
    fn check(&self, start: u64, data: &[u8]) -> Result<()> {
        let mut blocks = self.size / BLOCK;
        ensure!(
            blocks > 0
                && start.is_multiple_of(BLOCK)
                && !data.is_empty()
                && (data.len() as u64).is_multiple_of(BLOCK)
                && start <= self.size
                && data.len() as u64 <= self.size - start
        );
        if blocks == 1 {
            ensure!(Sha256::digest(data)[..] == self.root);
            return Ok(());
        }
        let mut levels = Vec::new();
        let mut total = 0;
        while blocks > 1 {
            blocks = blocks.div_ceil(FANOUT);
            total += blocks;
            levels.push(total);
        }
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.path)?;
        ensure!(f.metadata()?.len() == total * BLOCK);
        let mut index = start / BLOCK;
        let mut input = data;
        let mut page = [0u8; BLOCK as usize];
        while !input.is_empty() {
            let mut expected = self.root;
            for (i, &level) in levels.iter().enumerate().rev() {
                let pos = (index / FANOUT) / FANOUT.pow(i as u32);
                f.read_exact_at(&mut page, (total - level + pos) * BLOCK)?;
                ensure!(Sha256::digest(page)[..] == expected, "verity tree");
                if i > 0 {
                    let child = index / FANOUT.pow(i as u32);
                    let slot = (child % FANOUT) as usize * 32;
                    expected.copy_from_slice(&page[slot..slot + 32]);
                }
            }
            let n = (FANOUT - index % FANOUT).min(input.len() as u64 / BLOCK);
            for chunk in input[..(n * BLOCK) as usize].as_chunks::<4096>().0 {
                let slot = (index % FANOUT) as usize * 32;
                ensure!(
                    Sha256::digest(chunk)[..] == page[slot..slot + 32],
                    "verity data"
                );
                index += 1;
            }
            input = &input[(n * BLOCK) as usize..];
        }
        Ok(())
    }
    pub async fn valid(&self, start: u64, data: &Bytes) -> bool {
        let tree = self.clone();
        let data = data.clone();
        tokio::task::spawn_blocking(move || tree.check(start, &data))
            .await
            .is_ok_and(|r| r.is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_levels_crossing_leaf() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let mut data = vec![0u8; 129 * 4096];
        data[128 * 4096] = 1;
        let mut pages = vec![0u8; 3 * 4096];
        for (i, b) in data.as_chunks::<4096>().0.iter().enumerate() {
            pages[4096 + i * 32..4096 + i * 32 + 32].copy_from_slice(&Sha256::digest(b))
        }
        for i in 0..2 {
            let hash = Sha256::digest(&pages[(i + 1) * 4096..(i + 2) * 4096]);
            pages[i * 32..i * 32 + 32].copy_from_slice(&hash);
        }
        fs::write(tmp.path(), &pages).unwrap();
        let tree = Tree {
            path: tmp.path().into(),
            size: data.len() as u64,
            root: Sha256::digest(&pages[..4096]).into(),
        };
        let start = 127 * 4096;
        tree.check(start as u64, &data[start..]).unwrap();
        data[start] ^= 1;
        assert!(tree.check(start as u64, &data[start..]).is_err());
        data[start] ^= 1;
        pages[8192] ^= 1;
        fs::write(tmp.path(), &pages).unwrap();
        assert!(tree.check(start as u64, &data[start..]).is_err());
    }
}
