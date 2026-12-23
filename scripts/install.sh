#!/bin/sh
# AIDock macOS 安装脚本
#
#   curl -fsSL https://get.__AIDOCK_DOMAIN__/install.sh | sh
#   curl -fsSL https://get.__AIDOCK_DOMAIN__/install.sh | sh -s -- --version 0.2.0
#   curl -fsSL https://get.__AIDOCK_DOMAIN__/install.sh | sh -s -- --uninstall [--purge]
#
# 选项：
#   --version <x.y.z>   安装指定版本（默认最新）
#   --mirror <url>      下载地址（默认 https://dl.__AIDOCK_DOMAIN__/aidock，也可用环境变量 AIDOCK_MIRROR）
#   --no-launch         安装后不自动打开
#   --uninstall         卸载 AIDock
#   --purge             与 --uninstall 一起使用：同时删除 ~/.aidock（包括 AIDock 安装的命令行工具）
#   -q, --quiet         减少输出
#
# 约定与 crates/aidock-core/src/paths.rs 保持一致：~/.aidock/bin、shell 配置标记。
#
# 整个脚本放在 main 函数中、最后一行才调用：即使下载中途断开，也不会执行半截脚本。

set -eu

# 发布时由 CI 替换为实际的 Apple Team ID；没有证书时替换为 none，只核对 SHA-256 和应用是否完整。
# 未替换时拒绝安装（开发测试可设 AIDOCK_ALLOW_UNSIGNED=1）。
EXPECTED_TEAM_ID="__AIDOCK_TEAM_ID__"
# 域名在发布时由 CI 填入（cargo xtask scripts）；没有填入时必须用 --mirror 指定下载地址。
DEFAULT_MIRROR="https://dl.__AIDOCK_DOMAIN__/aidock"
SUPPORT_URL="https://__AIDOCK_DOMAIN__/help"
BUNDLE_ID="cn.aidock.desktop"
APP_NAME="AIDock.app"
MIN_MACOS_MAJOR=11
PROFILE_BEGIN="# >>> aidock >>>"
PROFILE_END="# <<< aidock <<<"

QUIET=0
ACTION="安装"
TMP_DIR=""
MOUNT_POINT=""

say() {
    [ "$QUIET" -eq 1 ] || printf '%s\n' "$*"
}

warn() {
    printf '提示：%s\n' "$*" >&2
}

die() {
    printf '\n%s失败：%s\n' "$ACTION" "$*" >&2
    printf '如需帮助，请访问 %s ，或联系客服并附上以上信息。\n' "$SUPPORT_URL" >&2
    exit 1
}

cleanup() {
    if [ -n "$MOUNT_POINT" ] && [ -d "$MOUNT_POINT" ]; then
        hdiutil detach -quiet "$MOUNT_POINT" >/dev/null 2>&1 || hdiutil detach -force -quiet "$MOUNT_POINT" >/dev/null 2>&1 || true
    fi
    if [ -n "$TMP_DIR" ] && [ -d "$TMP_DIR" ]; then
        rm -rf "$TMP_DIR"
    fi
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "缺少系统命令 $1"
}

check_system() {
    [ "$(uname -s)" = "Darwin" ] || die "这个脚本只用于 macOS。Windows 请在 PowerShell 中运行：irm https://get.__AIDOCK_DOMAIN__/install.ps1 | iex"
    os_version=$(sw_vers -productVersion)
    os_major=${os_version%%.*}
    [ "$os_major" -ge "$MIN_MACOS_MAJOR" ] 2>/dev/null || die "AIDock 需要 macOS $MIN_MACOS_MAJOR 或更高版本，当前为 $os_version"
    for cmd in curl shasum hdiutil ditto codesign; do
        need "$cmd"
    done
}

download() {
    # download <url> <file> [progress]
    if [ "${3:-}" = "progress" ] && [ "$QUIET" -eq 0 ]; then
        curl -fL --retry 3 --connect-timeout 15 --progress-bar -o "$2" "$1"
    else
        curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
    fi
}

# 应用所在目录：优先沿用已有安装位置，其次 /Applications，没有写权限时用 ~/Applications。
pick_install_dir() {
    if [ -d "/Applications/$APP_NAME" ] && [ -w "/Applications" ]; then
        echo "/Applications"
    elif [ -d "$HOME/Applications/$APP_NAME" ]; then
        echo "$HOME/Applications"
    elif [ -w "/Applications" ]; then
        echo "/Applications"
    else
        echo "$HOME/Applications"
    fi
}

