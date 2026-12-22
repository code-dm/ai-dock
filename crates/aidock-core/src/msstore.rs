//! 微软商店：查询应用的官方 MSIX 下载地址，在厂商自己的服务器连不上时使用。
//!
//! 1. 商店目录（displaycatalog）：由 ProductId 查到更新分类编号，同时核对包名。只查中国区。
//! 2. 更新服务（SFS，协议见 microsoft/sfs-client）：由分类编号查到最新版本，再取下载地址和 SHA-256。
//!
//! 下载地址里带有会过期的签名，每次都重新查询，不缓存，也不写进提示和日志。
//! SFS 使用微软自己的根证书，Windows 自带；其他系统上连不上是正常的。

use base64::Engine as _;
use serde_json::{Value, json};
use url::Url;

use crate::download::{DownloadError, Downloader};
use crate::env::Arch;
use crate::msix::parse_version;

const CATALOG: &str = "https://displaycatalog.mp.microsoft.com/v7.0/products";
const SFS: &str =
    "https://storeapps.api.cdp.microsoft.com/api/v2/contents/storeapps/namespaces/default/names";
const DELIVERY: &str = ".dl.delivery.mp.microsoft.com";

/// 诊断时用来检查能否连上。
pub const HOST: &str = "storeapps.api.cdp.microsoft.com";

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub url: String,
    pub version: String,
    /// 小写十六进制。
    pub sha256: String,
    pub size: Option<u64>,
}

/// 查询最新的安装包。`name` 是包名（例如 `OpenAI.Codex`），对不上时拒绝。
pub async fn latest(
    dl: &Downloader,
    product_id: &str,
    name: &str,
    arch: Arch,
) -> Result<Package, DownloadError> {
    let bad = |what: &str| DownloadError::VersionApi(format!("微软商店{what}"));
    let category = category(dl, product_id, name).await?;

    let url = format!("{SFS}/{category}/versions/latest?action=select");
    let found = dl
        .post_json(&url, &json!({ "TargetingAttributes": {} }))
        .await?;
    let version = found["ContentId"]["Version"]
        .as_str()
        .filter(|v| parse_version(v).is_some())
        .ok_or_else(|| bad("没有返回版本号"))?;

    let url = format!("{SFS}/{category}/versions/{version}/files?action=GenerateDownloadInfo");
    let files = dl.post_json(&url, &json!({})).await?;
    pick(&files, name, arch).ok_or_else(|| bad("里没有适合这台电脑的安装包"))
}

/// 查询更新分类编号，确认商店里的应用就是清单里写的那个。
pub async fn category(
    dl: &Downloader,
    product_id: &str,
    name: &str,
) -> Result<String, DownloadError> {
    let url = format!("{CATALOG}/{product_id}?market=CN&languages=zh-CN");
    parse_category(&dl.json(&url).await?, product_id, name)
        .ok_or_else(|| DownloadError::VersionApi("微软商店里找不到这个应用".into()))
}

