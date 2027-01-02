# 外部 AI 和 MCP

每个部署使用自己的站点地址。插件从网页签发的一次性绑定信息识别站点、账号、工作区和权限。无需为不同网址生成不同插件。公开发行版提供服务端，客户端按各自的安装方式管理。

## 绑定和切换

1. 登录目标站点，打开「外部 AI → 插件绑定」，选择工作区与权限，点「复制绑定信息」。
2. 打开可信插件的绑定页，粘贴，核对站点、账号和工作区，点「绑定」。兑换时无需再次登录。首次启用时如未打开绑定页，可通过支持该功能的客户端调用 `connection_manage`。
3. 使用 `workspace_status` 核实当前身份、工作区和可用权限。切换站点或账号请从连接管理中选择，移除连接后在网页授权列表核对是否已撤销。

从客户端插件 1.2.2 起，Windows 商店版 Codex 更新后会在同一系统用户下复用经过核验的原连接。首次升级仅认领与安装记录一致的唯一旧授权目录，无法唯一确定时请通过 `connection_manage` 重新绑定。已解绑、已撤销或更换客户端时不会自动选择其他授权。旧会话若仍只显示连接管理和状态工具，新开会话即可重新加载工具列表。

`QX1.` 开头的内容等同一次性验证码。5 分钟内有效，重新复制会作废先前未兑换的信息。兑换前保持网页登录状态。切勿粘贴到聊天、命令行、工具参数或工单。误发时立即作废并检查授权列表。退出网页不会撤销已兑换的连接，丢失设备时应在站点撤销授权。

## 通过 MCP 编写策略

先用 `workspace_status` 核实服务器、账号和权限，再从 `strategy_list` 读取当前策略库的 `revision`。确认服务器返回的 `tools/list` 包含 `strategy_get.as_source` 和 `strategy_check.source`。旧服务器没有这些字段时，更新客户端无法令旧服务端编译新语法。源码是 UTF-8 的 [QXS 1](qxs.md)，在工作台编译成功后也可直接点击「复制 MCP 校验参数」。

1. 读已有源码时向 `strategy_get` 传 `strategy_id`、`as_source: true`。可选 `revision` 读取旧策略库，或用 `source_job_id` 指定同一策略的可见回测。若返回 `next_offset`，后续请求保持相同的查询和响应中的 `revision`，将 `source_offset` 设为 `next_offset`。按顺序拼接 `source` 直到 `next_offset` 为 null，并核对各页的 `source_fingerprint` 相同。每页最多 12,000 个字符。
2. 校验源码时向 `strategy_check` 传当前库版本、源码和输入。下例中的版本号 0 只适用于新库。省略 `source` 可对已有脚本改 `parameters`。还可以用 `source_revision` 选历史库，或用 `source_job_id` 选回测版本。三种来源互斥。源码或参数模式不能同时传 `changes`。
3. 仅回测时将相同的 `strategy_id`、`source` 和 `parameters` 放进 `backtest_submit.variants[]`，并把校验返回的 `fingerprint` 填入该项 `expected_fingerprint`。顶层 `source` 仍指定行情。先校验整批，最多 32 组。需要复用工作区固定行情的精细分仓策略可用 `source: "public"` 和 `workspace_snapshot: true`，不可同时设自动跟随、其他行情或交易归档。
4. 保存时用 `strategy_save`，传与校验时一致的目标 ID、名字、参数、来源、当前库版本和预期指纹。创建或另存须提供 `target_id`。更新原 ID 还要显式传 `replace: true`。版本冲突时重读策略库。不会自动启用策略、切换交易账户或改写正在运行的版本。
5. 用 `backtest_detail` 的 `section: "profile"` 查看策略和回测覆盖设置。回调所用的 `source_job_id` 只复制冻结策略，研究专用的 `settings`、日期和行情另传。回测报告 `fingerprint` 标识策略快照，成交复现还需相同的输入、成本、撮合与市场数据。

下面是可直接用于新库 `strategy_check` 的独立例子。使用 `strategy_save` 时增加上一步返回的 `expected_fingerprint`。校验不会写库。