quit_running_app() {
    if pgrep -x AIDock >/dev/null 2>&1; then
        say "正在关闭正在运行的 AIDock…"
        # 不用 `tell application … to quit`：它会弹出“终端想要控制 AIDock”的授权窗口
        osascript -l JavaScript -e "ObjC.import('AppKit');
            var apps = \$.NSRunningApplication.runningApplicationsWithBundleIdentifier('$BUNDLE_ID');
            for (var i = 0; i < apps.count; i++) apps.objectAtIndex(i).terminate;" >/dev/null 2>&1 || true
        i=0
        while pgrep -x AIDock >/dev/null 2>&1 && [ "$i" -lt 10 ]; do
            sleep 1
            i=$((i + 1))
        done
        pgrep -x AIDock >/dev/null 2>&1 && die "AIDock 仍在运行，请先退出 AIDock 再重试"
    fi
    return 0
}

verify_app_signature() {
    app=$1
    case "$EXPECTED_TEAM_ID" in
        __AIDOCK_*)
            if [ "${AIDOCK_ALLOW_UNSIGNED:-0}" = "1" ]; then
                warn "开发模式：跳过签名校验"
                return 0
            fi
            die "此脚本未经发布流程处理（缺少签名信息），请从官网获取安装命令"
            ;;
    esac
    codesign --verify --deep --strict "$app" >/dev/null 2>&1 || die "安装包签名无效，可能已损坏或被篡改"
    [ "$EXPECTED_TEAM_ID" != "none" ] || return 0
    team=$(codesign -dv "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
    [ "$team" = "$EXPECTED_TEAM_ID" ] || die "安装包的开发者签名不符（${team}），已停止安装"
    if command -v spctl >/dev/null 2>&1; then
        spctl --assess --type execute "$app" >/dev/null 2>&1 || die "安装包未通过 Apple 公证校验"
    fi
}

profile_add() {
    file=$1
    if [ -f "$file" ] && grep -qF "$PROFILE_BEGIN" "$file"; then
        return 0
    fi
    # 与 paths.rs 一致：文件非空时补齐末尾换行并空一行（先算好，再追加写入）
    sep=""
    if [ -s "$file" ]; then
        if [ -n "$(tail -c 1 "$file")" ]; then
            sep="

"
        else
            sep="
"
        fi
    fi
    {
        printf '%s' "$sep"
        printf '%s\n' "$PROFILE_BEGIN"
        # shellcheck disable=SC2016  # 故意写入字面量 $HOME 与 $PATH
        printf '%s\n' 'export PATH="$HOME/.aidock/bin:$PATH"'
        printf '%s\n' "$PROFILE_END"
    } >>"$file"
}

profile_remove() {
    file=$1
    [ -f "$file" ] && grep -qF "$PROFILE_BEGIN" "$file" || return 0
    tmp="$file.aidock.tmp"
    # 删除标记之间的内容，以及紧挨在它前面的一个空行（与 paths.rs 一致）
    awk -v b="$PROFILE_BEGIN" -v e="$PROFILE_END" '
        $0 == b { skip = 1; held = 0; next }
        skip { if ($0 == e) skip = 0; next }
        { if (held) { print ""; held = 0 } if ($0 == "") held = 1; else print }
        END { if (held) print "" }
    ' "$file" >"$tmp" && mv "$tmp" "$file"
}

install_cli() {
    app=$1
    cli="$app/Contents/MacOS/aidock-cli"
    if [ ! -x "$cli" ]; then
        warn "安装包中没有找到 aidock 命令，跳过命令行工具安装"
        return 0
    fi
    mkdir -p "$HOME/.aidock/bin"
    ln -sfn "$cli" "$HOME/.aidock/bin/aidock"
    profile_add "$HOME/.zprofile"
    profile_add "$HOME/.bash_profile"
}

