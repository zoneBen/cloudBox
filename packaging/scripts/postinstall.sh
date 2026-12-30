#!/bin/sh
set -e
APP=/opt/apps/cloudbox

if ! id -u cloudbox >/dev/null 2>&1; then
  if command -v useradd >/dev/null 2>&1; then
    useradd --system --home-dir "$APP" --shell /usr/sbin/nologin cloudbox 2>/dev/null || true
  else
    adduser -S -h "$APP" -s /sbin/nologin cloudbox 2>/dev/null || true
  fi
fi

mkdir -p "$APP/bin" "$APP/config" "$APP/data" "$APP/logs"
if [ ! -f "$APP/config/config.toml" ] && [ -f "$APP/config/config.toml.example" ]; then
  cp "$APP/config/config.toml.example" "$APP/config/config.toml"
fi

chown -R cloudbox:cloudbox "$APP/config" "$APP/data" "$APP/logs" 2>/dev/null || true
chmod 750 "$APP/config" "$APP/data" "$APP/logs" 2>/dev/null || true

if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload >/dev/null 2>&1 || true
  systemctl enable cloudbox.service >/dev/null 2>&1 || true
  systemctl restart cloudbox.service >/dev/null 2>&1 || true
fi
exit 0
