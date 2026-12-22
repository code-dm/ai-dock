# 发布流程

## 一次性准备

| 名称 | 类型 | 用途 | 没有时 |
|---|---|---|---|
| `TAURI_UPDATER_PUBKEY` | Variable | 自动更新公钥，会写进应用 | 发布失败 |
| `TAURI_SIGNING_PRIVATE_KEY` / `_PASSWORD` | Secret | 自动更新私钥，用来给更新包签名 | 发布失败 |
| `APPLE_CERTIFICATE` / `APPLE_CERTIFICATE_PASSWORD` / `APPLE_SIGNING_IDENTITY` | Secret | Developer ID 证书（p12 文件的 base64） | 构建未签名的包 |
| `APPLE_ID` / `APPLE_PASSWORD` | Secret | 公证用的 Apple ID 和 App 专用密码 | 不公证 |
| `APPLE_TEAM_ID` | Variable | 公证需要；也会写进 `install.sh` 用于校验 | 脚本拒绝安装 |
| `WINDOWS_SIGN_COMMAND` | Variable | 云端 HSM 签名命令，`%1` 表示待签名的文件 | 构建未签名的包 |
| `WINDOWS_CERT_SUBJECT` | Variable | 证书 Subject 中能唯一识别我方的部分，会写进 `install.ps1` | 脚本拒绝安装 |
| `DOWNLOAD_BASE_URL` | Variable | 下载根地址，默认 `https://dl.aidock.cn/aidock` | 使用默认值 |
| `CDN_PROVIDER` | Variable | 设置后上传到国内 CDN（上传步骤尚未实现） | 只发布到 GitHub Release |

生成自动更新密钥（在本机运行，私钥不要提交）：

```bash
cd apps/desktop && pnpm tauri signer generate -w ~/.tauri/aidock.key
```

- 公钥填到 `TAURI_UPDATER_PUBKEY`。
- 私钥文件的内容和密码填到对应的 Secret。
- **私钥一旦丢失，已安装的用户就再也收不到自动更新**，请离线备份。

> 清单签名密钥（`cargo xtask keygen`）和这里的更新密钥是两套，互不相干。

## 发一个版本

1. 修改以下三处的版本号，三者必须一致：
   - `Cargo.toml`（`workspace.package.version`）
   - `apps/desktop/package.json`
   - `apps/desktop/src-tauri/tauri.conf.json`
2. 合并到 `main`，手动跑一次全平台测试并确认通过：`gh workflow run ci.yml`（平时推送不跑 macOS，见 `ci.yml` 开头的说明）。然后执行 `git tag v<版本> && git push origin v<版本>`。
3. CI 依次完成以下工作：
   - 构建 macOS universal 包，签名并公证；
   - 构建 Windows 包，签名，并做静默安装和卸载的冒烟测试；
   - 生成 `LATEST`、`latest.json` 和 `.sha256`；
   - 把发布用的安装脚本里的 Team ID 和证书 Subject 填上；
   - 创建 GitHub Release 草稿。
4. 检查草稿内容无误后，上传到 CDN 并发布。目录结构见 `crates/xtask/src/release.rs` 开头的注释。

## CDN 要求

- `install.ps1` 必须以 `Content-Type: text/plain; charset=utf-8` 提供，否则 Windows PowerShell 5.1 会把中文显示成乱码。
- `install.sh` 和 `install.ps1` 放在 `https://get.aidock.cn/` 根目录下。
- `LATEST` 和 `latest.json` 要**最后**上传，并设置较短的缓存时间（例如 60 秒）。
- 带版本号的目录 `v<版本>/` 可以长期缓存。
- 上传后，到官网的"安装脚本哈希"页面公布 `SHA256SUMS`。

## 本地调试安装脚本

脚本里的签名信息是占位符，所以默认会拒绝安装。调试时可以临时跳过签名校验：

```bash
AIDOCK_ALLOW_UNSIGNED=1 sh scripts/install.sh --mirror https://<测试地址>
```

```powershell
$env:AIDOCK_ALLOW_UNSIGNED = '1'; .\scripts\install.ps1 -Mirror https://<测试地址>
```
