# 启动、部署和恢复

## 本机与服务器

Windows 双击解压目录中的 `QuantXZeMo.exe`。浏览器自动打开 [工作台](http://127.0.0.1:8787/)，也可手动访问。新用户选择「注册」，已有账号直接登录。网页注册、登录和共享均无需在终端生成访问凭据。用户名可以是 1–48 个中文、字母、数字、点、短横线或下划线，经过规范化后按小写比较。密码为 8–128 个字符，不能全是空格。

点击用户名，从「账号设置 → 软件更新」检查稳定发行版。手动升级时请将完整包解压到独立目录，先确认没有运行、排队、待对账或后台自动回测任务。备份并校验后停止旧服务，保持原操作系统用户、数据目录、端口与外部站点配置，启动新程序。[更新与回退](updates.md)

0.5.0 的桌面入口、脚本、样式和浏览器图标会带上版本号。若原先打开的标签页仍显示旧界面，请打开[新版入口](http://127.0.0.1:8787/?v=0.5.0)。在独立服务器上使用自己的域名和端口。旧书签 `/lab/#settings` 会自动跳到 `/#settings`，保留 `/lab/` 入口供旧链接和更新器校验使用。

Linux 可直接使用[通用站点部署](deployment.md)接入 HTTPS 代理和受管升级。

[插件绑定](mcp-setup.md)保留已有授权，旧版本机命令连接不再提供。已有实盘绑定切换到新版插件后能直接启停。普通研究与共享只读权限不升级。终端手动启动并需要插件绑定时设置 `QUANTXZEMO_MCP_ORIGIN=local`，团队站点配置本服务的 HTTPS 地址。


从 QuantXZeMo 0.1.0 本机桌面版升级时，请先关闭旧程序，保留原数据目录。若该目录有旧版授权库且 `local` 工作区尚无人关联，程序会自动打开本机升级入口。10 分钟内在注册页勾选「关联本机旧版工作区」即可关联原有策略、任务及账本。未勾选时创建独立空间。关联前仍可重新启动桌面程序，退出当前账号，在注册新账号时勾选。一个旧工作区只能关联一次。普通网页访问、`--no-open` 和远程部署均不会提供认领凭据。其他旧工作区和 GateQuant 账号不按同名自动分配。

默认仅监听本机 8787 端口。桌面和服务器可用全局 `--data`，也可设置 `QUANTXZEMO_DATA`，命令行优先。Windows 默认使用本机用户的 LocalAppData 下的 QuantXZeMo/data。Linux 优先使用 XDG_DATA_HOME 下的 quantxzemo，未设置时使用 `~/.local/share/quantxzemo`。正式启动建议统一指定绝对路径，确保各角色连接同一目录。静态网页路径和数据目录必须分开。

```sh
export QUANTXZEMO_DATA="$HOME/qx-data"
./quantxzemo web --no-open --listen 127.0.0.1:8787
```

- 桌面默认同时运行网页、回测队列和策略执行端。退出程序会结束这些进程。如需独立启停，在同一数据目录中分别运行下面三条命令。每个目录仅运行一个 runner。`worker --once` 优先处理一个排队任务，队列空闲时最多推进一个到期的自动回测。持续更新需要常驻的回测工作进程。

```sh
./quantxzemo web --no-worker --no-runner --no-open --listen 127.0.0.1:8787
./quantxzemo worker
./quantxzemo runner
```
- 如需在本机访问远端服务器，在本机运行 `ssh -L 18787:127.0.0.1:8787 user@server`，替换登录名和主机后，打开 [转发入口](http://127.0.0.1:18787/)。公网部署应配受控入口、HTTPS、访问限制和日志脱敏。应用本身提供 HTTP，本地默认允许普通用户注册，公网可强制使用邀请码。不要直接公开端口。反向代理须保留原始 Host，HTTPS 部署可设置 `QUANTXZEMO_SECURE_COOKIE=1`。
- 登录会话有效期为 12 小时。退出登录终止当前会话。修改密码会注销该账号的全部会话。服务端使用 Argon2id 及独立随机盐存放密码校验值。注册、登录和改密共用每个直连 IP 每分钟 20 次的限制。反向代理后的用户可能共享额度。
- 「账号设置」可按已注册的用户名添加或撤销只读共享。获授权者可在「切换工作区」进入，查看和下载被共享的策略、报告、行情和模拟账本。撤销后正在该共享空间中的会话会失效。公共归档和事件对所有登录用户可读。工作区 ID 与用户名分开，CLI 路径只用小写字母、数字、连字符或下划线。

### 注册和邀请

- 站点只需提供 [登录页](http://127.0.0.1:8787/#login) 和 [注册页](http://127.0.0.1:8787/#register)。对外部署时把示例中的本机地址替换为本站 HTTPS 域名。旧的 `/invite` 链接前往注册页。
- 管理员进入自己的工作区，打开「账号设置 → 邀请码」。可以自定义邀请码，也可以留空生成。分别复制注册链接和邀请码。邀请码不会出现在 URL 中。普通邀请码可限制名额和有效天数，管理员邀请码限用一次。完整内容只在创建后显示，列表只保留尾号。撤销不会更改已注册的账号。
- 普通用户和管理员各自管理自己的工作区。管理员可以配置注册策略及签发邀请。站点启用[网页升级](updates.md#在网站升级)后，各管理员在自己的工作区都能部署签名的稳定版。升级会重启全站，各工作区的交易权限和只读共享规则不变。若另外开启[升级备份下载](updates.md#下载升级备份)，所有管理员可通过备份读取全站账号密码校验值、策略和交易记录。只向受信任的管理员发出邀请。
- 新站的第一个账号为管理员。升级时选择唯一最早注册的账号，若创建时间并列，不会猜测管理员身份。服务器可设 `QUANTXZEMO_REQUIRE_INVITE=1` 强制受邀注册，网页不能解除。没有账号的受邀站点需另设 `QUANTXZEMO_BOOTSTRAP_INVITE_FILE` 指向受保护的普通文件，写入新生成的随机码，长度至少 16 字符，文件不超过 128 字节，24 小时内使用。这个文件只在账号库为空时生效，完成注册后可删除。
- 如需为首位管理员的空工作区预先准备行情和模型，可将 `QUANTXZEMO_INITIAL_SOURCE` 设为 `{"venue":"gate","symbol":"ETH_USDT","reference":"BTC_USDT","interval":10}`。配置使用公开行情。新模型可在策略的数据输入中选择。未配置此项时，服务仍会为已保存而缺少数据源的精细策略准备匹配选项。

### 实盘授权

在「启动策略 → 主网实盘」可直接查看服务状态。若提示「本站已关闭实盘」，检查网页进程的启动参数和服务管理器实际传入的环境变量。若提示「执行端已关闭实盘」，检查独立执行器的环境。这个限制与 API 账户核验无关。环境变量变更需要相应进程重新启动，重启前必须确认所有执行、排队、对账、后台回测任务已清空并完成备份。

| 设置 | 效果 |
| --- | --- |
| `QUANTXZEMO_ENABLE_LIVE=0` | 禁止实盘。网页与执行端任一进程明确关闭，均不能通过所有者核对 |
| `QUANTXZEMO_ENABLE_LIVE=1` | 部署允许实盘。只在经过授权的部署中设置，仍需满足账户和任务条件。独立执行器与网页需分别配置 |
| `QUANTXZEMO_AGENT_LIVE=0` | 在网页进程额外禁用插件实盘工具，保留查询、研究及已绑定权限。适合仅由网页确认的站点 |
| `QUANTXZEMO_AGENT_LIVE=1` | 已获本人实盘授权的签名插件可以请求启停。该设置不会解除站点限制，也不会提升只读、研究或共享权限 |

未设置变量时沿用原有桌面行为。对外部署建议显式设置两个开关。网页和执行器在同一进程运行时只需配置一次。服务就绪后点「刷新状态」可以保留已填写的参数。刷新不会启动交易。检查进程的实际配置时请勿公开包含凭据的完整环境或日志。

### 行情服务与任务

- 默认 `web` 进程包含回测工作进程。若配置 `--no-worker`，请启动使用同一数据目录的 `worker`。关闭浏览器不会中止已经提交的行情准备或模拟计算。队列中有尚未生成输入快照的任务时，保持网页和工作进程版本一致。
- 反向代理需让 `/api/desk/terminal/live` 的事件流及时刷新，禁用响应缓冲和缓存。网页通过同源会话订阅，不需要浏览器持有交易所密钥。允许应用访问所选平台的公开 HTTPS 和 WSS 地址。推送不可用时，应用会尝试同平台的短间隔公开请求。
- `workspaces/<工作区>/cache/market-v1.sqlite3` 为按需建立的公开回测缓存。这里不存账户密钥或实时未收盘 K 线。它不在备份清单内，恢复后的首次扩展区间可能重新请求缺少的行情。已完成报告引用的固化归档和任务快照随备份保留。
- 0.3.8 的自动回测状态和增量记录保存在 `app.sqlite3`，随备份保留。关闭网页不会结束任务，恢复的工作进程会继续已开启的自动回测。需要停用时在「回测记录」暂停。回退前应暂停自动任务并确认队列清空，使用升级前校验过的独立备份和对应版本。不要混用旧工作进程与新网页服务。

## 模拟执行

在「交易运行」选择已保存策略可直接跟随新行情。若需复盘，选择已完成的回测后启动固定回放。相同任务使用同一账本，重复运行不重复成交。以下命令仅供独立启动执行端时使用。在「账号设置」展开「工作区信息」，把实际 ID 填到环境变量中。

```sh
export QUANTXZEMO_WORKSPACE='替换为工作区ID'
./quantxzemo trader --workspace "$QUANTXZEMO_WORKSPACE" --account demo --spec examples/rising.json
./quantxzemo trader --workspace "$QUANTXZEMO_WORKSPACE" --account demo --spec examples/rising.json --receipts examples/receipts.json
```

同一交易所、执行环境和账户同时只能有一个写入进程。第二个命令使用 recorded 环境，第一个是 paper，账本相互独立。账本固定绑定合约、工作区、策略、模拟成本和版本。策略变更后用新的模拟账户运行。可在工作台「交易运行」查看持仓和待处理委托。

加上 `--follow` 后，程序保持运行并关注任务文件和回执文件的修改时间及长度。提供方应在同一文件系统内写完文件后原子替换，追加的数据必须包括完整的历史前缀。它不会自动订阅交易所。未提交的样本不进入账本，缺失行情需要补齐后再继续。启动时需要有效的任务文件。启动后文件暂时消失、JSON 不完整或收到未知回执时，执行端等待下一次文件变化，已提交的历史保持原样。

录制格式为 `quantxzemo.receipts.v1`。每个采样时点提供一批。已知回执按首次可见时间和发生时间处理，相同键的重复回执只入账一次。外部成交 ID 冲突将报错。缺少批次或 `unknown` 会冻结推进。补齐时须给出 `reconciled` 状态，`positions` 为实际多空手数，`resting` 为剩余委托号到剩余手数的映射。恢复前比较全部剩余委托和两侧持仓。示例见 [录制回执](../examples/receipts.json)。

## 目录与备份

```text
安装目录/
  releases/版本号/        程序、网页、模板
  current                 可选的 Linux 版本指针

数据目录/
  app.sqlite3              资产、版本、队列、执行归属
  market.sqlite3           热行情与事件
  market/parquet/          共享历史行情
  workspaces/<id>/inputs/  私有历史行情
  workspaces/<id>/runs/    任务和各次尝试
  execution/<venue>/<environment>/<account>/ledger.sqlite3
  auth/accounts.sqlite3    账号、只读授权、会话摘要

独立备份目录/
  快照名/backup.json
  快照名/backup.sha256
  快照名/data/
```

```sh
./quantxzemo --data ./lab backup --include-accounts --output ./snapshots/before-upgrade
./quantxzemo check-backup --from ./snapshots/before-upgrade
./quantxzemo restore --from ./snapshots/before-upgrade --output ./restored
./quantxzemo --data ./restored web --no-open --no-worker --no-runner --listen 127.0.0.1:8788
```

如需恢复后用原账号访问原有工作区，请像上面一样加 `--include-accounts`。该选项导出账号、密码校验值和共享关系，排除所有会话及旧版授权库。恢复后需重新登录。备份包含敏感信息，请限制访问并分开保管加密副本。

命令行不加 `--include-accounts` 时不含账号库。仅恢复此类快照后，重新注册同名用户无法接管原空间。网站升级自动包含账号。使用 0.4.8 或更新版本校验和还原精简备份，仍支持旧版完整备份。

**精简备份**适合任务空闲时保存工作区。保留账号选项所含数据、权限、设置、策略版本、草稿、模型、信号指令、交易账本和已完成的回测报告。可直接查看成交明细、净值、盈亏和最大回撤。已完成任务的 `job.json` 与报告同一份，恢复时按摘要重建运行目录中的副本。报告内原有的持仓量等输入保留原样，便于校验。服务器的工作数据不受影响。

精简包省略行情数据库、共享和私有 K 线文件、标记价格、逐笔行情和预热归档。恢复目录带有 `COMPACT_RESTORE`。查阅原始报告不需要行情，精确回放、依赖原始行情的复核或继续原账本需要补齐原归档。交易所可能不再提供某段数据，补抓的公开行情也可能不同。重新导入相同指纹的归档后再次打开报告。校准策略的决策及原清单单独恢复到 `workspaces/<id>/signal-records/`，不占用重新导入完整归档的位置。

**完整备份**适合保留自己上传的行情、需要离线复盘或有尚未完成的普通回测时使用。手工执行下列命令，将完整包保存在受保护的位置。在 0.4.6 等旧版上，备份默认包含独立行情，请省略 `--full`。

```sh
./quantxzemo --data ./lab backup --include-accounts --full --output ./snapshots/with-market
./quantxzemo check-backup --from ./snapshots/with-market
```

备份针对指定的应用数据目录。自己指定到其他目录的命令行报告、独立任务文件、发布包、密钥和外置数据源需另外保管。抓取一致数据库快照时申请排他锁，正在写入时可能要求稍后重试。SQLite 使用 VACUUM INTO 创建快照。不可变归档和报告按清单复制。校验包含数据库完整性、外键、文件摘要及任务到数据和账本的引用。校验值能发现文件损坏，不能代替可信来源或异地副本。

策略组件或本机逐笔归档在准备阶段依赖外置文件。待处理和运行中的此类任务会阻止备份。已失败或已取消、且已结束并释放租约的准备任务保留策略快照、错误和最后进度。恢复后它们仍在原状态，不会自动执行。手动重试需要原数据源。两种备份都会校验已完成的报告、任务输入摘要和交易账本。完整备份还会校验需要的行情归档。

恢复只接受新目录或空目录。旧领取凭据失效，未完成的回测恢复为排队。恢复目录含 `TRADING_DISABLED`，独立策略端与 API 执行保持禁用。核对模拟账户后，仅对单次命令使用 `--acknowledge-restore` 可执行命令行模拟。**不要把旧快照覆盖到已有新增成交的目录。** 先并排核对时间、持仓、剩余委托和报告。交易所账户元数据可能随业务库保留，密钥和凭据库不在备份中。另见 [账户和执行边界](workbench.md)。

## Linux 服务与版本回退

发布包的 `linux/` 目录提供 web、worker 和按账户启动的 trader 服务单元。源码中对应 `deploy/linux/`。服务模板预期存在专用的 `quantxzemo` 用户和组，安装根为 `/opt/quantxzemo`，数据为 `/var/lib/quantxzemo`。管理员将版本目录放入 releases 后，可在独立测试目录先演练指针切换。

```sh
# 在已解压的 Linux 发行目录运行。目标路径须由当前用户持有。
home="$HOME/quant-lab"
mkdir -p "$home/releases"
cp -a . "$home/releases/0.3.1"
sh linux/activate.sh "$home" 0.3.1
"$home/current/quantxzemo" --version
```

切换脚本只检查发布清单和切换 `current`，不会启停进程或改写数据。正式升级前先验证备份，用恢复副本检查数据库和检查点，再按角色重启。上一版仅适合继续读取已验证兼容的旧任务和旧模拟账本。它不识别新的账户执行、事件因子或开仓依据表。保留升级前的快照，不要用上一版在新数据上运行清理、备份或交易。

Linux 提供 `quantxzemo-web.service`、`quantxzemo-worker.service` 和 `quantxzemo-runner.service`。三者使用同一数据位置。重启网页无需重启后两个服务。交易所任务若因执行端中断进入待对账，先在交易所核查余额、持仓、挂单和保护单。系统不会在重启后自动恢复真实下单。

命令行模拟服务模板 `quantxzemo-trader@.service` 读取 `/etc/quantxzemo/<实例名>.json`，可在 `/etc/quantxzemo/<实例名>.env` 中设置 `QUANTXZEMO_WORKSPACE`，默认使用 `local`。该服务拒绝带恢复禁用标志的数据。安装、数据和备份目录应彼此独立。

## Docker

从 Linux 发布包目录构建。附带的 Dockerfile 使用静态程序和本地网页资源，构建时不从外部拉取基础镜像。不要在源码根目录直接执行这些命令。

```sh
docker compose config --quiet
docker compose build
docker compose up -d web worker runner
# 在网页注册。以下两行仅用于额外运行独立的 CLI 样例。
export QUANTXZEMO_WORKSPACE='替换为工作区ID'
docker compose run --rm trader
```

默认对宿主机仅发布 127.0.0.1:8787。容器以 UID/GID 10001 运行，应用目录只读，命名卷 `quant-data` 挂载到 `/data`。在 Linux 宿主机以合适权限建立独立备份目录并允许该 UID 写入。为避免备份落在版本目录中，可将 compose 文件中的 `./backups` 替换为固定绝对路径。维护角色示例为

```sh
docker compose run --rm maintenance backup --include-accounts --output /backups/snapshot-01
docker compose run --rm maintenance check-backup --from /backups/snapshot-01
docker compose run --rm maintenance restore --from /backups/snapshot-01 --output /backups/isolated-restore
```

恢复结果留在独立路径，核对后再为新的测试实例挂载。不要执行会移除持久卷的清理操作。本次验证覆盖离线镜像、容器运行和 Compose 配置校验，没有在现有 Docker 服务上部署。

## 本机策略目录

默认情况下，各工作区从自己的 `learning/` 目录读取本机数据源。外置目录需要保留数据根目录的 `strategy-home.json` 以及对应的私有工作区目录。升级会替换程序与网页文件，私有文件请保存在两个目录之外。数据库备份无法代替外置行情、价格模型与校准状态的独立备份。详见[本机数据源部署](components.md#部署本机数据源)。
