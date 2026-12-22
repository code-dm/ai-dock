# 私有运行时：Node.js 与 Git

## Node.js

Claude Code、Codex CLI 这类 npm 工具需要 Node.js。AIDock 自带一份私有 Node，装在 `~/.aidock/runtime/node`：

- 不修改、也不依赖用户系统里已有的 Node。
- npm 包装到 `~/.aidock/npm`，命令放在 `~/.aidock/bin`。
- `~/.aidock/bin` 里的命令是 AIDock 生成的包装脚本：先把私有 Node 放到 PATH 最前面，再启动工具。

| 系统 | Node 版本 |
|---|---|
| macOS 13.5 及以上、Windows 10 及以上 | `MODERN`（当前 LTS） |
| macOS 11 ~ 13.4 | `LEGACY`（Node 22，最低支持 macOS 11） |

### 下载与校验

- 下载顺序：`AIDOCK_NODE_MIRROR`（如果设置了）→ npmmirror → nodejs.org。
- 每个安装包的 SHA-256 都写在 `crates/aidock-core/src/runtime.rs` 里，取自 nodejs.org 官方的 `SHASUMS256.txt`。
- 不管从哪个镜像下载，哈希对不上就丢弃，换下一个地址。

npm 包默认从 `https://registry.npmmirror.com` 安装，可以用 `AIDOCK_NPM_REGISTRY` 覆盖。只接受 https 地址。

### 升级 Node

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

## Git（仅 Windows）

Claude Code 在 Windows 上推荐配合 Git for Windows 使用（用其中的 Git Bash 执行命令），没有时会改用 PowerShell。

- 电脑上已有 Git 就用已有的，不另外安装。
- 没有时，把官方便携版（PortableGit）装到 `~/.aidock/runtime/git`，下载约 70 MB，占用约 450 MB。不需要管理员权限，也不改系统设置。
- 只有通过 AIDock 安装的命令能用到它。用户以后自己装了 Git，会自动改用用户的。
- 装不上时只提示，不影响工具本身的安装。
- 卸载工具时不会删除私有 Node 和 Git，其他工具可能还要用。

下载顺序：`AIDOCK_GIT_MIRROR`（如果设置了，只接受 https）→ npmmirror → GitHub。SHA-256 写在 `crates/aidock-core/src/git.rs` 里，哈希对不上就换下一个地址。

### 升级 Git

1. 打开 <https://github.com/git-for-windows/git/releases/latest>，复制 `PortableGit-<版本>-64-bit.7z.exe` 和 `PortableGit-<版本>-arm64.7z.exe` 的 SHA-256。
2. 修改 `git.rs` 里的 `VERSION`、`TAG` 和两个哈希。
3. 下载 64 位的文件，确认能正确解压（`AIDOCK_TEST_OUT` 必须是新目录）：
   `AIDOCK_TEST_SFX=<文件> AIDOCK_TEST_OUT=<目录> cargo test -p aidock-core real_portable_git -- --ignored --nocapture`
4. 推送后在 CI 的 `e2e (windows-latest)` 里确认"没有 Git 的电脑"这一步通过。
