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
  if compgen -G "$HOME/.aidock/cache/*$id*"; then fail "${id}：缓存没有清理"; fi

  "$aidock" install "$id" 2>&1 | tee "$log"
  if grep -q 下载安装包 "$log"; then fail "${id}：已是最新版却重新下载"; fi

  # 打开后应用在运行：卸载应当提示先退出，用 aidock quit 退出后能卸载
  "$aidock" open "$id"
  sleep 12
  if "$aidock" uninstall "$id" >"$log" 2>&1; then fail "${id}：没有启动，或运行时仍被卸载"; fi
  cat "$log"
  grep -q 正在运行 "$log" || fail "${id}：运行时卸载，提示不对"
  start=$SECONDS
  # 有的应用收到退出请求也不退出（比如在等登录），列出它的进程便于排查，再强制退出
  if ! "$aidock" quit "$id"; then
    # shellcheck disable=SC2009 # 要看完整路径和父进程，pgrep 做不到
    [ "${RUNNER_OS:-}" = Windows ] || ps -axo pid,ppid,comm | grep '/Applications/' || true
    "$aidock" quit --force "$id"
  fi
  echo "退出用时 $((SECONDS - start)) 秒"
  "$aidock" uninstall "$id"
  listed "$id" 未安装
  # 卸载程序会先删安装记录、再在后台删文件，AIDock 应当等文件删完才返回
  if [ "$id" = doubao ] && [ "${RUNNER_OS:-}" = Windows ]; then
    [ ! -e "$LOCALAPPDATA/Doubao/Application/uninstall.exe" ] || fail "${id}：文件还没有删完"
  fi
  echo "::endgroup::"
done
