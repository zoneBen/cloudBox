cloudBox Linux 通用包
=====================

安装（root）：
  sudo ./install.sh
  - 安装到 /opt/apps/cloudbox（bin/ config/ data/ logs/）
  - 写入 systemd 服务 /usr/lib/systemd/system/cloudbox.service 并默认开机自启
  - 默认监听 127.0.0.1:8787，浏览器访问 http://127.0.0.1:8787/
  - 如需远程访问：编辑 /opt/apps/cloudbox/config/config.toml，将 server.bind 改为 0.0.0.0:8787
    并设置 server.api_token（非回环监听未设置 token 将拒绝启动），然后 systemctl restart cloudbox

卸载（root）：
  sudo ./uninstall.sh           # 保留数据与配置（/opt/apps/cloudbox/data、config、logs）
  sudo ./uninstall.sh --purge   # 连同数据与 cloudbox 系统用户一并删除

日志：/opt/apps/cloudbox/logs/cloudbox.log（按天滚动）
