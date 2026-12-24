use super::*;
#[test]
fn incremental_roundtrip() {
    let mut scope = Scope {
        key: Key {
            id: "ck-test".into(),
            root: "checkpoint-test".into(),
        },
        identity: "sid:1:image:work".into(),
        scope: [6; 32],
    };
    let mut objects = std::collections::HashMap::new();
    let mut data = vec![33; MIB as usize * 2];
    for generation in 1..=2 {
        scope.identity = format!("sid:{generation}:image:work");
        data[0] = generation;
        let mut sealed = Vec::new();
        crypt(
            &data[..],
            &mut sealed,
            &scope.identity,
            None,
            Some(&scope.key),
        )
        .unwrap();
        let (index, reused) = scope
            .split(&sealed[..], |id, b| {
                Ok(objects.insert(id.to_owned(), b.to_vec()).is_some())
            })
            .unwrap();
        assert_eq!(reused, if generation == 1 { 0 } else { 2 });
        let mut restored = Vec::new();
        scope
            .join(&index, &mut restored, |id| Ok(objects[id].clone()))
            .unwrap();
        assert_eq!(restored, sealed);
        assert!(
            scope
                .join(&index, io::sink(), |id| {
                    let mut damaged = objects[id].clone();
                    damaged[33] ^= 1;
                    Ok(damaged)
                })
                .is_err()
        );
        assert!(
            scope
                .join(&index[..index.len() - 32], io::sink(), |id| Ok(
                    objects[id].clone()
                ))
                .is_err()
        );
    }
    let blob = scope.seal(b"isolated").unwrap();
    scope.scope = [7; 32];
    assert_ne!(blob, scope.seal(b"isolated").unwrap());
    assert!(scope.open(&blob).is_err());
}
