#!/usr/bin/env bash
# CI 用：真实安装桌面应用，再检测、重复安装（不应重新下载）、卸载。
# 会改动所在的电脑，只在 CI 的临时机器上运行。用法：e2e-app.sh <工具 id>...
set -euo pipefail
[ "${CI:-}" = true ] || { echo "只能在 CI 中运行" >&2; exit 1; }
aidock=target/debug/aidock
log=$(mktemp)
fail() { echo "::error::$1"; exit 1; }
listed() { "$aidock" list | tee "$log"; grep -q "^$1 .*$2" "$log" || fail "$1：状态应为 $2"; }

for id in "$@"; do
  echo "::group::$id"
  listed "$id" 未安装
  start=$SECONDS
  "$aidock" install "$id"
  echo "用时 $((SECONDS - start)) 秒"
  listed "$id" 已安装
  if compgen -G "$HOME/.aidock/cache/*$id*"; then fail "$id：缓存没有清理"; fi

  "$aidock" install "$id" 2>&1 | tee "$log"
  if grep -q 下载安装包 "$log"; then fail "$id：已是最新版却重新下载"; fi

  if ! "$aidock" uninstall "$id" 2>&1 | tee "$log"; then
    # 有的应用（WorkBuddy）装完会自动启动：应当提示先退出，退出后能卸载
    grep -q 正在运行 "$log" || fail "$id：卸载失败"
    [ "${RUNNER_OS:-}" = Windows ] || fail "$id：不应在运行"
    pwsh -NoProfile -File scripts/ci/stop-apps.ps1
    "$aidock" uninstall "$id"
  fi
  listed "$id" 未安装
  # 卸载程序会先删安装记录、再在后台删文件，AIDock 应当等文件删完才返回
  if [ "$id" = doubao ] && [ "${RUNNER_OS:-}" = Windows ]; then
    [ ! -e "$LOCALAPPDATA/Doubao/Application/uninstall.exe" ] || fail "$id：文件还没有删完"
  fi
  echo "::endgroup::"
done
