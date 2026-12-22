//! 下载器：多镜像依次尝试、断点续传、SHA-256 校验。
//!
//! * 网络请求自动遵循系统代理（macOS 系统设置、Windows Internet 选项），也认 `HTTPS_PROXY` 等环境变量。
//! * 只允许 https，重定向后的地址也必须是 https。
//! * 未完成的下载保存在 `<目标>.part`，下次从断点继续；服务器给出强 ETag 或 Last-Modified 时，
//!   用 `If-Range` 确保续传的是同一个文件，文件变了会自动从头下载。

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::msstore::stable_url;

/// 每个地址最多尝试的次数（网络中断、服务器 5xx 时重试）。
const ATTEMPTS_PER_URL: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("无法初始化网络组件：{0}")]
    Client(String),
    #[error("没有可用的下载地址")]
    NoUrl,
    #[error("下载失败，已尝试所有地址：\n{0}")]
    AllFailed(String),
    #[error("查询最新版本失败，请检查网络后重试：{0}")]
    VersionApi(String),
    #[error("读写下载文件失败：{0}")]
    Io(#[from] io::Error),
}

/// 下载进度：已下载字节数、总字节数（服务器未告知时为 `None`）。
pub type ProgressFn<'a> = &'a (dyn Fn(u64, Option<u64>) + Send + Sync);

pub struct Downloader {
    client: reqwest::Client,
    https_only: bool,
}

/// [`Downloader::probe`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// 文件大小；服务器没有给出时为 `None`。
    pub size: Option<u64>,
    /// 返回的是网页而不是文件，多半是下载地址失效后跳到了别的页面。
    pub html: bool,
}

/// 单次尝试的失败类型：可重试（网络中断、5xx）或换下一个地址（404、校验失败）。
enum Failure {
    Retry(String),
    NextUrl(String),
}

/// 续传所需的元数据，与 `.part` 文件放在一起。
#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct PartMeta {
    url: String,
    validator: Option<String>,
    total: Option<u64>,
}

impl Downloader {
    pub fn new() -> Result<Downloader, DownloadError> {
        Self::build(true, concat!("AIDock/", env!("CARGO_PKG_VERSION")))
    }

    /// 指定 User-Agent，巡检用。
    pub fn with_user_agent(agent: &str) -> Result<Downloader, DownloadError> {
        Self::build(true, agent)
    }

    /// 测试用：允许 http（本地模拟服务器）。
    #[cfg(test)]
    pub(crate) fn insecure_for_tests() -> Downloader {
        Self::build(false, "test").unwrap()
    }

    fn build(https_only: bool, agent: &str) -> Result<Downloader, DownloadError> {
        ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .user_agent(agent)
            .connect_timeout(Duration::from_secs(15))
            // 两次收到数据之间最多等待的时间；大文件整体耗时不受限制
            .read_timeout(Duration::from_secs(60))
            .https_only(https_only)
            .build()
            .map_err(|e| DownloadError::Client(e.to_string()))?;
        Ok(Downloader { client, https_only })
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// 查询文件当前的 ETag（没有时用 Last-Modified），用来判断文件是否有更新。
    pub async fn etag(&self, url: &str) -> Option<String> {
        // 有的下载接口不支持 HEAD（例如 Kimi 返回 405），改用只取 1 个字节的 GET
        let get = self.client.get(url).header(RANGE, "bytes=0-0");
        for req in [self.client.head(url), get] {
            let r = tokio::time::timeout(Duration::from_secs(20), req.send())
                .await
                .ok()?
                .ok()?;
            if r.status().is_success() {
                return strong_validator(r.headers());
            }
        }
        None
    }

    /// 查询文件大小（字节）。
    pub async fn size(&self, url: &str) -> Option<u64> {
        self.probe(url).await.ok()?.size
    }

    /// 检查下载地址能否访问。只取 1 个字节，从 `Content-Range` 里读总大小。
    pub async fn probe(&self, url: &str) -> Result<Probe, String> {
        let req = self.client.get(url).header(RANGE, "bytes=0-0");
        let r = tokio::time::timeout(Duration::from_secs(20), req.send())
            .await
            .map_err(|_| "连接超时".to_string())?
            .map_err(|e| describe(&e.without_url()))?;
        let header = |name| r.headers().get(name).and_then(|v| v.to_str().ok());
        let size = match r.status() {
            StatusCode::PARTIAL_CONTENT => header(CONTENT_RANGE)
                .and_then(|v| v.rsplit('/').next())
                .and_then(|v| v.trim().parse().ok()),
            StatusCode::OK => r.content_length(),
            s => return Err(format!("服务器返回 {s}")),
        };
        Ok(Probe {
            size,
            html: header(CONTENT_TYPE).is_some_and(|t| t.starts_with("text/html")),
        })
    }

    /// 读取一个小文件，超过 `max` 字节时放弃。整体时限由调用方控制。
    pub(crate) async fn small(&self, url: &str, max: usize) -> Result<Vec<u8>, String> {
        read_small(self.client.get(url), max).await
    }

    /// 提交一段 JSON，不关心返回的内容。整体时限由调用方控制。
    pub(crate) async fn post(&self, url: &str, json: Vec<u8>) -> Result<(), String> {
        self.client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .body(json)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map(drop)
            .map_err(|e| describe(&e.without_url()))
    }

    /// 读取厂商版本接口返回的 JSON。
    pub async fn json(&self, url: &str) -> Result<serde_json::Value, DownloadError> {
        self.query(|| self.client.get(url)).await
    }

    /// 提交一段 JSON，读取返回的 JSON。只用于查询，失败时会重复提交。
    pub(crate) async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, DownloadError> {
        let body = body.to_string();
        self.query(|| {
            self.client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone())
        })
        .await
    }

