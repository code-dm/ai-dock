//! 巡检：每个工具的版本接口和下载地址能不能访问。只取元数据或 1 个字节，不下载安装包。
//!
//! 只报告问题，不改清单。

use std::collections::BTreeMap;
use std::time::Duration;

use aidock_core::download::Downloader;
use aidock_core::engine::Engine;
use aidock_core::env::Arch;
use aidock_core::types::{Platform, Recipe, SignedCatalog, Source};
use aidock_core::{msstore, npm};
use anyhow::{Result, bail};

/// 对外请求只说明自己是链接检查工具，不带项目信息。
const USER_AGENT: &str = "link-checker/1.0";
/// 桌面应用的安装包至少几十 MB，比这还小多半是错误页面。
const MIN_SIZE: u64 = 1024 * 1024;
const ATTEMPTS: u32 = 3;
/// 清单每周重新签名一次，有效期 30 天；剩余不到这么多天说明重新签名没有正常进行。
const MIN_DAYS_LEFT: i64 = 14;

pub fn run(recipes: &[Recipe], catalog_url: Option<&str>) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let failed = rt.block_on(check_all(recipes, catalog_url))?;
    if failed.is_empty() {
        println!("\n全部正常");
        return Ok(());
    }
    println!("\n### 有 {} 项异常\n", failed.len());
    for f in &failed {
        println!("- {f}");
    }
    println!(
        "\n请到官网确认下载地址是否有变动，再修改 `recipes/` 里对应的文件；合并到 main 后会自动发布新清单。\
         如果只是一时连不上，重新运行一次即可。"
    );
    bail!("巡检发现 {} 项异常", failed.len());
}

async fn check_all(recipes: &[Recipe], catalog_url: Option<&str>) -> Result<Vec<String>> {
    let mut failed = Vec::new();
    let mut report = |what: String, result: Result<String, String>| match result {
        Ok(detail) => println!("- 正常 {what}：{detail}"),
        Err(e) => {
            println!("- **异常** {what}：{e}");
            failed.push(format!("{what}：{e}"));
        }
    };
    println!("## 工具巡检\n");
    // 两种架构常常用同一个地址，不重复请求
    let mut seen = BTreeMap::new();
    for platform in [Platform::Macos, Platform::Windows] {
        for arch in [Arch::Arm64, Arch::X64] {
            let engine =
                Engine::for_target(Downloader::with_user_agent(USER_AGENT)?, platform, arch);
            let dl = Downloader::with_user_agent(USER_AGENT)?;
            for r in recipes {
                let Some(pr) = r.platforms.get(platform) else {
                    continue;
                };
                let what = format!("{}（{} {arch}）", r.name, platform.as_str());
                if let Source::Npm { package, version } = &pr.source {
                    if seen.insert(package.clone(), ()).is_none() {
                        let result = check_npm(&dl, package, version.as_deref()).await;
                        report(format!("{}（npm）", r.name), result);
                    }
                    continue;
                }
                match engine.package_url(r).await {
                    Err(e) => report(what, Err(one_line(&e.to_string()))),
                    Ok((None, _)) => report(what, Err("清单里没有下载地址".into())),
                    Ok((Some(url), version)) => {
                        if seen.insert(url.clone(), ()).is_none() {
                            let result = check_package(&dl, &url).await;
                            let version = version.map(|v| format!("{v}，")).unwrap_or_default();
                            report(what, result.map(|d| format!("{version}{d}")));
                        }
                    }
                }
            }
        }
    }
    // 只查商店目录：取下载地址的接口用微软自己的根证书，这里（Linux）不信任它
    let dl = Downloader::with_user_agent(USER_AGENT)?;
    for r in recipes {
        if let Some(pr) = &r.platforms.windows
            && let Source::MsStore { product_id, .. } = &pr.source
            && let Some(id) = &pr.verify.msix_identity
        {
            let found = msstore::category(&dl, product_id, &id.name).await;
            report(
                format!("{}（微软商店备用下载）", r.name),
                found
                    .map(|_| "已上架".into())
                    .map_err(|e| one_line(&e.to_string())),
            );
        }
    }
    if let Some(url) = catalog_url {
        report("在线工具清单".into(), check_catalog(&dl, url).await);
    }
    Ok(failed)
}

async fn check_npm(
    dl: &Downloader,
    package: &str,
    version: Option<&str>,
) -> Result<String, String> {
    let url = format!(
        "{}/{package}/{}",
        npm::registry().trim_end_matches('/'),
        version.unwrap_or("latest")
    );
    let info = dl.json(&url).await.map_err(|e| one_line(&e.to_string()))?;
    match info["version"].as_str() {
        Some(v) => Ok(v.to_string()),
        None => Err("npm 没有返回版本号".into()),
    }
}

async fn check_package(dl: &Downloader, url: &str) -> Result<String, String> {
    let mut last = String::new();
    for i in 0..ATTEMPTS {
        if i > 0 {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        match dl.probe(url).await {
            Ok(p) if p.html => last = "返回的是网页，不是安装包".into(),
            Ok(p) => match p.size {
                Some(n) if n < MIN_SIZE => last = format!("文件只有 {n} 字节，不像安装包"),
                Some(n) => return Ok(format!("{} MB", n / 1024 / 1024)),
                None => return Ok("可以访问".into()),
            },
            Err(e) => last = e,
        }
    }
    Err(format!("{last}（{url}）"))
}

/// 已发布的清单能不能通过验签，离过期还有多久。
async fn check_catalog(dl: &Downloader, url: &str) -> Result<String, String> {
    let value = dl.json(url).await.map_err(|e| one_line(&e.to_string()))?;
    let signed: SignedCatalog =
        serde_json::from_value(value).map_err(|e| format!("格式不对：{e}"))?;
    let v = crate::verify(&signed).map_err(|e| e.to_string())?;
    let left = (v.catalog.expires_at - crate::now()) / 86_400;
    if left < MIN_DAYS_LEFT {
        return Err(format!(
            "还有 {left} 天过期，定期重新签名可能没有成功，请检查 recipes.yml 的运行记录"
        ));
    }
    Ok(format!("版本 {}，还有 {left} 天过期", v.catalog.version))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
