#!/bin/sh
# cloudBox Linux 通用包卸载脚本（需 root）。
# 默认保留 data/、config/、logs/；使用 --purge 时连同数据与 cloudbox 用户一并删除。
set -e

APP=/opt/apps/cloudbox
PURGE=0
for arg in "$@"; do
  case "$arg" in
    --purge) PURGE=1 ;;
    *) echo "未知参数：$arg（仅支持 --purge）" >&2; exit 1 ;;
  esac
done

if [ "$(id -u)" -ne 0 ]; then
  echo "请使用 root 运行本脚本（sudo ./uninstall.sh）" >&2
  exit 1
fi

if command -v systemctl >/dev/null 2>&1; then
  systemctl stop cloudbox.service >/dev/null 2>&1 || true
  systemctl disable cloudbox.service >/dev/null 2>&1 || true
fi
rm -f /usr/lib/systemd/system/cloudbox.service /etc/systemd/system/cloudbox.service
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload >/dev/null 2>&1 || true
fi

rm -rf "$APP/bin" "$APP/config/config.toml.example"

if [ "$PURGE" = "1" ]; then
  rm -rf "$APP"
  if id -u cloudbox >/dev/null 2>&1; then
    userdel cloudbox >/dev/null 2>&1 || true
  fi
  echo "cloudBox 已卸载并清除全部数据。"
else
  echo "cloudBox 已卸载。已保留数据与配置：$APP/data、$APP/config、$APP/logs"
  echo "如需一并删除请重新运行：./uninstall.sh --purge"
fi