    async fn query(
        &self,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<serde_json::Value, DownloadError> {
        const MAX: usize = 4 * 1024 * 1024;
        let once = async || -> Result<serde_json::Value, String> {
            let body = read_small(request(), MAX).await?;
            serde_json::from_slice(&body).map_err(|e| format!("不是有效的 JSON：{e}"))
        };
        let mut last = String::new();
        for i in 0..ATTEMPTS_PER_URL {
            if i > 0 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            match tokio::time::timeout(Duration::from_secs(20), once()).await {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(e)) => last = e,
                Err(_) => last = "连接超时".into(),
            }
        }
        Err(DownloadError::VersionApi(last))
    }

    /// 依次尝试 `urls`，下载到 `dest`，返回文件的 SHA-256（小写十六进制）。
    ///
    /// 给出 `sha256` 时，校验不一致的文件会被删除，并换下一个地址。
    pub async fn download(
        &self,
        urls: &[String],
        dest: &Path,
        sha256: Option<&str>,
        progress: ProgressFn<'_>,
    ) -> Result<String, DownloadError> {
        if urls.is_empty() {
            return Err(DownloadError::NoUrl);
        }
        if let Some(dir) = dest.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let part = with_suffix(dest, ".part");
        let meta = with_suffix(dest, ".part.json");
        let mut errors = Vec::new();

        'urls: for url in urls {
            if self.https_only && !url.starts_with("https://") {
                errors.push(format!("{url}：不是 https 地址，已拒绝"));
                continue;
            }
            let shown = stable_url(url);
            let mut last = String::new();
            for attempt in 0..ATTEMPTS_PER_URL {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
                }
                match self.try_once(url, &part, &meta, progress).await {
                    Ok(()) => {
                        let actual = sha256_file(&part).await?;
                        if let Some(expected) = sha256
                            && !actual.eq_ignore_ascii_case(expected)
                        {
                            remove_quietly(&part).await;
                            remove_quietly(&meta).await;
                            errors.push(format!(
                                "{shown}：文件校验失败（期望 {expected}，实际 {actual}）"
                            ));
                            continue 'urls;
                        }
                        remove_quietly(&meta).await;
                        tokio::fs::rename(&part, dest).await?;
                        return Ok(actual);
                    }
                    Err(Failure::NextUrl(msg)) => {
                        errors.push(format!("{shown}：{msg}"));
                        continue 'urls;
                    }
                    Err(Failure::Retry(msg)) => last = msg,
                }
            }
            errors.push(format!("{shown}：{last}"));
        }
        Err(DownloadError::AllFailed(errors.join("\n")))
    }

    async fn try_once(
        &self,
        url: &str,
        part: &Path,
        meta_path: &Path,
        progress: ProgressFn<'_>,
    ) -> Result<(), Failure> {
        // 有同一地址、带校验信息的未完成下载时才续传
        let saved: Option<PartMeta> = tokio::fs::read(meta_path)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let mut existing = match tokio::fs::metadata(part).await {
            Ok(m) => m.len(),
            Err(_) => 0,
        };
        let resume = saved
            .as_ref()
            .filter(|m| m.url == stable_url(url) && existing > 0)
            .and_then(|m| m.validator.as_deref().map(|v| (v, m.total)));
        let mut req = self.client.get(url);
        match resume {
            Some((_, Some(total))) if total == existing => return Ok(()),
            Some((validator, _)) => {
                req = req
                    .header(RANGE, format!("bytes={existing}-"))
                    .header(IF_RANGE, validator);
            }
            None => existing = 0,
        }
        let resp = req
            .send()
            .await
            .map_err(|e| Failure::Retry(describe(&e.without_url())))?;
        let status = resp.status();

        let append = match status {
            StatusCode::PARTIAL_CONTENT if existing > 0 => {
                let start = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(content_range_start);
                if start != Some(existing) {
                    // 服务器返回的区间和本地不符，丢弃已下载部分从头开始
                    remove_quietly(part).await;
                    remove_quietly(meta_path).await;
                    return Err(Failure::Retry("续传区间不一致，将重新下载".into()));
                }
                true
            }
            StatusCode::OK => false,
            StatusCode::RANGE_NOT_SATISFIABLE => {
                remove_quietly(part).await;
                remove_quietly(meta_path).await;
                return Err(Failure::Retry("续传失败，将重新下载".into()));
            }
            s if s == StatusCode::REQUEST_TIMEOUT || s == StatusCode::TOO_MANY_REQUESTS => {
                return Err(Failure::Retry(format!("服务器繁忙（{s}）")));
            }
            s if s.is_server_error() => return Err(Failure::Retry(format!("服务器错误（{s}）"))),
            s => return Err(Failure::NextUrl(format!("服务器返回 {s}"))),
        };
        if !append {
            existing = 0;
        }

        let validator = strong_validator(resp.headers());
        let total = resp.content_length().map(|n| n + existing);
        let meta = PartMeta {
            url: stable_url(url).to_string(),
            validator,
            total,
        };
        let meta_bytes = serde_json::to_vec(&meta).map_err(|e| Failure::Retry(e.to_string()))?;
        tokio::fs::write(meta_path, meta_bytes)
            .await
            .map_err(|e| Failure::NextUrl(format!("无法写入下载目录：{e}")))?;

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(part)
            .await
            .map_err(|e| Failure::NextUrl(format!("无法写入下载目录：{e}")))?;

        let mut done = existing;
        progress(done, total);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| Failure::Retry(describe(&e.without_url())))?;
            if total.is_some_and(|t| done + chunk.len() as u64 >= t) {
                // 下完就不能取消了，写入最后一块前让出一次，保证之前的取消请求已被处理
                tokio::task::yield_now().await;
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| Failure::NextUrl(format!("写入文件失败：{e}")))?;
            done += chunk.len() as u64;
            progress(done, total);
        }
        file.flush()
            .await
            .map_err(|e| Failure::NextUrl(format!("写入文件失败：{e}")))?;
        if let Some(total) = total
            && done != total
        {
            return Err(Failure::Retry(format!(
                "连接中断（已下载 {done} / {total} 字节）"
            )));
        }
        Ok(())
    }
}