```json
{
  "revision": 0,
  "strategy_id": "CODE-PCT",
  "target_id": "CODE-PCT",
  "source": "qxs 1\nstrategy CODE-PCT \"本金比例示例\"\nsymbol ETH_USDT\nperiod 15m\ninput float stake = 3 range 0.1 10\nset leverage = 2\nplot trend = EMA(close, 20)\nlong = price > cur.trend\nexit_long = price < cur.trend\nsize_principal = stake\nstop_long = 2\n",
  "parameters": {"stake": 5}
}
```

## 按 ID 清理策略

在本人工作区先用 `strategy_list` 核对名称、合约、默认策略和当前 `revision`。用户明确指定删除范围后，`strategy_delete` 接收该版本和 `strategy_ids` 数组，每批 1 至 32 个精确 ID，成功后只新增一个策略库版本。若目标包含默认策略、系统基线、重复或不存在的 ID、在用或待对账的策略，或提交前版本已变化，整批取消。只读和共享连接不提供删除操作。

历史回测、执行账本和旧策略版本保留。误删后可用回执的 `source_revision` 查原配置，配合当前库版本、原 `strategy_id` 和同名 `target_id`，通过 `strategy_check` 和 `strategy_save` 单独恢复。若工具列表没有 `strategy_delete`，请核对服务器、插件版本和连接权限。

## 持仓量来源

`strategy_get` 和 `strategy_save` 支持路径 `/data_sources`。例如传 `{"/data_sources":{"open_interest":{"mode":"custom","exchanges":["binance"]}}}`，持仓量只取币安。再加入 `"okx"` 时合计两所。成交保持在所选账户。保存前检查策略库修订号，已运行的任务和历史快照保持原配置。

