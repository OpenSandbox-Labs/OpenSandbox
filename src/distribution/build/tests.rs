use super::*;
use std::os::unix::fs::symlink;

#[test]
fn dump_keeps_names_modes_and_links_separate_from_content() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::write(dir.join("a"), b"common")?;
    fs::write(dir.join("b\n c"), b"common")?;
    fs::set_permissions(dir.join("a"), fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(dir.join("b\n c"), fs::Permissions::from_mode(0o600))?;
    fs::hard_link(dir.join("a"), dir.join("d"))?;
    symlink("-", dir.join("e"))?;
    symlink("/etc/passwd", dir.join("host"))?;
    let mut bytes = vec![];
    let tree = describe(dir, &mut bytes)?;
    assert_eq!((tree.objects.len(), tree.files, tree.bytes), (1, 3, 18));
    let dump = String::from_utf8(bytes)?;
    assert_eq!(dump.lines().count(), 6);
    assert!(dump.lines().all(|row| row.contains(" 0 946684800.0 ")));
    assert!(dump.contains("/a 6 100755 "));
    assert!(dump.contains("/b\\x0a\\x20c 6 100600 "));
    assert!(dump.contains("/d 6 @100755 "));
    assert!(dump.contains(" /a - -\n"));
    assert!(dump.contains(" \\x2d - -\n"));
    assert!(dump.contains(" /etc/passwd - -\n"));
    Ok(())
}