/// rustls 需要进程级的加密实现；与 tauri-plugin-updater 一样使用 ring。
///
/// ring 不支持后量子密钥交换，因此被 rustls 标为弃用；换成 aws-lc-rs 需要在 Windows 上
/// 额外安装 cmake 和 NASM 才能编译。下载内容另有 SHA-256 或厂商签名校验，暂时沿用 ring。
#[allow(deprecated)]
pub(crate) fn ensure_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // 只有在别处已安装时才会失败，那正是我们想要的结果
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

async fn read_small(req: reqwest::RequestBuilder, max: usize) -> Result<Vec<u8>, String> {
    let r = req.send().await;
    let r = r
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| describe(&e.without_url()))?;
    let mut body = Vec::new();
    let mut stream = r.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.map_err(|e| describe(&e.without_url()))?);
        if body.len() > max {
            return Err("内容过大".into());
        }
    }
    Ok(body)
}

/// 把网络错误转成用户看得懂的话。
fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "连接超时".into()
    } else if e.is_connect() {
        "无法连接服务器".into()
    } else if e.is_redirect() {
        "下载地址重定向异常（可能跳转到了非 https 地址）".into()
    } else {
        format!("网络错误：{e}")
    }
}

/// 只接受强校验值：弱 ETag（`W/` 开头）不能用于 `If-Range`。
fn strong_validator(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let etag = headers.get(ETAG).and_then(|v| v.to_str().ok());
    match etag {
        Some(e) if !e.starts_with("W/") => Some(e.to_string()),
        _ => headers
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
    }
}

