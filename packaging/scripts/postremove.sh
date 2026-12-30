#!/bin/sh
# deb postrm: $1=remove|purge；rpm %postun: $1=剩余安装数
APP=/opt/apps/cloudbox
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload >/dev/null 2>&1 || true
fi
# 默认保留 data/、config/、logs/；deb purge 或显式 CLOUDBOX_PURGE_ON_REMOVE=1 时清除
if [ "$1" = "purge" ] || [ "${CLOUDBOX_PURGE_ON_REMOVE:-0}" = "1" ]; then
  rm -rf "$APP/data" "$APP/config" "$APP/logs" "$APP/bin" 2>/dev/null || true
  rmdir "$APP" 2>/dev/null || true
fi
exit 0
