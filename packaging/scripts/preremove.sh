#!/bin/sh
# deb prerm: $1=remove|upgrade|failed-upgrade|deconfigure；rpm %preun: $1=剩余安装数
case "$1" in
  remove|0)
    if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
      systemctl stop cloudbox.service >/dev/null 2>&1 || true
      systemctl disable cloudbox.service >/dev/null 2>&1 || true
    fi
    ;;
esac
exit 0