`backtest_submit` 与直接运行默认继承各策略的设置。研究可通过 `variants[].changes` 改本次策略，或用顶层 `data_sources` 临时统一覆盖。`{}` 恢复默认。旧版附加列表只供兼容。读取 `data_sources`、`resolved_sources` 和报告缺口说明核对组合，不与强制日档混用。完整示例见[接口契约](api.md)和[工作台行情设置](workbench.md#跟随行情与聚合持仓量)。

## 跨平台补齐与日档复核

策略配置使用 `/backfill_exchanges` 设置历史 K 线备用市场。写入 `["okx","binance"]` 按数组顺序尝试，`[]` 关闭，更新时传 `null` 恢复自动。持仓量在 `/data_sources/open_interest` 中单独设置。读取策略确认配置后，再提交普通回测。

对已保存的 BTC 或 ETH 收盘策略调用 `backtest_submit`，设置 `source="public"`、`exchange="binance"`、`require_daily=true`、固定 UTC 起止时间和 `sample_seconds=60` 或 `300`，使用 K 线撮合。可选 `runtime={"evaluation":"close","matching":"bars"}`。仅限已发布的完整 UTC 日，依赖持仓量的策略不能使用当日零点的未发布样本。该选项禁止自动回测和混用其他行情源。返回的每个任务都应显示 `source="binance-daily"`。

对已完成的 1 分钟日档报告，以 `backtest_detail` 的 `section="entry_review"` 读取逐次入场复核。传入 `review` 对象，包含报告自身的止损因子 ID `factor`、每次名义额 `notional`、滑点跳数 `slip_ticks` 和以基点为单位的止盈费率 `target_fee_bps`。1.6 基点等于 0.016%。每页最多 50 条，下一页沿用相同设置和本页返回的 `before`，到 0 停止。结果中的 `trigger` 是触发价，`exit` 是估算退出成交价。该模型对加仓单独核算，不改变账户账本、收益或回撤。

## 授权边界

| 选择 | 允许的操作 |
| --- | --- |
| 只读查询 | 查询本人可访问的策略、指标、行情、报告、账户与任务。共享成员只允许这一档。 |
| 策略研究 | 在个人工作区保存策略和指标、按 ID 删除非默认策略，执行后台回测与本地模拟。 |
| 直接启停实盘 | 额外允许已绑定且持有对应签名密钥的插件提交 `live_start` 和 `live_stop`。仅限个人工作区所有者。 |

**直接启停会使用真实资金，服务端不再要求二次确认。** 原来通过插件绑定并具有实盘签名权限的授权沿用该权限，升级客户端后直接生效。希望保留只读或研究能力时，撤销旧授权并重新绑定对应档位。旧版本机直连已移除，普通 OAuth 客户端只可获取查询或研究权限。

实盘请求必须匹配持有授权的用户、工作区、动作和参数。客户端按 `direct-v1` 协议提交短时签名，服务端检查时效、一次性随机值及策略版本。旧客户端缺少有效签名时不能启停。服务器仍检查账户环境、交易所核验结果和执行状态。停止策略不会自动平仓或撤销所有挂单，相关处理见[账户和运行说明](workbench.md)。

插件的实盘启停授权不包含调整交易所设置。已匹配账户可按原有授权直接启动。若持仓模式、合约保证金模式或杠杆不符，需由所有者从[网页核对并启动](workbench.md#启动时核对交易所设置)，也可自行调整交易所设置后重新核验。

用 `strategy_get` 读取统一配置。顶层 `margin_mode` 为 `isolated`（逐仓）或 `crossed`（全仓）。旧配置可能只有 `bitget_margin_mode`，保存时两个字段不能共存。全仓使用共享保证金，停止任务不会自动还原交易所设置。

研究和直接启动均可指定 `signal_source`、`sample_seconds` 和 `runtime`。例如 `"runtime":{"evaluation":"20ms","matching":"trades"}`。交易所成交以实际回执为准。普通策略研究可从 `market_archives` 返回的 `trade_archives` 选择数据集，传入 `trade_archive`。用 `backtest_results` 查看每份报告的 `playback`，比较前检查 `same_playback`、`same_market_and_window` 和 `same_tape`。[字段与枚举](api.md#行情与执行设置)

对启用了精细分仓的策略，`strategy_list` 会返回 `venue`、`sample_seconds` 和 `realtime`。无法实时运行时，查看 `realtime_block`。在保存草稿时可分别调整 `/projection/reference`、`/projection/allocation`、`/projection/risk` 和 `/projection/protection`。先用 `strategy_check` 核对依赖，再保存。

选用保存版本直接运行，平台、合约和采样需匹配。历史归档或报告不授予实时运行权限。插件授权范围和交易所设置变更流程保持不变。

策略编辑接受指定可选模块的新增和删除。可指定 `/rules/scores/direction`、`/rules/allocation`、`/rules/reductions`、`/components/screen/direction` 等路径，传完整配置启用，传 JSON 的 `null` 移除。关联字段要在一次编辑中同步调整，例如删除回踩追加时一起核对 `/rules/max_adds`。编译完整草稿后再保存。复制策略不会复制工作区的私有行情文件、模型或授权。

新历史回测未指定期初权益时按 10 USDT 计算。生成报告不会改写已保存策略的启动金额。实盘请求仍须明确指定每个账户的预算、杠杆与名义上限，服务端逐户检查可用余额。逐仓允许同一账户分次启动不同合约，合计预算受账户权益约束。同合约、全仓或需要切换账户持仓模式时禁止并行。查询运行状态时，`feed_state` 表示逐笔行情的阶段，`error` 单独返回任务错误。

## 远程 HTTP 客户端

支持 Streamable HTTP 和 OAuth 的客户端可以配置 `https://quant.example.com/mcp`，将域名替换为实际部署地址。客户端必须能从其运行环境访问该地址。纯云端客户端无法访问用户电脑的回环端口。请在授权页核对实际来源、个人或共享工作区和申请权限。

## 给不同域名的服务器部署

每套部署使用独立的数据目录、站点域名和授权记录。网页、OAuth 和 MCP 由同一站点提供。不要让多个互不信任的站点共用同一授权库。服务器无需持有 OpenAI 凭据。

| Web 进程配置 | 使用方式 |
| --- | --- |
| 双击本机程序，未指定环境变量，监听回环地址 | 自动启用本机 HTTP 插件，可在该站点复制绑定信息 |
| `QUANTXZEMO_MCP_ORIGIN=local` | 手动启动 `web --no-open` 时也启用。只能监听固定的回环 IP 和端口，并要求对端来自本机 |
| `QUANTXZEMO_MCP_ORIGIN=https://quant.example.com` | 通过已配置 TLS 的独立站点提供插件，外部地址为 `https://quant.example.com/mcp` |
| `QUANTXZEMO_MCP_ORIGIN=off`、空值或非桌面启动时未指定 | 不挂载 HTTP 插件和 OAuth 端点 |

### 本机手动启动

在解压目录运行。若已经有程序占用端口，请沿用正在运行的实例。不要为同一数据目录重复启动执行端。

```powershell
$env:QUANTXZEMO_MCP_ORIGIN = 'local'
.\QuantXZeMo.exe web --no-open --listen 127.0.0.1:8787
```

### 团队站点

填入浏览器实际访问的 HTTPS 地址，只含协议、规范域名和必要的非默认端口。不要填 `/mcp`、路径前缀、账号、参数或片段。每个部署使用一个独立的域名或子域名。以下命令适用于已经配置域名与 TLS 反向代理的服务器，按实际部署方式任选一种。

```sh
export QUANTXZEMO_MCP_ORIGIN=https://quant.example.com
export QUANTXZEMO_SECURE_COOKIE=1
./quantxzemo web --no-open --listen 127.0.0.1:8787
```

使用独立的 systemd 角色时，只需在网页服务的 `[Service]` 中加入对应的 `Environment=` 变量。保留该服务原有数据目录和 `--no-worker --no-runner` 参数。Windows 服务器可用 PowerShell 的 `$env:` 设置同样的两个变量。部署和备份前先阅读[启动、部署和恢复](operations.md)。

Docker 用户在 **Linux 发布包解压目录** 的 `.env` 中设置以下变量。容器监听内部网络，不能使用 `local` 模式。

```dotenv
QUANTXZEMO_MCP_ORIGIN=https://quant.example.com
QUANTXZEMO_SECURE_COOKIE=1
```

```sh
docker compose config --quiet
docker compose up -d --build web worker runner
```

### HTTPS 反向代理

以下内容放在已有证书、固定 `server_name` 和拒绝未知主机配置的 Nginx HTTPS 站点内。保留客户端实际访问的 Host 和端口。代理应透传 Authorization、Origin、协议头和响应头，不重写路径，不缓存 OAuth 和 MCP 请求。禁用查询串、请求体、Cookie 及授权头日志。建议为注册和登录配置访问频率限制。[Nginx 反向代理配置](https://nginx.org/en/docs/http/ngx_http_proxy_module.html)

```nginx
# 团队可在完成账号预置后启用这一行，阻止外部自行注册
# location = /api/auth/register { return 403; }

location / {
    proxy_pass http://127.0.0.1:8787;
    proxy_set_header Host $http_host;
    proxy_http_version 1.1;
    proxy_buffering off;
    proxy_read_timeout 180s;
    access_log off;
}
```

仅允许反向代理访问上游端口。不要把 `local` 模式的服务发布在公网。若站点有额外的统一登录网关，必须确保 MCP 客户端能直接读取发现文档和 OAuth 协议响应。不要把这些请求改写成 HTML 登录页。

### 上线自查

```sh
site=https://quant.example.com
curl -fsS "$site/health"
curl -fsS "$site/.well-known/oauth-protected-resource/mcp"
curl -fsS "$site/.well-known/oauth-authorization-server"
curl -i "$site/mcp"
```

- 发现文档中的 `resource` 应是当前站点的 `/mcp`。`issuer` 为该站点的 HTTPS 根地址。`quantxzemo_binding_endpoint` 应为本站的 `/oauth/bind`。未携带凭据请求 `/mcp` 应返回 **401** 和 `WWW-Authenticate`，这是正常的身份认证提示。
- 客户端须支持 Streamable HTTP、OAuth 动态客户端注册、授权码和 PKCE S256。仅接受受支持的 ChatGPT 回调和桌面回环回调。授权码只可兑换一次，2 分钟内有效。
- **404 或未开启**。检查 Web 进程的环境变量和版本，确认 `/.well-known/`、`/oauth/`、`/api/` 与 `/mcp` 都交给同一实例。仅设置宿主机环境变量而不重建容器不会更新现有容器。
- **403 或授权站点不匹配**。核对浏览器域名、协议、端口、反向代理 Host 与配置是否一致。本机 `127.0.0.1` 和 `localhost` 请勿混用。
- **重新授权**。先到网页撤销原连接，再在客户端重新登录。切换域名时在旧站点撤销旧连接，在新站点使用新地址重新绑定。不要传送授权码、回调网址、令牌或用户目录。
