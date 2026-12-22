# 私有 Node.js 运行时

Claude Code、Codex CLI 这类 npm 工具需要 Node.js。AIDock 自带一份私有 Node，装在 `~/.aidock/runtime/node`：

- 不修改、也不依赖用户系统里已有的 Node。
- npm 包装到 `~/.aidock/npm`，命令放在 `~/.aidock/bin`。
- `~/.aidock/bin` 里的命令是 AIDock 生成的包装脚本：先把私有 Node 放到 PATH 最前面，再启动工具。

| 系统 | Node 版本 |
|---|---|
| macOS 13.5 及以上、Windows 10 及以上 | `MODERN`（当前 LTS） |
| macOS 11 ~ 13.4 | `LEGACY`（Node 22，最低支持 macOS 11） |

## 下载与校验

- 下载顺序：`AIDOCK_NODE_MIRROR`（如果设置了）→ npmmirror → nodejs.org。
- 每个安装包的 SHA-256 都写在 `crates/aidock-core/src/runtime.rs` 里，取自 nodejs.org 官方的 `SHASUMS256.txt`。
- 不管从哪个镜像下载，哈希对不上就丢弃，换下一个地址。

npm 包默认从 `https://registry.npmmirror.com` 安装，可以用 `AIDOCK_NPM_REGISTRY` 覆盖。只接受 https 地址。

## 升级 Node

1. 在 <https://nodejs.org/dist/index.json> 里找到新的 LTS 版本。
2. 打开 `https://nodejs.org/dist/v<版本>/SHASUMS256.txt`，复制下面四个文件的哈希：
   - `node-v<版本>-darwin-arm64.tar.gz`
   - `node-v<版本>-darwin-x64.tar.gz`
   - `node-v<版本>-win-x64.zip`
   - `node-v<版本>-win-arm64.zip`
3. 修改 `runtime.rs` 里 `MODERN` 的版本号和哈希。
4. 在 Node 的 `BUILDING.md` 里确认新版本支持的最低 macOS 版本。如果有变化，同步修改 `MODERN_MIN_MACOS`。
5. 运行 `cargo test -p aidock-core`，再在 CI 的端到端测试里确认 `aidock install` 能正常完成。

用户下次安装或更新 npm 工具时，AIDock 会发现版本标记不同，自动换成新版 Node。
