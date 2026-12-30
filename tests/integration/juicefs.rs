// 由 tests/juicefs.sh 在私有挂载命名空间启动，避免误操作部署中的卷。
#[test]
#[ignore]
fn juicefs_cow() {
    use crate::{checkpoint::Checkpoint, disk, engine::Engine, model::MIB, store};
    use std::fs;
    let scope = store::scope();
    assert!(scope.starts_with("opensandbox_test_"));
    let engine = Engine::new().unwrap();
    let volume = engine.volume("vol-probe", true).unwrap();
    assert_eq!(
        volume,
        disk::juice::root()
            .unwrap()
            .join(scope)
            .join("volumes/vol-probe")
    );
    if std::env::var_os("JFS_READBACK").is_some() {
        // 第二个逻辑节点换用全新客户端缓存，原卷内容及配额都要从共享后端读回。
        assert_eq!(store::node_id(), "node-read");
        assert_eq!(disk::juice::space(&volume).unwrap().0, 32 * MIB);
        assert_eq!(fs::read(volume.join("proof")).unwrap(), b"persistent");
        disk::juice::remove(&volume).unwrap();
        assert!(!volume.exists());
        return;
    }
    assert_eq!(store::node_id(), "node-write");
    assert!(!volume.exists());
    disk::juice::create(&volume, 32).unwrap();
    fs::write(volume.join("proof"), b"persistent").unwrap();
    crate::checkpoint::prepare_worker().unwrap();
    let cp = Checkpoint {
        origin: "probe",
        generation: 1,
        image: &engine.image,
    };
    let root = disk::xfs::root();
    let source = root.join("source");
    let target = root.join("clone");
    cp.save(&source, &volume, None).unwrap();
    cp.duplicate(&source, &target, false, false).unwrap();
    let original = fs::read(source.join("work.enc")).unwrap();
    // 回退路径会重新加密且随机盐不同，密文一致是走克隆路径的必要条件。
    assert_eq!(original, fs::read(target.join("work.enc")).unwrap());
    let restore = engine.work("probe");
    disk::xfs::create(&restore, 16).unwrap();
    cp.load(&target, false, Some(&restore), None).unwrap();
    assert_eq!(disk::xfs::space(&restore).unwrap().0, 16 * MIB);
    assert_eq!(fs::read(restore.join("proof")).unwrap(), b"persistent");
    disk::xfs::remove(&restore).unwrap();
}
