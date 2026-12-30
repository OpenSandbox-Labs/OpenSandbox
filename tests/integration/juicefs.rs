// 由 tests/juicefs.sh 在私有挂载命名空间启动，避免误操作部署中的卷。
#[test]
#[ignore]
fn juicefs_cow() {
    use crate::{checkpoint::Checkpoint, engine::Engine};
    use std::{fs, path::PathBuf};
    assert_eq!(crate::store::scope(), "opensandbox_test_juicefs");
    let root = PathBuf::from(std::env::var_os("OPENSANDBOX_STATE").unwrap());
    let engine = Engine::new().unwrap();
    let volume = engine.volume("vol-probe").join("saved");
    assert!(volume.starts_with(std::env::var_os("OPENSANDBOX_JUICEFS_ROOT").unwrap()));
    if std::env::var_os("JFS_READBACK").is_some() {
        assert_eq!(fs::read(volume.join("proof")).unwrap(), b"persistent");
        return;
    }
    fs::create_dir_all(&volume).unwrap();
    fs::write(volume.join("proof"), b"persistent").unwrap();
    crate::checkpoint::prepare_worker().unwrap();
    let cp = Checkpoint {
        origin: "probe",
        generation: 1,
        image: &engine.image,
    };
    let source = root.join("source");
    let target = root.join("clone");
    cp.save(&source, &volume, None).unwrap();
    cp.duplicate(&source, &target, false, false).unwrap();
    let original = fs::read(source.join("work.enc")).unwrap();
    // 回退路径会重新加密且随机盐不同，密文一致是走克隆路径的必要条件。
    assert_eq!(original, fs::read(target.join("work.enc")).unwrap());
    let restore = root.join("restore");
    fs::create_dir(&restore).unwrap();
    cp.load(&target, false, Some(&restore), None).unwrap();
    assert_eq!(fs::read(restore.join("proof")).unwrap(), b"persistent");
}
