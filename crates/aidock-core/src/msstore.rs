//! 微软商店目录：查询某个产品当前上架的版本。
//!
//! 只用来判断"是否已经是最新版"，避免重复下载几百 MB 的安装包；查询失败不影响安装。

use std::time::Duration;

use serde_json::Value;

use crate::env::Arch;
use crate::msix::parse_version;

/// 依次尝试的地区：部分产品在某些地区的目录里查不到。
const MARKETS: &[&str] = &["CN", "US"];

pub async fn latest_version(
    client: &reqwest::Client,
    product_id: &str,
    package_name: &str,
    arch: Arch,
) -> Option<String> {
    for market in MARKETS {
        let url = format!(
            "https://displaycatalog.mp.microsoft.com/v7.0/products/{product_id}?market={market}&languages=en-us"
        );
        let get = async {
            let r = client.get(url).send().await.ok()?.error_for_status().ok()?;
            serde_json::from_slice::<Value>(&r.bytes().await.ok()?).ok()
        };
        let body = tokio::time::timeout(Duration::from_secs(15), get)
            .await
            .ok()
            .flatten();
        if let Some(v) = body.and_then(|b| find_version(&b, package_name, arch)) {
            return Some(v);
        }
    }
    None
}

/// 从 `<包名>_<版本>_<架构>_<资源>_<发布者哈希>` 中找出最高版本。
fn find_version(body: &Value, package_name: &str, arch: Arch) -> Option<String> {
    let skus = body["Product"]["DisplaySkuAvailabilities"].as_array()?;
    skus.iter()
        .filter_map(|s| s["Sku"]["Properties"]["Packages"].as_array())
        .flatten()
        .filter_map(|p| p["PackageFullName"].as_str())
        .filter_map(|full| {
            let mut it = full.split('_');
            let (name, version, a) = (it.next()?, it.next()?, it.next()?);
            (name == package_name && (a == arch.as_str() || a == "neutral")).then_some(version)
        })
        .filter_map(|v| parse_version(v).map(|n| (n, v)))
        .max()
        .map(|(_, v)| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_highest_version_for_arch() {
        let pkg = |n: &str| serde_json::json!({ "PackageFullName": n });
        let body = serde_json::json!({ "Product": { "DisplaySkuAvailabilities": [
            { "Sku": { "Properties": { "Packages": [
                pkg("OpenAI.Codex_26.99.0.0_x64__h"),
                pkg("OpenAI.Codex_26.1215.8310.0_x64__h"),
                pkg("OpenAI.Codex_27.0.0.0_arm64__h"),
                pkg("Other_99.0.0.0_x64__h"),
            ] } } },
            { "Sku": { "Properties": { "Packages": null } } },
        ] } });
        assert_eq!(
            find_version(&body, "OpenAI.Codex", Arch::X64).as_deref(),
            Some("26.1215.8310.0")
        );
        assert_eq!(find_version(&body, "Nope", Arch::X64), None);
        assert_eq!(find_version(&Value::Null, "Nope", Arch::X64), None);
    }
}
