//! 从环境变量读取配置。数据库地址和密码只从这里来，不写进代码或配置文件。

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use ipnet::IpNet;

pub struct Settings {
    pub database_url: String,
    pub listen: SocketAddr,
    /// 对外的访问地址，用来拼图片链接，结尾没有斜杠。
    pub public_url: String,
    /// 存放已签名清单 `catalog.json` 的目录。
    pub catalog_dir: PathBuf,
    /// 只有来自这些地址的请求，才采信其中的 `X-Forwarded-For`。
    pub trusted_proxies: Vec<IpNet>,
}

/// 空字符串当作没有设置：docker compose 会把没填的变量传成空字符串。
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

pub fn database_url() -> Result<String> {
    var("DATABASE_URL").context("没有设置环境变量 DATABASE_URL")
}

impl Settings {
    pub fn from_env() -> Result<Settings> {
        let public_url = var("AIDOCK_PUBLIC_URL").context("没有设置环境变量 AIDOCK_PUBLIC_URL")?;
        let public_url = public_url.trim().trim_end_matches('/').to_string();
        ensure!(
            public_url.starts_with("https://") || public_url.starts_with("http://localhost"),
            "AIDOCK_PUBLIC_URL 必须以 https:// 开头（本机调试可以用 http://localhost）"
        );
        Ok(Settings {
            database_url: database_url()?,
            listen: var("AIDOCK_LISTEN")
                .unwrap_or_else(|| "127.0.0.1:8080".into())
                .parse()
                .context("AIDOCK_LISTEN 应形如 127.0.0.1:8080")?,
            public_url,
            catalog_dir: var("AIDOCK_CATALOG_DIR")
                .unwrap_or_else(|| "catalog".into())
                .into(),
            trusted_proxies: parse_proxies(&var("AIDOCK_TRUSTED_PROXIES").unwrap_or_default())?,
        })
    }
}

fn parse_proxies(s: &str) -> Result<Vec<IpNet>> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<IpNet>()
                .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| {
                    anyhow::anyhow!("AIDOCK_TRUSTED_PROXIES 中的 `{s}` 不是有效的 IP 或网段")
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies() {
        assert!(parse_proxies("").unwrap().is_empty());
        let nets = parse_proxies("172.30.0.0/24, 10.0.0.1").unwrap();
        assert_eq!(nets[1], "10.0.0.1/32".parse().unwrap());
        assert!(parse_proxies("nginx").is_err());
    }
}