do_install() {
    version=$1
    mirror=$2
    launch=$3

    check_system
    TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/aidock-install.XXXXXX")
    trap cleanup EXIT
    trap 'cleanup; exit 130' INT TERM

    if [ -z "$version" ]; then
        say "正在查询最新版本…"
        download "$mirror/LATEST" "$TMP_DIR/LATEST" || die "无法连接下载服务器（${mirror}），请检查网络后重试"
        version=$(tr -d ' \r\n' <"$TMP_DIR/LATEST")
    fi
    case "$version" in
        *[!0-9.]* | "" | .* | *.) die "版本号无效：$version" ;;
    esac

    name="AIDock_${version}_universal.dmg"
    url="$mirror/v$version/$name"
    say "正在下载 AIDock $version …"
    download "$url" "$TMP_DIR/$name" progress || die "下载失败：$url"
    download "$url.sha256" "$TMP_DIR/$name.sha256" || die "下载校验文件失败：$url.sha256"

    say "正在验证安装包…"
    expected=$(awk '{print $1; exit}' "$TMP_DIR/$name.sha256")
    actual=$(shasum -a 256 "$TMP_DIR/$name" | awk '{print $1}')
    [ -n "$expected" ] && [ "$expected" = "$actual" ] || die "安装包校验失败（文件可能下载不完整），请重试"

    MOUNT_POINT="$TMP_DIR/mnt"
    mkdir -p "$MOUNT_POINT"
    hdiutil attach -nobrowse -readonly -noautoopen -quiet -mountpoint "$MOUNT_POINT" "$TMP_DIR/$name" || die "无法打开安装包"
    [ -d "$MOUNT_POINT/$APP_NAME" ] || die "安装包中没有找到 $APP_NAME"
    verify_app_signature "$MOUNT_POINT/$APP_NAME"

    quit_running_app
    dest_dir=$(pick_install_dir)
    mkdir -p "$dest_dir"
    staging="$dest_dir/.AIDock.app.installing"
    rm -rf "$staging"
    say "正在安装到 $dest_dir …"
    ditto "$MOUNT_POINT/$APP_NAME" "$staging" || die "拷贝应用失败，请检查磁盘空间和权限"
    rm -rf "${dest_dir:?}/$APP_NAME"
    mv "$staging" "$dest_dir/$APP_NAME"

    hdiutil detach -quiet "$MOUNT_POINT" >/dev/null 2>&1 || true
    MOUNT_POINT=""

    install_cli "$dest_dir/$APP_NAME"

    say ""
    say "✓ AIDock $version 已安装到 $dest_dir/$APP_NAME"
    say "  命令行工具：重新打开终端后即可使用 aidock 命令"
    if [ "$launch" -eq 1 ]; then
        open "$dest_dir/$APP_NAME" >/dev/null 2>&1 || true
    fi
}

do_uninstall() {
    purge=$1
    [ "$(uname -s)" = "Darwin" ] || die "这个脚本只用于 macOS"
    quit_running_app
    for dir in /Applications "$HOME/Applications"; do
        if [ -d "$dir/$APP_NAME" ]; then
            rm -rf "${dir:?}/$APP_NAME" || die "无法删除 $dir/${APP_NAME}，请检查权限"
            say "已删除 $dir/$APP_NAME"
        fi
    done
    rm -f "$HOME/.aidock/bin/aidock"
    profile_remove "$HOME/.zprofile"
    profile_remove "$HOME/.bash_profile"
    if [ "$purge" -eq 1 ]; then
        rm -rf "$HOME/.aidock"
        say "已删除 ~/.aidock"
    fi
    say "✓ AIDock 已卸载"
}

main() {
    version=""
    mirror="${AIDOCK_MIRROR:-$DEFAULT_MIRROR}"
    launch=1
    uninstall=0
    purge=0
    while [ $# -gt 0 ]; do
        case "$1" in
            --version) [ $# -ge 2 ] || die "--version 需要参数"; version=$2; shift 2 ;;
            --mirror) [ $# -ge 2 ] || die "--mirror 需要参数"; mirror=$2; shift 2 ;;
            --no-launch) launch=0; shift ;;
            --uninstall) uninstall=1; shift ;;
            --purge) purge=1; shift ;;
            -q | --quiet) QUIET=1; shift ;;
            -h | --help) sed -n '2,16p' "$0" 2>/dev/null || true; exit 0 ;;
            *) die "未知参数：$1" ;;
        esac
    done
    mirror=${mirror%/}
    case "$mirror" in
        https://*) ;;
        *) die "下载地址必须使用 https：$mirror" ;;
    esac

    if [ "$uninstall" -eq 1 ]; then
        ACTION="卸载"
        do_uninstall "$purge"
    else
        case "$mirror" in
            *__AIDOCK_*) die "这个脚本还没有正式发布，请用 --mirror 指定下载地址" ;;
        esac
        do_install "$version" "$mirror" "$launch"
    fi
}

main "$@"
