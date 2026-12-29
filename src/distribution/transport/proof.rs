use super::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

type ManifestId = [u8; 32];
static GRANTS: LazyLock<Mutex<HashMap<String, Vec<ManifestId>>>> = LazyLock::new(Mutex::default);

pub(super) fn forget(path: &str) {
    GRANTS.lock().unwrap().remove(path);
}

// 清单签名是公开信息，只证明收发双方有相同的验签结果，不作为共享密钥。
// 把镜像和签名都纳入标识，避免拥有同一包的其他镜像获得访问权。
pub(super) fn register(m: &super::super::Manifest, signature: &str) -> Result<()> {
    let mut hash = Sha256::new();
    hash.update(m.image.as_bytes());
    hash.update(hex::decode(signature)?);
    let manifest: ManifestId = hash.finalize().into();
    let mut map = GRANTS.lock().unwrap();
    for p in &m.packs {
        let ids = map.entry(key(&m.scope, p)?).or_default();
        if !ids.contains(&manifest) {
            if ids.len() == 8 {
                ids.remove(0);
            }
            ids.push(manifest)
        }
    }
    Ok(())
}

#[derive(serde::Serialize, Clone, Copy)]
struct Endpoint<'a> {
    node: &'a str,
    instance: &'a str,
    zone: &'a str,
    ip: Ipv4Addr,
}

struct Session<'a> {
    key: &'a [u8],
    namespace: &'a str,
    from: Endpoint<'a>,
    to: Endpoint<'a>,
}

fn registered<'a>(policy: &'a Value, ip: Ipv4Addr) -> Option<Endpoint<'a>> {
    let peer = &policy["peerIdentities"][ip.to_string()];
    let zone = peer["zone"].as_str()?;
    if zone != policy["zone"].as_str()? && policy["crossZone"] != true {
        return None;
    }
    Some(Endpoint {
        ip,
        zone,
        node: peer["node"].as_str()?,
        instance: peer["instance"].as_str()?,
    })
}
impl<'a> Session<'a> {
    // 身份只取自本机 Store 和控制面同池在线节点快照，不接受请求方自报的节点或可用区。
    fn new(s: &'a Server, policy: &'a Value, ip: Ipv4Addr, outbound: bool) -> Option<Self> {
        let local = Endpoint {
            node: &s.store.node,
            instance: &s.store.instance,
            zone: policy["zone"].as_str()?,
            ip: s.ip?,
        };
        let peer = registered(policy, ip)?;
        let (from, to) = if outbound {
            (local, peer)
        } else {
            (peer, local)
        };
        if s.store.worker_key.is_empty() {
            return None;
        }
        Some(Self {
            key: s.store.worker_key.as_bytes(),
            namespace: &s.store.ns,
            from,
            to,
        })
    }
    fn tag(&self, manifest: &ManifestId, path: &str, range: &str, ts: u64) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key).unwrap();
        mac.update(b"OpenSandbox/peer/v3\0");
        mac.update(
            &serde_json::to_vec(&(
                self.namespace,
                self.from,
                self.to,
                "GET",
                path,
                range,
                ts,
                manifest,
            ))
            .unwrap(),
        );
        hex::encode(mac.finalize().into_bytes())
    }
    fn issue(&self, path: &str, range: &str, ts: u64) -> Option<String> {
        let ids = GRANTS.lock().unwrap().get(path)?.clone();
        let tags = ids
            .iter()
            .map(|id| self.tag(id, path, range, ts))
            .collect::<Vec<_>>()
            .join(",");
        Some(format!("{ts}:{tags}"))
    }
    fn allows(&self, h: &HeaderMap, path: &str, now: u64) -> bool {
        let Some((ts, tags)) = h
            .get("x-osb-proof")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split_once(':'))
        else {
            return false;
        };
        let Ok(ts) = ts.parse::<u64>() else {
            return false;
        };
        if ts.abs_diff(now) > 15 || tags.len() > 8 * 65 {
            return false;
        }
        let Some(range) = h.get("range").and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some(ids) = GRANTS.lock().unwrap().get(path).cloned() else {
            return false;
        };
        ids.iter().any(|id| {
            let expected = self.tag(id, path, range, ts);
            tags.split(',')
                .any(|v| bool::from(expected.as_bytes().ct_eq(v.as_bytes())))
        })
    }
}
pub(super) fn issue(
    s: &Server,
    policy: &Value,
    ip: Ipv4Addr,
    path: &str,
    range: &str,
) -> Option<String> {
    Session::new(s, policy, ip, true)?.issue(path, range, crate::model::now() as u64)
}
pub(super) fn allows(s: &Server, policy: &Value, h: &HeaderMap, path: &str, ip: Ipv4Addr) -> bool {
    Session::new(s, policy, ip, false)
        .is_some_and(|session| session.allows(h, path, crate::model::now() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_registered_identity_and_zone() {
        let ip = "10.0.0.1".parse().unwrap();
        let mut p = json!({"zone":"a","peerIdentities":{"10.0.0.1":{"zone":"b","node":"peer","instance":"one"}}});
        assert!(registered(&p, ip).is_none());
        p["crossZone"] = json!(true);
        assert!(registered(&p, ip).is_some());
        assert!(registered(&p, "10.0.0.2".parse().unwrap()).is_none());
    }
    #[test]
    fn proof_binds_both_nodes_manifest_namespace_range_and_expiry() {
        let path = "/distribution/v2/public/packs/test.erofs";
        let other = "/distribution/v2/private/packs/test.erofs";
        for p in [path, other] {
            GRANTS.lock().unwrap().insert(p.into(), vec![[1; 32]]);
        }
        let from = Endpoint {
            ip: "10.0.0.2".parse().unwrap(),
            node: "reader",
            instance: "a",
            zone: "east",
        };
        let to = Endpoint {
            ip: "10.0.0.3".parse().unwrap(),
            node: "seed",
            instance: "b",
            zone: "east",
        };
        let session = Session {
            key: b"test-only",
            namespace: "ns",
            from,
            to,
        };
        let proof = session.issue(path, "bytes=0-4095", 100).unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-osb-proof", proof.parse().unwrap());
        h.insert("range", "bytes=0-4095".parse().unwrap());
        assert!(session.allows(&h, path, 100));
        assert!(!session.allows(&h, path, 116));
        assert!(!session.allows(&h, path, 84));
        assert!(!session.allows(&h, other, 100));
        for wrong in [
            Session {
                key: &[1; 32],
                ..session
            },
            Session {
                namespace: "other",
                ..session
            },
            Session {
                from: Endpoint {
                    zone: "west",
                    ..from
                },
                ..session
            },
            Session {
                from: Endpoint {
                    instance: "replaced",
                    ..from
                },
                ..session
            },
            Session {
                to: Endpoint {
                    node: "other",
                    ..to
                },
                ..session
            },
            Session {
                to: Endpoint { ip: from.ip, ..to },
                ..session
            },
        ] {
            assert!(!wrong.allows(&h, path, 100));
        }
        h.insert("range", "bytes=0-4096".parse().unwrap());
        assert!(!session.allows(&h, path, 100));
        h.insert("range", "bytes=0-4095".parse().unwrap());
        GRANTS.lock().unwrap().insert(path.into(), vec![[2; 32]]);
        assert!(!session.allows(&h, path, 100));
        for p in [path, other] {
            GRANTS.lock().unwrap().remove(p);
        }
    }
}
