//! 识别真实 IP，以及按 IP 限流。IP 只留在内存里计数，不写入数据库（管理员登录日志除外）。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use ipnet::IpNet;

use crate::App;
use crate::error::{AppError, Result};

/// 请求方的真实 IP。
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<Arc<App>> for ClientIp {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self> {
        let ConnectInfo(peer) = ConnectInfo::<SocketAddr>::from_request_parts(parts, app)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        Ok(ClientIp(real_ip(
            peer.ip(),
            &parts.headers,
            &app.trusted_proxies,
        )))
    }
}

/// 直接连接方不是受信任的代理时，忽略 `X-Forwarded-For`（任何人都能伪造它）。
/// 是的话从右往左找第一个不受信任的地址：右边的由我们自己的代理写入，左边的可能是伪造的。
fn real_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let is_trusted = |ip: &IpAddr| trusted.iter().any(|n| n.contains(ip));
    let mut ip = peer.to_canonical();
    if !is_trusted(&ip) {
        return ip;
    }
    let values: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    for part in values.iter().rev().flat_map(|v| v.rsplit(',')) {
        let Ok(next) = part.trim().parse::<IpAddr>() else {
            break;
        };
        ip = next.to_canonical();
        if !is_trusted(&ip) {
            break;
        }
    }
    ip
}

/// 固定时间窗口限流。计数在内存里，重启后清零；只适用于单实例部署。
pub struct RateLimiter {
    limit: u32,
    window: Duration,
    hits: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

/// 记录的 IP 超过这个数量时，先清理过期的；仍然超过就全部清空，避免占满内存。
const MAX_TRACKED: usize = 50_000;

impl RateLimiter {
    pub fn new(limit: u32, window: Duration) -> RateLimiter {
        RateLimiter {
            limit,
            window,
            hits: Mutex::default(),
        }
    }

    pub fn check(&self, ip: IpAddr) -> Result<()> {
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<()> {
        let mut hits = self.hits.lock().unwrap();
        if hits.len() >= MAX_TRACKED {
            hits.retain(|_, (start, _)| now.duration_since(*start) < self.window);
            if hits.len() >= MAX_TRACKED {
                hits.clear();
            }
        }
        let (start, count) = hits.entry(limit_key(ip)).or_insert((now, 0));
        if now.duration_since(*start) >= self.window {
            (*start, *count) = (now, 0);
        }
        if *count >= self.limit {
            return Err(AppError::rate_limited());
        }
        *count += 1;
        Ok(())
    }
}

/// 一个用户通常能用整个 /64 的 IPv6 地址，所以按 /64 计数。
fn limit_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn forwarded_for_is_only_trusted_from_proxies() {
        let trusted = ["10.0.0.0/8".parse().unwrap()];
        let real = |peer: &str, xff: &[&str]| {
            let mut h = HeaderMap::new();
            for v in xff {
                h.append("x-forwarded-for", v.parse().unwrap());
            }
            real_ip(ip(peer), &h, &trusted).to_string()
        };
        // 不是代理：忽略伪造的头
        assert_eq!(real("1.2.3.4", &["9.9.9.9"]), "1.2.3.4");
        assert_eq!(real("10.0.0.1", &["1.2.3.4"]), "1.2.3.4");
        // 左边是客户端自己伪造的
        assert_eq!(real("10.0.0.1", &["9.9.9.9, 1.2.3.4"]), "1.2.3.4");
        assert_eq!(
            real("10.0.0.1", &["9.9.9.9", "1.2.3.4, 10.0.0.2"]),
            "1.2.3.4"
        );
        assert_eq!(real("::ffff:10.0.0.1", &["1.2.3.4"]), "1.2.3.4");
        // 没有头或内容不对：退回到代理的地址
        assert_eq!(real("10.0.0.1", &[]), "10.0.0.1");
        assert_eq!(real("10.0.0.1", &["unknown"]), "10.0.0.1");
    }

    #[test]
    fn limits_per_ip_and_window() {
        let l = RateLimiter::new(2, Duration::from_secs(60));
        let t = Instant::now();
        assert!(l.check_at(ip("1.1.1.1"), t).is_ok());
        assert!(l.check_at(ip("1.1.1.1"), t).is_ok());
        assert!(l.check_at(ip("1.1.1.1"), t).is_err());
        assert!(l.check_at(ip("2.2.2.2"), t).is_ok());
        assert!(
            l.check_at(ip("1.1.1.1"), t + Duration::from_secs(60))
                .is_ok()
        );

        assert!(l.check_at(ip("2001:db8::1"), t).is_ok());
        assert!(l.check_at(ip("2001:db8::2"), t).is_ok());
        assert!(l.check_at(ip("2001:db8::3"), t).is_err());
        assert!(l.check_at(ip("2001:db8:0:1::1"), t).is_ok());
    }
}