/// 解析 `Content-Range: bytes 100-199/200` 的起始位置。
fn content_range_start(v: &str) -> Option<u64> {
    v.strip_prefix("bytes ")?
        .split('-')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// 删除没有下载完的部分。
pub(crate) fn remove_partial(dest: &Path) {
    for suffix in [".part", ".part.json"] {
        let _ = std::fs::remove_file(with_suffix(dest, suffix));
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

async fn remove_quietly(path: &Path) {
    let _ = tokio::fs::remove_file(path).await;
}

/// 计算文件的 SHA-256（小写十六进制）。
pub async fn sha256_file(path: &Path) -> io::Result<String> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex(&hasher.finalize()))
    })
    .await
    .map_err(io::Error::other)?
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
pub(crate) mod test_server {
    //! 测试用的最小 HTTP 服务器：支持 Range、If-Range，可模拟断线、错误码和不支持续传的服务器。

    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub struct Route {
        pub status: u16,
        pub body: Vec<u8>,
        pub etag: Option<String>,
        /// 发送这么多字节后断开连接（模拟网络中断），只生效一次。
        pub cut_after: Option<usize>,
        /// 忽略 Range 请求头，总是返回完整内容。
        pub ignore_range: bool,
    }

    impl Route {
        pub fn ok(body: &[u8]) -> Route {
            Route {
                status: 200,
                body: body.to_vec(),
                etag: Some("\"v1\"".into()),
                cut_after: None,
                ignore_range: false,
            }
        }
        pub fn status(status: u16) -> Route {
            Route {
                status,
                body: Vec::new(),
                etag: None,
                cut_after: None,
                ignore_range: false,
            }
        }
    }

    /// 收到的请求：`(路径, Range 请求头)`。
    pub type RequestLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

    pub struct Server {
        pub base: String,
        pub requests: RequestLog,
    }