#[test]
fn rejects_special_files_and_root_symlinks() -> Result<()> {
    let root = tempfile::tempdir()?;
    symlink("/", root.path().join("link"))?;
    assert!(describe(&root.path().join("link"), io::sink()).is_err());
    let _socket = std::os::unix::net::UnixListener::bind(root.path().join("sock"))?;
    assert!(describe(root.path(), io::sink()).is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux root, loop, erofs, OverlayFS data-only, mkcomposefs, mkfs.erofs and veritysetup"]
fn linux_roundtrip() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let src = dir.join("src");
    fs::create_dir(&src)?;
    fs::write(src.join("a"), b"common")?;
    fs::set_permissions(src.join("a"), fs::Permissions::from_mode(0o755))?;
    let first = build(dir, "public", &"1".repeat(64), &src)?;
    let repeat = build(&dir.join("independent"), "public", &"1".repeat(64), &src)?;
    assert_eq!(first.metadata, repeat.metadata);
    assert_eq!(first.packs[0].id, repeat.packs[0].id);
    fs::rename(src.join("a"), src.join("b c"))?;
    fs::set_permissions(src.join("b c"), fs::Permissions::from_mode(0o600))?;
    fs::hard_link(src.join("b c"), src.join("d"))?;
    fs::write(src.join("new"), b"another")?;
    symlink("b c", src.join("link"))?;
    let second = build(dir, "public", &"2".repeat(64), &src)?;
    assert_eq!(second.packs.len(), 2);
    assert!(second.packs.iter().any(|p| p.id == first.packs[0].id));
    let mut mounted = Mounts(vec![]);
    for p in &second.packs {
        let data = dir.join(format!("packs/{}.erofs", p.id));
        run(Command::new("veritysetup")
            .args(["verify", "--no-superblock", "--salt=-"])
            .arg(&data)
            .arg(dir.join(format!("verity/{}.verity", p.verity)))
            .arg(&p.root))?;
        let dst = dir.join("mounts").join(&p.id);
        fs::create_dir_all(&dst)?;
        run(Command::new("mount")
            .args(["-t", "erofs", "-o", "loop,ro"])
            .arg(data)
            .arg(&dst))?;
        mounted.0.push(dst.clone());
        assert_eq!(fs::read_dir(dst)?.count(), 1);
    }
    let dst = dir.join("merged");
    mount(dir, &second, &dst)?;
    mounted.0.push(dst.clone());
    assert_eq!(fs::read_dir(&dst)?.count(), 4);
    assert_eq!(fs::read(dst.join("link"))?, b"common");
    assert_eq!(fs::read(dst.join("new"))?, b"another");
    let m = dst.join("b c").metadata()?;
    assert_eq!(m.mode() & 0o777, 0o600);
    assert_eq!(m.mtime(), 946_684_800);
    assert_eq!(m.ino(), dst.join("d").metadata()?.ino());
    assert!(fs::write(dst.join("new"), b"x").is_err());
    Ok(())
}

#[test]
fn rejects_external_hardlink_and_corrupt_index() -> Result<()> {
    let root = tempfile::tempdir()?;
    let src = root.path().join("image");
    fs::create_dir(&src)?;
    let outside = root.path().join("other");
    fs::write(&outside, b"external")?;
    fs::hard_link(&outside, src.join("file"))?;
    assert!(describe(&src, io::sink()).is_err());
    fs::remove_file(outside)?;
    let mut tree = describe(&src, io::sink())?;
    let indexes = root.path().join("indexes");
    fs::create_dir(&indexes)?;
    fs::write(indexes.join(format!("{}.json", "0".repeat(64))), b"{}")?;
    assert!(
        reuse(root.path(), "public", &mut tree)
            .unwrap_err()
            .to_string()
            .contains("checksum")
    );
    assert_eq!(tree.objects.len(), 1);
    Ok(())
}

#[test]
fn verification_rechecks_replacement_and_splits_stably() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::create_dir(dir.join("indexes"))?;
    let file = dir.join("a");
    fs::write(&file, b"abcd")?;
    let id = hash(&file)?;
    assert_eq!(verified(dir, &file, &id)?, 4);
    assert_eq!(verified(dir, &file, &id)?, 4);
    fs::write(dir.join("new"), b"efgh")?;
    fs::rename(dir.join("new"), &file)?;
    assert!(verified(dir, &file, &id).is_err());
    let other = dir.join("b");

    let objects = Objects::from([
        ("b".into(), (other, PACK_LIMIT + 1)),
        ("a".into(), (file, 4)),
    ]);
    let batches = groups(objects, PACK_LIMIT);
    assert_eq!(batches.len(), 2);
    assert!(batches[0].contains_key("a"));
    assert!(batches[1].contains_key("b"));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux root and 100 loop devices, mkcomposefs, mkfs.erofs and veritysetup"]
fn linux_hundred_templates() -> Result<()> {
    use std::{collections::HashSet, time::Instant};
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let src = dir.join("src");
    fs::create_dir(&src)?;
    let mut common = src.join("base");
    fs::write(&common, vec![0x55; 1 << 20])?;
    let digest = hash(&common)?;
    let mut metadata = HashSet::new();
    let mut shared = None;
    let mut logical = 0;
    let begin = Instant::now();
    for n in 0..100 {
        let next = src.join(format!("base-{n}"));
        fs::rename(&common, &next)?;
        common = next;
        fs::set_permissions(
            &common,
            fs::Permissions::from_mode(if n % 2 == 0 { 0o755 } else { 0o600 }),
        )?;
        fs::write(src.join("unique"), format!("value-{n}"))?;
        let m = build(dir, "public", &format!("{n:064x}"), &src)?;
        logical += m.logical_bytes;
        assert!(metadata.insert(m.metadata));
        assert_eq!(m.packs.len(), if n == 0 { 1 } else { 2 });
        let id = shared.get_or_insert_with(|| m.packs[0].id.clone());
        assert!(m.packs.iter().any(|p| p.id == *id));
    }
    let elapsed = begin.elapsed();
    // 把全部增量放入一个新模板，实际触发长参数分支；直接检查每个物理包的内容。
    for n in 0..100 {
        fs::write(src.join(format!("item-{n}")), format!("value-{n}"))?;
    }
    let m = build(dir, "public", &"f".repeat(64), &src)?;
    assert_eq!(m.packs.len(), 100);
    assert_eq!(fs::read_dir(dir.join("packs"))?.count(), 100);
    let mut mounts = Mounts(vec![]);
    let mut copies = 0;
    let mut physical = 0;
    for pack in &m.packs {
        physical += pack.bytes;
        let dst = dir.join("mounts").join(&pack.id);
        fs::create_dir_all(&dst)?;
        run(Command::new("mount")
            .args(["-t", "erofs", "-o", "loop,ro"])
            .arg(dir.join(format!("packs/{}.erofs", pack.id)))
            .arg(&dst))?;
        mounts.0.push(dst.clone());
        if dst.join(&digest).exists() {
            assert_eq!(hash(&dst.join(&digest))?, digest);
            copies += 1;
        }
    }
    assert_eq!(copies, 1);
    let dst = dir.join("merged");
    mount(dir, &m, &dst)?;
    mounts.0.push(dst.clone());
    assert_eq!(hash(&dst.join("base-99"))?, digest);
    for n in 0..100 {
        assert_eq!(
            fs::read_to_string(dst.join(format!("item-{n}")))?,
            format!("value-{n}")
        );
    }
    eprintln!(
        "templates=100 metadata={} common_copies={copies} logical_bytes={logical} erofs_bytes={physical} builds_ms={}",
        metadata.len(),
        elapsed.as_millis()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
struct Mounts(Vec<PathBuf>);
#[cfg(target_os = "linux")]
impl Drop for Mounts {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            let _ = run(Command::new("umount").arg(path));
        }
    }
}

#[test]
fn repacks_only_smallest_overflow() -> Result<()> {
    let candidates = (1..=MAX_PACKS + 1)
        .map(|n| {
            let id = n.to_string();
            let pack = Pack {
                id: id.clone(),
                bytes: 8192,
                verity: String::new(),
                root: String::new(),
            };
            (
                n as u64,
                pack,
                Objects::from([(id, (PathBuf::new(), n as u64))]),
            )
        })
        .collect();
    let (retained, batches) = plan(candidates, Objects::new())?;
    assert_eq!(retained.len(), MAX_PACKS - 1);
    assert_eq!(batches.len(), 1);
    assert_eq!(
        batches[0].keys().map(String::as_str).collect::<Vec<_>>(),
        ["1", "2"]
    );
    Ok(())
}
