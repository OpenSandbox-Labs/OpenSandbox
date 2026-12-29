use super::*;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub(super) struct Request<'a> {
    pub server: &'a Server,
    pub path: &'a str,
    pub entry: &'a Entry,
    pub start: u64,
    pub end: u64,
    pub policy: &'a Value,
}
// 同时校验状态、偏移、对象总长、实际收到的字节数；不消费无上限响应。
pub(super) async fn receive(
    request: reqwest::RequestBuilder,
    start: u64,
    end: u64,
    size: u64,
) -> Result<Bytes> {
    let mut response = request.send().await?;
    let length = end - start + 1;
    ensure!(
        response.status() == Status::PARTIAL_CONTENT
            && response
                .headers()
                .get("content-range")
                .is_some_and(|v| *v == format!("bytes {start}-{end}/{size}"))
            && response.content_length().is_none_or(|n| n == length)
    );
    let mut bytes = Vec::with_capacity(length as usize);
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= length as usize);
        bytes.extend_from_slice(&chunk);
    }
    ensure!(bytes.len() == length as usize);
    Ok(bytes.into())
}
pub(super) fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
}
const WINDOW: u64 = 256 << 10;
impl Request<'_> {
    async fn valid(&self, data: &Bytes) -> bool {
        if self.entry.tree.valid(self.start, data).await {
            return true;
        }
        self.server.stats.invalid.fetch_add(1, Relaxed);
        false
    }
    fn len(&self) -> u64 {
        self.end - self.start + 1
    }
    async fn local(&self) -> Result<Bytes> {
        let verified = self.entry.verified.as_ref().context("未验证")?;
        // 不长期持有文件句柄。清理、替换或原地写入均使原有共享资格失效。
        let mut f = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(file(self.path))
            .await?;
        ensure!(unchanged(verified, &f.metadata().await?));
        f.seek(std::io::SeekFrom::Start(self.start)).await?;
        let mut b = vec![0; self.len() as usize];
        f.read_exact(&mut b).await?;
        ensure!(unchanged(verified, &f.metadata().await?));
        Ok(b.into())
    }
    pub async fn upload(&self) -> Result<Bytes> {
        let s = self.server;
        let max = self.policy["maxUploads"].as_u64().unwrap_or_default();
        ensure!(64 - s.remote.available_permits() <= max as usize);
        let rate = s.link
            * self.policy["uploadPercent"]
                .as_u64()
                .unwrap_or_default()
                .min(100)
            / 100;
        ensure!(rate > 0);
        let until = {
            let mut next = s.next_upload.lock().unwrap();
            let now = Instant::now();
            let until = (*next).max(now) + Duration::from_secs_f64(self.len() as f64 / rate as f64);
            ensure!(until - now < Duration::from_secs(15));
            *next = until;
            until
        };
        tokio::time::sleep_until(until.into()).await;
        ensure!(s.policy()["uploads"] == true);
        let bytes = self.local().await?;
        s.stats.upload.fetch_add(self.len(), Relaxed);
        Ok(bytes)
    }
    pub async fn origin(&self) -> Result<Bytes> {
        let s = self.server;
        ensure!(self.policy["originFallback"] != false);
        let _lease = control::origin_lease(&s.store, self.len()).await?;
        let req = crate::artifact::read_range(&self.path[1..], self.start, self.end)?;
        let bytes = receive(req, self.start, self.end, self.entry.size).await?;
        s.stats.origin.fetch_add(self.len(), Relaxed);
        Ok(bytes)
    }
    async fn attempt(
        &self,
        name: &str,
        request: reqwest::RequestBuilder,
        limit: u64,
    ) -> Option<Bytes> {
        let s = self.server;
        if s.failures
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|(until, _)| *until > Instant::now())
        {
            return None;
        }
        let req = request.header("range", format!("bytes={}-{}", self.start, self.end));
        let result = timeout(
            Duration::from_millis(limit),
            receive(req, self.start, self.end, self.entry.size),
        )
        .await;
        if let Ok(Ok(bytes)) = result
            && self.valid(&bytes).await
        {
            s.failures.lock().unwrap().remove(name);
            s.stats
                .peers
                .lock()
                .unwrap()
                .entry(name.into())
                .or_default()
                .bytes += self.len();
            return Some(bytes);
        }
        s.stats
            .peers
            .lock()
            .unwrap()
            .entry(name.into())
            .or_default()
            .failures += 1;
        let mut failures = s.failures.lock().unwrap();
        let strikes = failures.get(name).map_or(1, |(_, n)| (n + 1).min(6));
        failures.insert(
            name.into(),
            (
                Instant::now() + Duration::from_millis(250 << strikes),
                strikes,
            ),
        );
        None
    }
    async fn dragonfly(&self, proxy: &reqwest::Client, ip: Ipv4Addr) -> Option<Bytes> {
        let s = self.server;
        let token = random(24);
        let start = self.start / PIECE * PIECE;
        let end = start.saturating_add(PIECE).min(self.entry.size) - 1;
        let piece = {
            let mut caps = s.capabilities.lock().unwrap();
            let now = Instant::now();
            caps.retain(|_, g| g.until > now);
            if caps.len() >= 32 {
                return None;
            }
            let piece = caps
                .values()
                .find(|g| g.path == self.path && g.start == start)
                .map(|g| g.piece.clone())
                .unwrap_or_default();
            caps.insert(
                token.clone(),
                Arc::new(Grant {
                    until: now + Duration::from_secs(5),
                    path: self.path.into(),
                    start,
                    end,
                    piece: piece.clone(),
                    probe: Flight::new(),
                }),
            );
            piece
        };
        // seed 不在请求方的网络命名空间。回调使用 WG 地址，缓存标识则不随请求方变化。
        let task = crate::model::digest(
            serde_json::to_vec(&(
                "OpenSandbox/df/v2",
                &s.store.ns,
                &self.policy["zone"],
                self.path,
                PIECE,
            ))
            .ok()?,
        );
        let req = proxy
            .get(format!("http://{ip}:{PEER}{}", self.path))
            .header("x-dragonfly-content-for-calculating-task-id", task)
            .header("x-dragonfly-piece-length", PIECE)
            .header("x-dragonfly-prefetch", "false")
            .header("x-osb-grant", &token);
        let result = self.attempt("dragonfly", req, 3000).await;
        s.capabilities.lock().unwrap().remove(&token);
        if let Some(b) = result {
            s.stats.dragon.fetch_add(self.len(), Relaxed);
            return Some(b);
        }
        // 代理失败前若 seed 已完成回源，先校验已取到的数据，避免重复请求同一范围。
        let data = piece.get()?.as_ref()?;
        let b = data.slice((self.start - start) as usize..(self.end - start + 1) as usize);
        self.valid(&b).await.then_some(b)
    }
    async fn fetch(&self) -> Result<Bytes> {
        let s = self.server;
        if let Ok(b) = self.local().await
            && self.valid(&b).await
        {
            s.stats.hits.fetch_add(1, Relaxed);
            return Ok(b);
        }
        if self.policy["p2p"] == true
            && self.policy["paused"] != true
            && let Some(proxy) = &s.proxy
        {
            if let Some(peers) = self.policy["peers"][self.path]
                .as_array()
                .filter(|p| !p.is_empty())
            {
                let max = self.policy["maxSources"].as_u64().unwrap_or(1).min(16) as usize;
                // 分片轮换起点，单次请求只尝试指定数量的授权节点。
                let offset = (self.start / self.window_bytes()) as usize % peers.len();
                for v in peers.iter().cycle().skip(offset).take(max.min(peers.len())) {
                    let Some(ip) =
                        v.as_str()
                            .and_then(|v| v.parse::<Ipv4Addr>().ok())
                            .filter(|ip| {
                                ip.is_private()
                                    && s.ip.is_some_and(|local| {
                                        local.octets()[..3] == ip.octets()[..3]
                                    })
                            })
                    else {
                        continue;
                    };
                    let Some(proof) = proof::issue(
                        s,
                        self.policy,
                        ip,
                        self.path,
                        &format!("bytes={}-{}", self.start, self.end),
                    ) else {
                        continue;
                    };
                    let req = s
                        .direct
                        .get(format!("http://{ip}:{PEER}{}", self.path))
                        .header("x-osb-proof", proof);
                    if let Some(b) = self.attempt(&ip.to_string(), req, 750).await {
                        s.stats.peer.fetch_add(self.len(), Relaxed);
                        s.stats.hits.fetch_add(1, Relaxed);
                        return Ok(b);
                    }
                }
            }
            // 私有包不得进入独立于 Worker 授权策略的 Dragonfly 缓存。
            if public(self.path)
                && let Some(ip) = s.ip
                && let Some(data) = self.dragonfly(proxy, ip).await
            {
                return Ok(data);
            }
        }
        s.stats.misses.fetch_add(1, Relaxed);
        let b = self.origin().await?;
        ensure!(self.valid(&b).await, "invalid origin");
        Ok(b)
    }
    fn window_bytes(&self) -> u64 {
        // 前台缺页优先向已完成的节点取小窗口，避免在少量随机读上承担整片传输延迟。
        if super::super::background_divisor() > 1 && self.policy["peers"][self.path].is_array() {
            return WINDOW;
        }
        // Dragonfly 的最小回源粒度是 4 MiB。单个分片只交给 dfdaemon 一次，
        // 同一片内的缺页与后台请求复用校验结果。无代理的随机读保持小窗口。
        if self.server.proxy.is_some()
            && public(self.path)
            && self.policy["p2p"] == true
            && self.policy["paused"] != true
        {
            PIECE
        } else {
            WINDOW
        }
    }
    // 只在 nbdkit 边界扩大读取。对端和回源均使用真实窗口，避免按 4 KiB 争用回源租约。
    pub async fn read(&self) -> Result<Bytes> {
        let mut output = Vec::with_capacity(self.len() as usize);
        let span = self.window_bytes();
        let mut start = self.start / span * span;
        while start <= self.end {
            let end = start.saturating_add(span).min(self.entry.size) - 1;
            let window = Request {
                start,
                end,
                ..*self
            }
            .window()
            .await?;
            let from = self.start.saturating_sub(start) as usize;
            let to = (self.end.min(end) - start + 1) as usize;
            output.extend_from_slice(&window[from..to]);
            start = end + 1;
        }
        Ok(output.into())
    }
    async fn window(&self) -> Result<Bytes> {
        let s = self.server;
        let key = (self.path.to_owned(), self.start, self.end);
        let cell = {
            let mut flights = s.flights.lock().unwrap();
            if let Some((at, data)) = s.windows.lock().unwrap().get(&key)
                && at.elapsed() < Duration::from_secs(30)
            {
                s.stats.window_hits.fetch_add(1, Relaxed);
                return Ok(data.clone());
            }
            flights.retain(|_, weak| weak.strong_count() > 0);
            if let Some(cell) = flights.get(&key).and_then(Weak::upgrade) {
                cell
            } else {
                let cell = Arc::new(Flight::new());
                flights.insert(key.clone(), Arc::downgrade(&cell));
                cell
            }
        };
        // 同一窗口的并发读取只拉取一次。仅保留最近 32 MiB 已沿哈希树验证的数据。
        cell.get_or_init(|| async {
            s.stats.window_misses.fetch_add(1, Relaxed);
            let bytes = self.fetch().await.ok()?;
            let mut cache = s.windows.lock().unwrap();
            while (cache.len() >= 128
                || cache.values().map(|(_, b)| b.len()).sum::<usize>() + bytes.len() > (32 << 20))
                && let Some(old) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.0)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&old);
            }
            cache.insert(key, (Instant::now(), bytes.clone()));
            s.stats.download.fetch_add(self.len(), Relaxed);
            Some(bytes)
        })
        .await
        .clone()
        .context("读取失败")
    }
}
