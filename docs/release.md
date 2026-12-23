# 发布流程

## 一次性准备

| 名称 | 类型 | 用途 | 没有时 |
|---|---|---|---|
| `TAURI_UPDATER_PUBKEY` | Variable | 自动更新公钥，会写进应用 | 发布失败 |
| `TAURI_SIGNING_PRIVATE_KEY` / `_PASSWORD` | Secret | 自动更新私钥，用来给更新包签名 | 发布失败 |
| `APPLE_CERTIFICATE` / `APPLE_CERTIFICATE_PASSWORD` / `APPLE_SIGNING_IDENTITY` | Secret | Developer ID 证书（p12 文件的 base64） | 用临时签名，见[没有证书时](#没有证书时) |
| `APPLE_ID` / `APPLE_PASSWORD` | Secret | 公证用的 Apple ID 和 App 专用密码 | 不公证 |
| `APPLE_TEAM_ID` | Variable | 公证需要；也会写进 `install.sh` 用于校验 | 脚本只核对 SHA-256 |
| `WINDOWS_SIGN_COMMAND` | Variable | 云端 HSM 签名命令，`%1` 表示待签名的文件 | 构建未签名的包 |
| `WINDOWS_CERT_SUBJECT` | Variable | 证书 Subject 中能唯一识别我方的部分，会写进 `install.ps1` | 脚本只核对 SHA-256 |
| `SITE_DOMAIN` | Variable | 官网域名，例如 `example.com`，**必须是你自己的**。安装包在 `dl.` 子域名，安装脚本在 `get.` 子域名 | 发布失败 |
| `SITE_ICP` | Variable | 官网底部显示的 ICP 备案号 | 不显示（内地网站必须显示） |
| `API_BASE_URL` | Variable | 后台地址，例如 `https://api.example.com/api/v1`，会写进应用。必须是你自己的域名 | 不连后台：用内置客服信息，不统计，更新读 `latest.json`（不能灰度） |
| `AIDOCK_CATALOG_KEY` | Secret | 工具清单的签名私钥，见[发布工具清单](#发布工具清单) | 不发布在线清单 |
| `CDN_PROVIDER` | Variable | 设置后上传到国内 CDN（上传步骤尚未实现） | 只发布到 GitHub Release；清单只保存为产物 |

生成自动更新密钥（在本机运行，私钥不要提交）：

```bash
cd apps/desktop && pnpm tauri signer generate -w ~/.tauri/aidock.key
```

- 公钥填到 `TAURI_UPDATER_PUBKEY`。
- 私钥文件的内容和密码填到对应的 Secret。
- **私钥一旦丢失，已安装的用户就再也收不到自动更新**，请离线备份。

> 清单签名密钥（`cargo xtask keygen`）和这里的更新密钥是两套，互不相干。

## 没有证书时

目前没有 Apple 和 Windows 的代码签名证书，也可以正式发布，但有以下区别：

- **从网页下载的安装包**：macOS 第一次打开会被拦下，要到“系统设置 → 隐私与安全性”里点“仍要打开”；Windows 会显示“Windows 已保护你的电脑”，要点“更多信息 → 仍要运行”。开启了“智能应用控制”的 Windows 11 可能完全不让运行。官网的“安装帮助”写了处理方法。
- **一行命令安装**：下载的文件没有“来自网络”的标记，一般不会被拦。脚本只核对 SHA-256，不核对发布者。
- **自动更新**：不受影响，更新包用自己的更新密钥签名。

有了证书后，填好上表里的 Secret 和 Variable，并把官网 `help/index.html` 的“安装时被系统拦住”和首页下载按钮下面的提示改回去。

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
4. 先上传新版本的 `release/v<版本>/`，并把 `latest.json` 传成 `aidock/preview/releases/latest`。这时用户还看不到新版本。
5. 用线上的旧版本测试自动更新：`gh workflow run update-test.yml -f from=<旧版本>`。**自动更新坏了，已安装的用户就只能自己重新安装**，所以每次都要测。
6. 通过后上传安装脚本、`LATEST`、`latest.json` 和官网，再运行 `gh workflow run live-test.yml`。
7. 在后台“版本发布”里登记新版本（粘贴 `latest.json` 的内容）并发布，已安装的用户才会收到更新提示。

## 发布工具清单

工具清单（`recipes/`）单独发布，不用发新版 AIDock。改动合并到 `main` 后，`recipes.yml` 会校验、签名、再用公钥验证一遍，然后上传到 CDN 的 `aidock/catalog.json`。也可以手动运行：`gh workflow run recipes.yml`。

> CDN 上传还没有实现（和安装包一样，等选定服务商）。在那之前，签好的清单在运行记录的产物里，可以手动上传。

### 第一次启用

1. 在可信的电脑上生成密钥，`<key_id>` 建议带年份，例如 `catalog-2027`：

   ```bash
   cargo xtask keygen --id <key_id>
   gh secret set AIDOCK_CATALOG_KEY < .secrets/<key_id>.key
   ```

2. 把 `.secrets/<key_id>.key` 离线备份，然后从电脑上删除。私钥不能提交，也不能放到服务器上。
3. 提交 `keys/<key_id>.pub`，然后发布一个新版 AIDock。公钥是编进程序的，**只有这之后的版本才能在线更新清单**。

### 版本号

- 版本号是 `main` 的历史提交数（`git rev-list --count HEAD`）。同一个提交算出来总是一样，新提交一定更大。
- 客户端会拒绝比它用过的更低的版本，所以**不要改写 `main` 的历史**，也不要从别的分支发布。如果以后换了仓库、历史变短，要在这个数上加一个固定的偏移（`recipes.yml` 和 `release.yml` 两处）。
- 要撤回一次改动，用 `git revert` 再合并，不能重新上传旧清单。

### 有效期

清单有效期 30 天，`recipes.yml` 每周一自动重新签名，内容和版本号不变，只延长有效期（配置了 `CDN_PROVIDER` 之后才运行）。`watch.yml` 每天检查已发布的清单，剩余不到 14 天时报错。

如果一直没有重新签名，清单过期后，客户端会退回程序内置的清单：仍然能正常使用，但在线清单里的改动会失效，包括**已经下线的工具会重新出现**。重新签名发布后自动恢复。

### 紧急下线某个工具

1. 删除 `recipes/<id>.yaml`，合并到 `main`，等 `recipes.yml` 运行成功。只想停用一个平台时，删掉文件里那个平台的部分即可。
2. 正在运行的 AIDock 最多 6 小时后收到，重新打开会立即检查。已经装好的不受影响，用户仍然可以打开和卸载。
3. 完全不联网，或者超过 30 天没有联网的电脑会使用内置清单，仍然能看到它。问题严重时，请同时发布新版 AIDock。

恢复时，用 `git revert` 撤销那次删除。有些测试用到了具体的工具（例如 `codex`、`kimi`），删除后 `ci.yml` 可能失败，这不影响清单发布，之后再修改测试。

### 轮换密钥

客户端可以同时信任多个公钥，但一份清单只有一个签名，所以要分步进行：

1. 生成新密钥，提交新的 `keys/<新 id>.pub`，**保留旧的**，发布新版 AIDock。
2. 等大部分用户升级后，把 Secret `AIDOCK_CATALOG_KEY` 换成新私钥，手动运行一次 `recipes.yml`。签名时会自动找到匹配的公钥。
3. 还没升级的旧版本不认识新公钥，会继续用已有的清单，过期后退回内置清单。
4. 再过一段时间，删掉旧的 `.pub`，随下一个版本发布。

**私钥泄露时**不要等：立即换掉 Secret，删除旧的 `.pub`，加入新的，发布新版并要求用户升级。旧版本仍然信任泄露的密钥，不过攻击者还要能控制 CDN 才能利用它；安装包另有厂商签名校验，但校验用的签名者信息也写在清单里，所以不能只依赖这一层。

## 巡检

`watch.yml` 每天检查每个工具的版本接口和下载地址能否访问（只取元数据，不下载安装包）。有问题时任务失败，运行摘要里会列出是哪个工具、什么原因。它不会自动修改清单，也不检查安装包的签名者是否变化。

GitHub 的机器在境外，偶尔会连不上国内服务器。先重新运行一次，或者在本机运行 `cargo xtask watch` 确认。

## CDN 要求

- `install.ps1` 必须以 `Content-Type: text/plain; charset=utf-8` 提供，否则 Windows PowerShell 5.1 会把中文显示成乱码。
- `install.sh` 和 `install.ps1` 放在 `https://get.<域名>/` 根目录下。
- 运行产物 `publish` 里有三个目录：`release/` 放到 `https://dl.<域名>/aidock/`，`scripts/` 放到 `https://get.<域名>/`，`site/` 放到官网域名的根目录。官网和 `latest.json` 一起最后上传。上传后运行 `gh workflow run live-test.yml`，在真机上用官网的命令装一遍。
- `LATEST` 和 `latest.json` 要**最后**上传，并设置较短的缓存时间（例如 60 秒）。
- `catalog.json`（工具清单）也要设置较短的缓存时间，否则紧急下线不能及时生效。
- 带版本号的目录 `v<版本>/` 可以长期缓存。
- `SHA256SUMS` 和安装脚本放在一起，供想核对脚本的人使用。

## 本地调试安装脚本

脚本里的签名信息是占位符，所以默认会拒绝安装。调试时可以临时跳过签名校验：

```bash
AIDOCK_ALLOW_UNSIGNED=1 sh scripts/install.sh --mirror https://<测试地址>
```

```powershell
$env:AIDOCK_ALLOW_UNSIGNED = '1'; .\scripts\install.ps1 -Mirror https://<测试地址>
```
