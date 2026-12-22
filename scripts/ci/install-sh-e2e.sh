#!/usr/bin/env bash
# CI 用（macOS）：像用户一样运行一行安装命令，检查安装、升级、出错、卸载。
# 会改动所在的电脑，只在 CI 的临时机器上运行。用法：install-sh-e2e.sh <发布目录> <旧版本> <新版本>
set -euo pipefail
[ "${CI:-}" = true ] || { echo "只能在 CI 中运行" >&2; exit 1; }
dir=$1 old=$2 new=$3
app=/Applications/AIDock.app
log=$(mktemp)
fail() { echo "::error::$1"; cat "$log"; exit 1; }
step() { printf '\n[%ss] %s\n' "$SECONDS" "$1"; }
# 新开的终端窗口：只有系统目录，由登录 shell 读取 .zprofile
terminal() { env -i HOME="$HOME" USER="$USER" TERM=xterm CURL_CA_BUNDLE="$dir/ca.crt" ${UNSIGNED:+AIDOCK_ALLOW_UNSIGNED=1} PATH=/usr/bin:/bin:/usr/sbin:/sbin /bin/zsh -lc "$1"; }
run() { terminal "curl -fsSL https://get.aidock.test/install.sh | sh $1" >"$log" 2>&1; }
says() { grep -q -- "$1" "$log" || fail "输出里没有：$1"; }
version() { /usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$1/Contents/Info.plist"; }
running() { for _ in $(seq 20); do pgrep -x AIDock >/dev/null && return 0; sleep 1; done; fail "AIDock 没有打开"; }
clean() {
  [ ! -e /Applications/.AIDock.app.installing ] || fail "留下了临时文件"
  if hdiutil info | grep aidock-install; then fail "dmg 没有推出"; fi
}

# 用户原来就有自己的配置，末尾没有换行
printf 'export FOO=1\n\nalias ll="ls -l"' >~/.zprofile
cp ~/.zprofile "$dir/zprofile.before"
rm -f ~/.bash_profile

UNSIGNED=
step "没有正式签名时拒绝安装"
if run ""; then fail "没有签名信息却安装了"; fi
says "此脚本未经发布流程处理"
[ ! -e "$app" ] || fail "拒绝安装后留下了应用"
clean
UNSIGNED=1

step "全新安装旧版本 ${old}，装完自动打开"
run "-s -- --version $old" || fail "安装失败"
cat "$log"
says "已安装到 $app"
[ "$(version "$app")" = "$old" ] || fail "版本不对"
running
[ "$(terminal 'command -v aidock')" = "$HOME/.aidock/bin/aidock" ] || fail "新终端里找不到 aidock"
terminal 'aidock --version'
clean

step "AIDock 开着的时候升级到最新版 $new"
before=$(pgrep -x AIDock)
run "" || fail "升级失败"
cat "$log"
says "正在关闭正在运行的 AIDock"
[ "$(version "$app")" = "$new" ] || fail "没有升级到 $new"
running
[ "$(pgrep -x AIDock)" != "$before" ] || fail "旧版本还在运行"
[ "$(grep -c '>>> aidock >>>' ~/.zprofile)" = 1 ] || fail "PATH 重复写入"
codesign --verify --deep --strict "$app"
clean

step "安装包损坏、版本不存在、连不上服务器时，保留已装好的版本"
sum="$dir/release/v$old/AIDock_${old}_universal.dmg.sha256"
cp "$sum" "$sum.bak"
echo "0000000000000000000000000000000000000000000000000000000000000000  x" >"$sum"
if run "-s -- --version $old"; then fail "校验不符却安装了"; fi
says "安装包校验失败"
mv "$sum.bak" "$sum"
if run "-s -- --version 9.9.9"; then fail "不存在的版本却成功了"; fi
says "下载失败"
if run "-s -- --mirror https://nope.aidock.test/aidock"; then fail "连不上服务器却成功了"; fi
says "无法连接下载服务器"
[ "$(version "$app")" = "$new" ] || fail "出错后已装好的版本变了"
clean

step "卸载：恢复原来的终端配置，保留 AIDock 装的命令行工具"
touch ~/.aidock/bin/keep
run "-s -- --uninstall" || fail "卸载失败"
cat "$log"
[ ! -e "$app" ] || fail "应用还在"
if pgrep -x AIDock; then fail "卸载后还在运行"; fi
[ ! -e ~/.aidock/bin/aidock ] && [ ! -L ~/.aidock/bin/aidock ] || fail "命令还在"
[ -e ~/.aidock/bin/keep ] || fail "删掉了用户的命令行工具"
diff <(cat "$dir/zprofile.before"; echo) ~/.zprofile || fail ".zprofile 没有恢复"

step "不是管理员的用户：装到个人目录的 Applications"
sudo chmod 755 /Applications
sudo chown root:wheel /Applications
run "-s -- --no-launch" || { sudo chown root:admin /Applications; sudo chmod 775 /Applications; fail "安装失败"; }
sudo chown root:admin /Applications
sudo chmod 775 /Applications
says "已安装到 $HOME/Applications/AIDock.app"
terminal 'aidock --version'
run "-s -- --uninstall --purge" || fail "卸载失败"
[ ! -e ~/Applications/AIDock.app ] && [ ! -e ~/.aidock ] || fail "没有删干净"
step "全部通过"
