# AIDock

AIDock 是一个帮助非专业用户安装 AI 工具的桌面助手，支持 WorkBuddy、Trae、ChatGPT、Claude Code 等工具，适用于 macOS 和 Windows。

> 当前进度：
> - **M0 骨架**：环境探测、清单格式与校验、清单签名与验签。
> - **M1 安装 AIDock 本身**：一行命令安装脚本、发布流程、内置 `aidock` 命令、自动更新。
> - **M2 安装引擎（进行中）**：已支持 npm 类工具（Claude Code、Codex CLI）和桌面应用（ChatGPT、豆包、Kimi、WorkBuddy、TRAE CN）。
>   安装方式覆盖 macOS 的 dmg / zip / pkg 和 Windows 的 MSIX / exe / msi，安装前都校验厂商签名。从微软商店接口下载还在开发。
> - **M3 图形界面（进行中）**：工具列表、安装进度与取消、排队、打开、更新、卸载、环境诊断、清理空间、帮助。
>   客服信息填在 `apps/desktop/src/support.json`，留空的项不显示。
> - **M4 后台（进行中）**：服务端、管理页面和部署配置已完成，客户端还没有接入远程配置。

## 目录结构

```
crates/
  aidock-types/   客户端、命令行、服务端共用的数据类型（Recipe、Catalog）
  aidock-core/    安装引擎：环境探测、清单、下载、私有 Node、npm 安装、检测与卸载
  aidock-cli/     `aidock` 命令行
  aidock-server/  后台服务：客服、交流群、工具展示、版本灰度、匿名安装统计（axum + PostgreSQL）
  xtask/          开发与发布工具：生成 Schema、校验清单、密钥、签名清单、sidecar、发布清单
apps/desktop/     Tauri 2 + React 桌面应用（只在 macOS / Windows 上构建）
apps/admin/       管理后台页面（React + Ant Design）
deploy/           后台的 Docker Compose 部署配置
scripts/          一行命令安装脚本 install.sh（macOS）和 install.ps1（Windows），以及测试
docs/release.md   发布流程，以及需要配置的证书和密钥
docs/admin.md     后台的部署、备份和升级
docs/runtime.md   私有 Node.js 运行时：版本选择、下载校验、如何升级
recipes/          工具清单 YAML，是清单内容的唯一来源
schemas/          由 aidock-types 生成的 JSON Schema（不要手改）
keys/             清单签名公钥（私钥绝不进仓库）
```

## 开发环境

- Rust stable（版本见 `rust-toolchain.toml`）
- Node.js 22 以上，以及 pnpm
- 桌面应用需要在 macOS 或 Windows 上构建。在 Linux 上只能构建和测试 `crates/` 下的内容。

## 常用命令

```bash
cargo test                       # 运行单测（默认不包含桌面应用）
cargo xtask recipes              # 校验 recipes/*.yaml
cargo xtask schema               # 修改 aidock-types 后重新生成 schemas/recipe.schema.json
cargo run -p aidock-cli -- doctor
cargo run -p aidock-cli -- list
cargo run -p aidock-cli -- install claude-code    # 仅限 macOS / Windows
cargo run -p aidock-cli -- check recipes/chatgpt.yaml

cd apps/desktop && pnpm install && pnpm tauri dev    # 仅限 macOS / Windows
cd apps/desktop && pnpm dev      # 只看界面：用浏览器打开 http://localhost:1420，数据是模拟的（src/mock.ts）
cd apps/desktop && pnpm test     # 界面交互测试
```

## 后台开发

需要一个本机的 PostgreSQL。正式部署见 `docs/admin.md`。

```bash
export DATABASE_URL=postgres://<用户>:<密码>@localhost:5432/aidock
export AIDOCK_PUBLIC_URL=http://localhost:8080
cargo run -p aidock-server -- create-admin --username <用户名>
cargo run -p aidock-server       # 启动时自动执行数据库迁移
cd apps/admin && pnpm install && pnpm dev    # 打开 http://localhost:1430

# 接口测试会新建临时库，用完删除，所以账号要有建库权限；没有设置时跳过这些测试
TEST_DATABASE_URL=postgres://<用户>:<密码>@localhost:5432/postgres cargo test -p aidock-server
```

- 服务端**没有清单签名私钥**，`/api/v1/catalog` 只是原样返回已签名的文件。
- 后台配置没有签名，所以只能影响显示，不能影响下载地址和安装方式。
- 已发布的迁移文件（`crates/aidock-server/migrations/`）不能修改，要改表结构就新增一个。

## 安装 AIDock

```bash
curl -fsSL https://get.aidock.cn/install.sh | sh        # macOS
```
```powershell
irm https://get.aidock.cn/install.ps1 | iex              # Windows
```

- 两个脚本的约定和 `crates/aidock-core/src/paths.rs` 保持一致：
  - 命令放在 `~/.aidock/bin`；
  - macOS 在 shell 配置文件里写入带标记的一段内容；
  - Windows 的 PATH 里写入 `%USERPROFILE%\.aidock\bin`，`aidock.cmd` 只含 ASCII 字符。
- 修改其中任何一处，另外两处要同步改。
- 正式发布时，CI 会把脚本里的签名校验信息填上，详见 `docs/release.md`。

## 桌面应用的两套配置

- `tauri.conf.json`：开发用。不内置 `aidock` 命令，也不启用自动更新。
- `tauri.release.conf.json`：发布时合并进来，用于内置 `aidock` 命令和启用自动更新。CI 会注入更新公钥。

如果要在本地测试内置命令，先运行 `cargo xtask sidecar`。

## 清单（Recipe）

每个工具对应一份 `recipes/<id>.yaml`，文件名必须与 `id` 一致。字段定义见 `schemas/recipe.schema.json`，编辑器装上 YAML 插件后就有补全和校验。

安全规则由 `aidock-core/src/recipe.rs` 强制执行：

- 下载链接必须使用 https，占位符只允许 `{arch}`，以及 `versioned` 来源里的 `{version}`。
- 二进制安装包必须提供厂商签名校验：macOS 用 `apple_team_id`，Windows 用 `authenticode`。如果链接带固定版本号，可以改为提供 `sha256`。
- MSIX 安装包必须同时校验 Authenticode 签名和包身份（`msix_identity`）。
- 脚本安装必须提供 `sha256`。
- npm 安装必须声明依赖 `node`，并提供检测命令。

## 清单签名

```bash
cargo xtask keygen --id <key_id>      # 私钥写入 .secrets/（已被 git 忽略），公钥写入 keys/
AIDOCK_CATALOG_KEY=<私钥 base64> cargo xtask catalog --version <n> --key-id <key_id>
```

- 正式环境的私钥只能存放在 CI Secret 或离线环境中，**不能放到线上服务端**。
- 签名后的清单带有版本号和过期时间。客户端会拒绝以下三种清单：签名不对的、已过期的、版本号比本机已用过的更低的。

## 第三方参考

- ChatGPT 的 Windows 安装方式参考了 [zktww/chatgpt-installer](https://github.com/zktww/chatgpt-installer)（MIT 许可）。本项目是独立实现，没有复制它的代码。
