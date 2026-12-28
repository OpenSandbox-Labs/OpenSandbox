//! 已发布的工作盘和内存分开密封，只盘快照无须读取或复制进程镜像。
mod blocks;
mod keys;
pub mod remote;
use crate::{disk, model::*};
use hmac::{Hmac, Mac};
pub use keys::{command, domain, prepare_worker};
use openssl::symm::{Cipher, decrypt_aead, encrypt_aead};
use rand::{RngCore, rngs::OsRng};
use serde_json::{Value as V, json};
use sha2::Sha256;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
};

fn invalid() -> Fault {
    Fault::worker("快照校验失败，已保留原始快照")
}

fn regular(path: &Path) -> Result<File> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(f)
}

struct Key {
    id: String,
    root: String,
}
impl Key {
    fn derive(&self, salt: &[u8]) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.root.as_bytes()).unwrap();
        // v3 只读兼容。新格式只认清单指定的节点密钥，绝不回退到登录密钥。
        mac.update(if self.id.is_empty() {
            b"opensandbox/checkpoint/v3"
        } else {
            b"opensandbox/checkpoint/v4"
        });
        mac.update(salt);
        mac.finalize().into_bytes().into()
    }
}

// 每个制品独立派生密钥，块序号作为 GCM nonce。末块必须短于 1 MiB，整倍数另写认证空块，防止截断。
// 迁移时同时传入源和目标密钥，逐块验证后直接重新密封，明文不落盘。
fn crypt(
    mut input: impl Read,
    mut output: impl Write,
    identity: &str,
    source: Option<&Key>,
    target: Option<&Key>,
) -> Result<()> {
    let mut salt = [0; 16];
    if source.is_some() {
        input.read_exact(&mut salt).map_err(|_| invalid())?;
    }
    let read_key = source.map(|k| k.derive(&salt));
    if target.is_some() {
        OsRng.fill_bytes(&mut salt);
        output.write_all(&salt)?;
    }
    let write_key = target.map(|k| k.derive(&salt));
    let mut data = Vec::with_capacity(MIB as usize);
    for index in 0u64.. {
        let nonce = (index as u128).to_le_bytes();
        let mut tag = [0; 16];
        if read_key.is_some() {
            input.read_exact(&mut tag).map_err(|_| invalid())?;
        }
        data.clear();
        let size = input.by_ref().take(MIB).read_to_end(&mut data)?;
        let cipher = Cipher::aes_256_gcm();
        let iv = Some(&nonce[..12]);
        let aad = identity.as_bytes();
        if let Some(key) = &read_key {
            data = decrypt_aead(cipher, key, iv, aad, &data, &tag).map_err(|_| invalid())?;
        }
        if let Some(key) = &write_key {
            let encrypted = encrypt_aead(cipher, key, iv, aad, &data, &mut tag)
                .map_err(|_| Fault::worker("无法加密快照"))?;
            output.write_all(&tag)?;
            output.write_all(&encrypted)?;
        } else {
            output.write_all(&data)?;
        }
        if size < MIB as usize {
            break;
        }
    }
    Ok(())
}

fn tar(dir: &Path) -> Command {
    let mut cmd = Command::new("/usr/bin/timeout");
    cmd.env_clear();
    archive(cmd, dir)
}

