# AIDock

AIDock 是一个帮助非专业用户安装 AI 工具的桌面助手，支持 WorkBuddy、Trae、ChatGPT、Claude Code 等工具，适用于 macOS 和 Windows。

> 当前阶段为 **M0 骨架**：已完成环境探测、清单格式与校验、清单签名与验签，以及桌面应用的空壳。真正的下载与安装功能从 M2 开始实现。

## 目录结构

```
crates/
  aidock-types/   客户端、命令行、服务端共用的数据类型（Recipe、Catalog）
  aidock-core/    安装引擎：环境探测、清单校验、签名验签（下载与执行器在 M2 实现）
  aidock-cli/     `aidock` 命令行
  xtask/          开发与发布工具：生成 Schema、校验清单、生成密钥、签名清单
apps/desktop/     Tauri 2 + React 桌面应用（只在 macOS / Windows 上构建）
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
cargo run -p aidock-cli -- check recipes/chatgpt.yaml

cd apps/desktop && pnpm install && pnpm tauri dev    # 仅限 macOS / Windows
```

## 清单（Recipe）

每个工具对应一份 `recipes/<id>.yaml`，文件名必须与 `id` 一致。字段定义见 `schemas/recipe.schema.json`，编辑器装上 YAML 插件后就有补全和校验。

安全规则由 `aidock-core/src/recipe.rs` 强制执行：

- 下载链接必须使用 https，且只允许 `{arch}` 这一个占位符。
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
