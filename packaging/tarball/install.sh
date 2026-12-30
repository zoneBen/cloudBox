#!/bin/sh
# cloudBox Linux 通用包安装脚本（需 root）。默认安装到 /opt/apps/cloudbox 并启用 systemd 开机自启。
set -e

APP=/opt/apps/cloudbox
UNIT=/usr/lib/systemd/system/cloudbox.service
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)

if [ "$(id -u)" -ne 0 ]; then
  echo "请使用 root 运行本脚本（sudo ./install.sh）" >&2
  exit 1
fi
if [ ! -f "$SCRIPT_DIR/bin/cloudbox-server" ]; then
  echo "未找到 $SCRIPT_DIR/bin/cloudbox-server，请在解压后的 cloudbox-<版本>/ 目录中运行" >&2
  exit 1
fi
case "$(uname -m)" in
  x86_64|amd64|aarch64|arm64) ;;
  *) echo "警告：当前架构 $(uname -m) 未在官方包支持列表（x86_64 / aarch64）" >&2 ;;
esac

# 创建系统用户
if ! id -u cloudbox >/dev/null 2>&1; then
  if command -v useradd >/dev/null 2>&1; then
    useradd --system --home-dir "$APP" --shell /usr/sbin/nologin cloudbox || true
  else
    adduser -S -h "$APP" -s /sbin/nologin cloudbox || true
  fi
fi

install -d -m 755 "$APP" "$APP/bin"
install -d -m 750 "$APP/config" "$APP/data" "$APP/logs"

# 升级时保留已有数据与配置
install -m 755 "$SCRIPT_DIR/bin/cloudbox-server" "$APP/bin/cloudbox-server"
install -m 640 "$SCRIPT_DIR/config/config.toml.example" "$APP/config/config.toml.example"
if [ ! -f "$APP/config/config.toml" ]; then
  install -m 640 "$SCRIPT_DIR/config/config.toml.example" "$APP/config/config.toml"
fi

# systemd unit
if [ -d /usr/lib/systemd/system ]; then
  install -m 644 "$SCRIPT_DIR/systemd/cloudbox.service" "$UNIT"
else
  mkdir -p /etc/systemd/system
  install -m 644 "$SCRIPT_DIR/systemd/cloudbox.service" /etc/systemd/system/cloudbox.service
fi

chown -R cloudbox:cloudbox "$APP/config" "$APP/data" "$APP/logs" 2>/dev/null || true
chmod 750 "$APP/config" "$APP/data" "$APP/logs"

if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  systemctl enable cloudbox.service
  systemctl restart cloudbox.service
  echo "cloudBox 已安装并启动（已设置开机自启）。"
  echo "管理界面：http://127.0.0.1:8787/  配置文件：$APP/config/config.toml"
else
  echo "未检测到运行中的 systemd，请手动执行：$APP/bin/cloudbox-server --config $APP/config/config.toml"
fi
