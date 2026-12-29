# 使用 Quant 托管 Linux 站点

Linux x64 发行版提供 `quantxzemo deploy`。同一程序负责启动站点、检查运行状态、管理签名升级和恢复上一程序。HTTPS 证书由外层反向代理管理。桌面用户仍使用原有入口。

## 新建站点

1. 准备专用系统用户和持久化目录。将 HTTPS 域名转发到本机端口，保留公开 Host。限制回源端口仅供受信代理访问。不要把数据目录映射到静态文件目录。
2. 用该系统用户启动以下命令。首次安装从官方发行页获取签名清单并校验对应 Linux 程序和网页，要求网络能访问 GitHub Releases。部署根目录已有用户数据但缺少版本指针时拒绝初始化。
3. 在服务器上打开部署目录的 `invite.txt`，使用首位所有者的一次性邀请码注册。有效期 24 小时，请勿发到聊天或日志。已有账户的站点不会因此生成新用户。

```sh
/opt/quant/quantxzemo deploy --init --root /srv/quant \
  --origin https://desk.example.com --port 9080
```

安装成功后，将进程管理器的启动命令改为以下内容。后续重启只打开原目录，不自动升级。

```sh
exec /srv/quant/current/quantxzemo deploy --root /srv/quant \
  --origin https://desk.example.com --port 9080
```

## 复用已有站点

已有 `current -> releases/版本目录`、`data/app.sqlite3` 和 `data/auth/accounts.sqlite3` 的站点可以先从网页升级到带部署命令的版本。核验本地备份，确认无待对账、执行中或排队中的任务。保留旧启动参数，设置新命令后重启一次。无需搬迁数据库或重新绑定插件，不在原目录执行初始化。

若平台代理把 Host 改成节点名及分配端口，同时传递公开域名作为 X-Forwarded-Host，使用以下配置。将示例主机名换成实际回源主机，端口通过环境传入。端口优先级为 `--port`、`QUANTXZEMO_PORT`、`PORT`、`SERVER_PORT`。

```sh
cd /srv/quant
exec ./current/quantxzemo deploy --origin https://desk.example.com \
  --upstream-host node.example.net --bind 0.0.0.0 --full --idle-start
```

- `--origin` 只接受规范 HTTPS 来源，可带非标准端口。网页与 MCP 共用同一公开域名。代理必须原样传递 Origin。代理回源使用 HTTP，请限制网络可达范围。
- 默认 `--bind 127.0.0.1`，默认后端为 `127.0.0.1:8787`，可用 `--backend-port` 调整。两个端口必须不同。使用 `--upstream-host` 时同时核对回源 Host 和公开 X-Forwarded-Host。
- `--root` 默认为工作目录。外部数据目录可以通过绝对路径 `--data` 指定，须与程序和备份目录隔离。启动目录和服务用户必须保持一致。
- 默认只启用网页、MCP 和研究服务。按需逐级加入 `--runner`、`--enable-live`、`--allow-plugin-live`。三项同时启用可用 `--full`。只有账户所有者和已具备相应签名授权的插件才有实盘权限。只读和共享工作区权限保持不变。
- 首次迁移建议加 `--idle-start`。发现活动任务、待对账委托或执行禁用标记时只提供网页和研究服务。核对原因后重新启动。已有 `TRADING_DISABLED` 标记不会被删除。
- 部署命令不会自动创建交易账户、开启新策略或发送订单。需要明确启动策略时仍由工作台或具备相应权限的插件提交。停机可以使用 SIGTERM、SIGINT 或控制台 `stop`。

## 验证与升级

检查 `/health` 版本、网站和 `/research/`。未登录的 `/mcp` 请求应要求认证。通过 `workspace_status` 确认工作区和执行端权限，通过 `execution_status` 核对任务。若只启用研究，执行端保持关闭。

管理员从本人工作区发起[站点更新](updates.md)。部署进程只接受当前网页子进程通过私有套接字发来的签名版本请求。下载完成后临时停止接收请求，在写锁内再次检查任务、生成含账户、交易账本和回测汇总的升级备份并校验，再切换 `current`。如果新程序健康检查失败，尝试切回原程序。程序回退只改变版本指针，数据库恢复需要经核验的备份。

跨版本更新先由现有部署进程制作快照。升级到 0.5.1 时，旧进程可能暂存 v2，再由新版下载服务从已验证的副本导出 v3。部署进程可在下次维护时通过 `current/quantxzemo deploy` 重新启动，随后直接创建 v3。不要在有活动任务时重启。

更新页面会将备份交付给更新者。浏览器回读并校验成功后才删除对应服务器副本。下载中断时保留可重试副本。密钥、会话、授权凭据以及完整行情归档需要分开管理。保留现有服务器的私有数据和密钥目录，避免将站点备份当成可直接接管交易的完整镜像。