fn archive(mut cmd: Command, dir: &Path) -> Command {
    cmd.args(["-k", "5s", "90s", "/usr/bin/tar", "--numeric-owner", "-C"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn pack(
    mut cmd: Command,
    file: &Path,
    identity: &str,
    memory: bool,
    key: &Key,
    wire_gzip: bool,
) -> Result<()> {
    // 稀疏文件按数据区间归档。兼容旧格式的内存目录时，工作盘和清单另行处理。
    if memory {
        cmd.args(["--exclude=./files", "--exclude=./manifest"]);
    }
    let mut stream = File::create_new(file)?;
    let mut child = cmd
        .args([
            "--one-file-system",
            "--sparse",
            "--format=pax",
            "-cf",
            "-",
            ".",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    // 仅在跨节点链路上压缩。强制读取并校验 gzip 尾部，禁止把成功退出但截断的 exec 流当作完整快照。
    let stdout = child.stdout.take().unwrap();
    let input: Box<dyn Read> = if wire_gzip {
        Box::new(flate2::read::GzDecoder::new(stdout))
    } else {
        Box::new(stdout)
    };
    let result = crypt(input, &mut stream, identity, None, Some(key));
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(Fault::worker("快照归档失败"));
    }
    stream.sync_all()?;
    Ok(())
}

// 始终等另一份归档完成后再交还目录，避免失败清理和后台写入并发。
pub(crate) fn parallel_parts<T: Send, U>(
    work: impl FnOnce() -> Result<T> + Send,
    memory: impl FnOnce() -> Result<U>,
) -> Result<(T, U)> {
    std::thread::scope(|scope| {
        let disk = std::thread::Builder::new().spawn_scoped(scope, work)?;
        let result = memory();
        let work = disk.join().map_err(|_| invalid())??;
        Ok((work, result?))
    })
}

fn unpack(file: &Path, target: Option<&Path>, identity: &str, key: &Key) -> Result<()> {
    let stream = regular(file)?;
    let Some(dir) = target else {
        return crypt(stream, io::sink(), identity, Some(key), None);
    };
    if fs::read_dir(dir)?.next().is_some() {
        return Err(Fault::conflict("目标盘不为空"));
    }
    extract(tar(dir), stream, identity, key, false)
}

fn extract(
    mut cmd: Command,
    stream: File,
    identity: &str,
    key: &Key,
    wire_gzip: bool,
) -> Result<()> {
    // 仅将通过认证的块交给 tar。所有块与末尾校验完成前，运行时不能访问目标盘。
    let mut child = cmd.args(["-xpf", "-"]).stdin(Stdio::piped()).spawn()?;
    let stdin = child.stdin.take().unwrap();
    let result = if wire_gzip {
        let mut enc = flate2::write::GzEncoder::new(stdin, flate2::Compression::fast());
        crypt(stream, &mut enc, identity, Some(key), None).and_then(|_| {
            enc.finish()?;
            Ok(())
        })
    } else {
        crypt(stream, stdin, identity, Some(key), None)
    };
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(Fault::worker("快照解包失败，请核对工作盘容量"));
    }
    Ok(())
}

pub struct Checkpoint<'a> {
    pub origin: &'a str,
    pub generation: u64,
    pub image: &'a str,
}
impl<'a> Checkpoint<'a> {
    pub fn of(s: &'a Session) -> Self {
        Self {
            origin: &s.id,
            generation: s.generation,
            image: &s.cfg.image,
        }
    }

    fn identity(&self, part: &str) -> String {
        format!(
            "{}:{}:{}:{}",
            self.origin, self.generation, self.image, part
        )
    }

    fn bytes(dir: &Path, memory: bool) -> Result<u64> {
        let mut blocks = dir.join("work.enc").metadata()?.blocks();
        if memory {
            blocks += dir.join("memory.enc").metadata()?.blocks();
        }
        Ok(blocks * 512)
    }

    fn finish(&self, dir: &Path, memory: bool, key: &Key) -> Result<u64> {
        let bytes = Self::bytes(dir, memory)?;
        let info = json!({"format":4,"keyID":key.id,"sid":self.origin,"generation":self.generation,"image":self.image,
            "memory":memory,"bytes":bytes});
        disk::atomic(&dir.join("manifest"), &info)?;
        Ok(bytes)
    }

    pub fn save(&self, dest: &Path, work: &Path, state: Option<&Path>) -> Result<u64> {
        self.seal(dest, tar(work), state.map(tar), false)
    }

    fn seal(
        &self,
        dest: &Path,
        work: Command,
        state: Option<Command>,
        wire_gzip: bool,
    ) -> Result<u64> {
        let key = keys::active()?;
        fs::create_dir(dest)?;
        let memory = state.is_some();
        // 两份独立归档使用不同认证上下文，全部写入并落盘后才能发布清单。
        let save_work = || {
            pack(
                work,
                &dest.join("work.enc"),
                &self.identity("work"),
                false,
                &key,
                wire_gzip,
            )
        };
        if let Some(state) = state {
            parallel_parts(save_work, || {
                pack(
                    state,
                    &dest.join("memory.enc"),
                    &self.identity("memory"),
                    true,
                    &key,
                    wire_gzip,
                )
            })?;
        } else {
            save_work()?;
        }
        self.finish(dest, memory, &key)
    }

    fn manifest(&self, source: &Path, memory: bool) -> Result<V> {
        let m: V =
            serde_json::from_reader(regular(&source.join("manifest"))?).map_err(|_| invalid())?;
        if m["sid"] != self.origin || m["generation"] != self.generation || m["image"] != self.image
        {
            return Err(Fault::worker("快照归属、代次或镜像不一致"));
        }
        // 旧版只可能是完整快照。清单损坏、模式不一致时绝不降级为空白启动。
        if m["format"] == 2 && memory {
            let actual = disk::manifest(source, self.origin, self.generation, self.image)?;
            if actual["sha256"] != m["sha256"] {
                return Err(invalid());
            }
            return Ok(actual);
        }
        if (m["format"] != 3 && m["format"] != 4) || m["memory"] != memory {
            return Err(invalid());
        }
        Ok(m)
    }

    pub fn load(
        &self,
        source: &Path,
        memory: bool,
        work: Option<&Path>,
        state: Option<&Path>,
    ) -> Result<u64> {
        let m = self.manifest(source, memory)?;
        if m["format"] == 2 {
            if let Some(work) = work {
                disk::copy(&source.join("files"), work)?;
            }
            if let Some(state) = state {
                for entry in fs::read_dir(source)? {
                    let entry = entry?;
                    if entry.file_type()?.is_file() && entry.file_name() != "manifest" {
                        // 每个恢复实例持有独立 inode，跨盘或不支持写时复制时回退到普通复制。
                        let mut input = regular(&entry.path())?;
                        let mut target = File::create_new(state.join(entry.file_name()))?;
                        if unsafe {
                            libc::ioctl(target.as_raw_fd(), libc::FICLONE, input.as_raw_fd())
                        } != 0
                        {
                            io::copy(&mut input, &mut target)?;
                        }
                    }
                }
            }
            return m["bytes"].as_u64().ok_or_else(invalid);
        }
        let key = keys::resolve(&m)?;
        let load_work = || unpack(&source.join("work.enc"), work, &self.identity("work"), &key);
        if memory {
            parallel_parts(load_work, || {
                unpack(
                    &source.join("memory.enc"),
                    state,
                    &self.identity("memory"),
                    &key,
                )
            })?;
        } else {
            load_work()?;
        }
        Self::bytes(source, memory)
    }

    pub fn duplicate(
        &self,
        source: &Path,
        dest: &Path,
        source_memory: bool,
        memory: bool,
    ) -> Result<u64> {
        let m = self.manifest(source, source_memory)?;
        if m["format"] == 2 {
            return self.save(dest, &source.join("files"), memory.then_some(source));
        }
        let old = keys::resolve(&m)?;
        let current = keys::active()?;
        fs::create_dir(dest)?;
        for part in ["work", "memory"] {
            if part == "memory" && !memory {
                continue;
            }
            let name = format!("{part}.enc");
            let mut target = File::create_new(dest.join(&name))?;
            let input = regular(&source.join(&name))?;
            // 同密钥才允许共享密文盘块。验证独立目标，避免克隆绕过逐块认证或密钥轮换。
            if old.id == current.id
                && old.root == current.root
                && unsafe { libc::ioctl(target.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } == 0
            {
                crypt(
                    regular(&dest.join(&name))?,
                    io::sink(),
                    &self.identity(part),
                    Some(&old),
                    None,
                )?;
                target.sync_all()?;
                continue;
            }
            crypt(
                input,
                &mut target,
                &self.identity(part),
                Some(&old),
                Some(&current),
            )?;
            target.sync_all()?;
        }
        self.finish(dest, memory, &current)
    }
}
