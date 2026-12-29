use super::*;

pub(crate) fn read_range(key: &str, start: u64, end: u64) -> Result<RequestBuilder> {
    ensure!(start <= end, "制品范围无效");
    // 签名只在 Worker 内使用，不允许代理、对端或 NBD 获取桶凭据。
    Ok(request(Method::GET, key, &digest([]))?.header("range", format!("bytes={start}-{end}")))
}