    pub fn start(routes: HashMap<&'static str, Route>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = Arc::new(Mutex::new(routes));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut range = None;
                let mut if_range = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap_or((&h, ""));
                    match k.to_ascii_lowercase().as_str() {
                        "range" => range = Some(v.trim().to_string()),
                        "if-range" => if_range = Some(v.trim().to_string()),
                        _ => {}
                    }
                }
                log.lock().unwrap().push((path.clone(), range.clone()));
                let route = routes.lock().unwrap().get(path.as_str()).cloned();
                let Some(route) = route else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                };
                if route.status != 200 {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        route.status
                    );
                    continue;
                }
                let start = range
                    .as_deref()
                    .filter(|_| !route.ignore_range)
                    .filter(|_| if_range.is_none() || if_range == route.etag)
                    .and_then(|r| r.strip_prefix("bytes="))
                    .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok());
                let total = route.body.len();
                let mut head = match start {
                    Some(s) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{}/{total}\r\nContent-Length: {}\r\n",
                        total - 1,
                        total - s
                    ),
                    None => format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n"),
                };
                if let Some(e) = &route.etag {
                    head.push_str(&format!("ETag: {e}\r\n"));
                }
                head.push_str("Connection: close\r\n\r\n");
                let body = &route.body[start.unwrap_or(0)..];
                let _ = stream.write_all(head.as_bytes());
                if let Some(n) = route.cut_after {
                    let _ = stream.write_all(&body[..n.min(body.len())]);
                    // 只断一次，下次请求正常返回
                    routes
                        .lock()
                        .unwrap()
                        .get_mut(path.as_str())
                        .unwrap()
                        .cut_after = None;
                } else {
                    let _ = stream.write_all(body);
                }
                let _ = stream.flush();
                // 读完剩余数据再关闭，避免客户端收到 RST
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let _ = reader.get_mut().read(&mut [0u8; 1]);
            }
        });
        Server { base, requests }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::test_server::{Route, start};
    use super::*;

    fn sha(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    fn body() -> Vec<u8> {
        (0..200_000u32).map(|i| (i % 251) as u8).collect()
    }

    fn noop(_: u64, _: Option<u64>) {}

    #[tokio::test]
    async fn downloads_and_verifies() {
        let data = body();
        let server = start(HashMap::from([("/f", Route::ok(&data))]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        let got = Downloader::insecure_for_tests()
            .download(
                &[format!("{}/f", server.base)],
                &dest,
                Some(&sha(&data)),
                &noop,
            )
            .await
            .unwrap();
        assert_eq!(got, sha(&data));
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!with_suffix(&dest, ".part").exists());
        assert!(!with_suffix(&dest, ".part.json").exists());
    }

    #[tokio::test]
    async fn falls_back_to_next_mirror() {
        let data = body();
        let server = start(HashMap::from([
            ("/missing", Route::status(404)),
            ("/tampered", Route::ok(b"evil")),
            ("/good", Route::ok(&data)),
        ]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        let urls: Vec<String> = ["/missing", "/tampered", "/good"]
            .iter()
            .map(|p| format!("{}{p}", server.base))
            .collect();
        Downloader::insecure_for_tests()
            .download(&urls, &dest, Some(&sha(&data)), &noop)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn rejects_when_every_mirror_is_bad() {
        let server = start(HashMap::from([("/tampered", Route::ok(b"evil"))]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        let err = Downloader::insecure_for_tests()
            .download(
                &[format!("{}/tampered", server.base)],
                &dest,
                Some(&sha(b"good")),
                &noop,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("校验失败"), "{err}");
        assert!(!dest.exists());
        assert!(!with_suffix(&dest, ".part").exists());
    }

    #[tokio::test]
    async fn resumes_after_connection_drop() {
        let data = body();
        let mut route = Route::ok(&data);
        route.cut_after = Some(70_000);
        let server = start(HashMap::from([("/f", route)]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        Downloader::insecure_for_tests()
            .download(
                &[format!("{}/f", server.base)],
                &dest,
                Some(&sha(&data)),
                &noop,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        let reqs = server.requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[1].1.as_deref(), Some("bytes=70000-"));
    }

    #[tokio::test]
    async fn restarts_when_server_ignores_range() {
        let data = body();
        let mut route = Route::ok(&data);
        route.cut_after = Some(50_000);
        route.ignore_range = true;
        let server = start(HashMap::from([("/f", route)]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        Downloader::insecure_for_tests()
            .download(
                &[format!("{}/f", server.base)],
                &dest,
                Some(&sha(&data)),
                &noop,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn does_not_resume_a_different_url() {
        let data = body();
        let server = start(HashMap::from([("/f", Route::ok(&data))]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");
        // 残留的是别的地址下载了一半的文件
        std::fs::write(with_suffix(&dest, ".part"), b"leftover").unwrap();
        std::fs::write(
            with_suffix(&dest, ".part.json"),
            serde_json::to_vec(&PartMeta {
                url: "https://other.example/f".into(),
                validator: Some("\"v1\"".into()),
                total: None,
            })
            .unwrap(),
        )
        .unwrap();
        Downloader::insecure_for_tests()
            .download(
                &[format!("{}/f", server.base)],
                &dest,
                Some(&sha(&data)),
                &noop,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert_eq!(server.requests.lock().unwrap()[0].1, None);
    }

    #[tokio::test]
    async fn refuses_plain_http_in_production() {
        let dir = tempfile::tempdir().unwrap();
        let err = Downloader::new()
            .unwrap()
            .download(
                &["http://127.0.0.1:9/f".into()],
                &dir.path().join("f"),
                None,
                &noop,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DownloadError::AllFailed(_)), "{err}");
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(content_range_start("bytes 100-199/200"), Some(100));
        assert_eq!(content_range_start("bytes */200"), None);
    }
}