fn parse_category(v: &Value, product_id: &str, name: &str) -> Option<String> {
    let product = &v["Product"];
    if !product["ProductId"]
        .as_str()?
        .eq_ignore_ascii_case(product_id)
    {
        return None;
    }
    product["DisplaySkuAvailabilities"]
        .as_array()?
        .iter()
        .map(|a| &a["Sku"]["Properties"]["FulfillmentData"])
        .find(|f| {
            let family = f["PackageFamilyName"].as_str().unwrap_or_default();
            family.split_once('_').is_some_and(|(n, _)| n == name)
        })?["WuCategoryId"]
        .as_str()
        // 会拼进地址里，只接受 GUID
        .filter(|id| id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .map(str::to_string)
}

/// 从文件列表里选出架构相符、版本最高的安装包。
fn pick(files: &Value, name: &str, arch: Arch) -> Option<Package> {
    files
        .as_array()?
        .iter()
        .filter_map(|f| {
            // 例如 OpenAI.Codex_26.1215.9514.0_x64__2p2nqsd0c76g0
            let mut parts = f["FileMoniker"].as_str()?.split('_');
            if parts.next()? != name {
                return None;
            }
            let version = parts.next()?.to_string();
            let fits = parts.next()? == arch.as_str();
            if !fits
                || !f["FileId"]
                    .as_str()?
                    .to_ascii_lowercase()
                    .ends_with(".msix")
            {
                return None;
            }
            let hash = base64::engine::general_purpose::STANDARD
                .decode(f["Hashes"]["Sha256"].as_str()?)
                .ok()
                .filter(|h| h.len() == 32)?;
            let package = Package {
                url: secure_url(f["Url"].as_str()?)?,
                sha256: hash.iter().map(|b| format!("{b:02x}")).collect(),
                size: f["SizeInBytes"].as_u64(),
                version,
            };
            Some((parse_version(&package.version)?, package))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, p)| p)
}

/// 接口给出的是 http 地址（`*.f.tlu…`），这个域名没有对应的证书；
/// 同一台服务器的 https 域名是 `*.sf.tlu…`。不是微软下载域名的一律拒绝。
fn secure_url(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    let host = url.host_str()?.strip_suffix(DELIVERY)?;
    let (label, zone) = host.split_once('.')?;
    let zone = match zone {
        "f.tlu" | "sf.tlu" => "sf.tlu",
        "b.tlu" | "sb.tlu" => "sb.tlu",
        _ => return None,
    };
    let host = format!("{label}.{zone}{DELIVERY}");
    let plain = url.port().is_none() && url.username().is_empty() && url.password().is_none();
    if label.is_empty() || !plain || !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_host(Some(&host)).ok()?;
    Some(url.into())
}

/// 去掉下载地址里会过期的签名。续传时用它判断是不是同一个文件，也用在错误提示里。
/// 其他网站的地址原样返回：它们的参数可能用来区分文件。
pub(crate) fn stable_url(url: &str) -> &str {
    let (base, _) = url.split_once('?').unwrap_or((url, ""));
    let host = base.split('/').nth(2).unwrap_or_default();
    if host.ends_with(DELIVERY) { base } else { url }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "fdf7dba1-a7bc-4592-ad8e-04aa3b974675";

    fn product(family: &str, category: &str) -> Value {
        json!({ "Product": {
            "ProductId": "9PLM9XGG6VKS",
            "DisplaySkuAvailabilities": [{ "Sku": { "Properties": { "FulfillmentData": {
                "PackageFamilyName": family, "WuCategoryId": category,
            }}}}],
        }})
    }

    #[test]
    fn category_must_match_the_expected_app() {
        let ok = product("OpenAI.Codex_2p2nqsd0c76g0", ID);
        let get = |v: &Value, id| parse_category(v, id, "OpenAI.Codex");
        assert_eq!(get(&ok, "9PLM9XGG6VKS").as_deref(), Some(ID));
        assert_eq!(get(&ok, "9NBLGGH4NNS1"), None);
        // 测试版是另一个包名
        let beta = product("OpenAI.CodexBeta_2p2nqsd0c76g0", ID);
        assert_eq!(get(&beta, "9PLM9XGG6VKS"), None);
        let odd = product(
            "OpenAI.Codex_2p2nqsd0c76g0",
            "../../../../evil/aaaaaaaaaaaaaaaaaaaa",
        );
        assert_eq!(get(&odd, "9PLM9XGG6VKS"), None);
        assert_eq!(get(&json!({}), "9PLM9XGG6VKS"), None);
    }

    fn file(moniker: &str, ext: &str) -> Value {
        json!({
            "Url": "http://storeapps.f.tlu.dl.delivery.mp.microsoft.com/filestreamingservice/files/a?P1=1&P4=x%2f",
            "FileId": format!("a.{ext}"),
            "FileMoniker": moniker,
            "SizeInBytes": 855922324u64,
            "Hashes": { "Sha256": "A+XY6bWpi56iA+eYmYRWVx1UBr9Wj4AeDynMq+e6BYE=" },
        })
    }

    #[test]
    fn picks_the_newest_package_for_this_computer() {
        let mut broken = file("OpenAI.Codex_99.0.0.0_x64__2p2nqsd0c76g0", "msix");
        broken["Hashes"] = json!({});
        let files = json!([
            file("OpenAI.Codex_26.1215.9514.0_arm64__2p2nqsd0c76g0", "msix"),
            file("OpenAI.Codex_26.99.1.0_x64__2p2nqsd0c76g0", "msix"),
            file("OpenAI.Codex_26.1215.9514.0_x64__2p2nqsd0c76g0", "msix"),
            file("OpenAI.Codex_27.0.0.0_x64__2p2nqsd0c76g0", "appxbundle"),
            file("Other.App_28.0.0.0_x64__2p2nqsd0c76g0", "msix"),
            // 没有哈希的不能用
            broken,
        ]);
        let p = pick(&files, "OpenAI.Codex", Arch::X64).unwrap();
        assert_eq!(p.version, "26.1215.9514.0");
        assert_eq!(p.size, Some(855922324));
        assert_eq!(
            p.sha256,
            "03e5d8e9b5a98b9ea203e79899845657 1d5406bf568f801e0f29ccabe7ba0581".replace(' ', "")
        );
        assert_eq!(
            p.url,
            "https://storeapps.sf.tlu.dl.delivery.mp.microsoft.com/filestreamingservice/files/a?P1=1&P4=x%2f"
        );
        assert_eq!(pick(&json!([]), "OpenAI.Codex", Arch::X64), None);
        assert_eq!(pick(&json!({ "code": 1 }), "OpenAI.Codex", Arch::X64), None);
    }

    #[test]
    fn only_microsoft_delivery_hosts_are_accepted() {
        let d = "dl.delivery.mp.microsoft.com";
        assert_eq!(
            secure_url(&format!("http://a.b.tlu.{d}/x")).unwrap(),
            format!("https://a.sb.tlu.{d}/x")
        );
        assert!(secure_url(&format!("https://a.sf.tlu.{d}/x")).is_some());
        for bad in [
            "https://evil.example/x".to_string(),
            format!("https://a.f.tlu.{d}.evil.example/x"),
            format!("https://evil.example/a.f.tlu.{d}/x"),
            format!("http://a.f.tlu.{d}:8080/x"),
            format!("http://u:p@a.f.tlu.{d}/x"),
            format!("http://a.zz.{d}/x"),
            format!("http://.f.tlu.{d}/x"),
            format!("ftp://a.f.tlu.{d}/x"),
        ] {
            assert_eq!(secure_url(&bad), None, "{bad}");
        }
    }

    #[test]
    fn signature_is_removed_only_for_microsoft() {
        assert_eq!(
            stable_url("https://a.sf.tlu.dl.delivery.mp.microsoft.com/files/a?P1=1"),
            "https://a.sf.tlu.dl.delivery.mp.microsoft.com/files/a"
        );
        for same in [
            "https://a.example/f?platform=mac",
            "https://a.example/f",
            "",
        ] {
            assert_eq!(stable_url(same), same);
        }
    }

    /// 需要联网，并且信任微软的根证书（Windows 自带）。
    #[tokio::test]
    #[ignore]
    async fn live_lookup() {
        let dl = Downloader::with_user_agent("link-checker/1.0").unwrap();
        for arch in [Arch::X64, Arch::Arm64] {
            let p = latest(&dl, "9PLM9XGG6VKS", "OpenAI.Codex", arch)
                .await
                .unwrap();
            println!("{arch} {} {:?} {}", p.version, p.size, p.sha256);
            assert_eq!(dl.size(&p.url).await, p.size);
        }
    }
}
