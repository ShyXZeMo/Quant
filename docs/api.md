# 工作台接口

静态工作台和 `GET /health` 公开。以下路径以 `/api` 开头。注册与登录成功后，服务端通过 HttpOnly Cookie `qx_session` 维持 12 小时的登录状态。其他受保护请求使用同一 Cookie。所有写请求须带 `X-QuantXZeMo: 1`，浏览器还需同源。已登录请求可带 `X-Quant-Workspace` 检测其他标签页是否切换工作区。工作区由服务端会话确定。

请求和响应主要为 JSON。账号相关请求体上限 4 KiB，其他接口上限 16 MiB，资产文档上限 512 KiB，策略任务的 data.open_interest 通过独立校验后可额外使用 8 MiB。

| 方法及相对路径 | 内容 |
|---|---|
| GET /auth/options | 当前浏览器能否在注册时关联本机旧工作区 |
| POST /auth/register、/auth/login | 传 username、password，成功后返回账号信息并设置会话。仅桌面升级注册可选 import_local=true |
| GET /me | 当前账号、个人及当前工作区、所有者、editor 或 viewer 权限 |
| POST /auth/logout | 注销当前会话 |
| POST /auth/password | 传 current 和 next，成功后全部会话失效 |
| GET、POST /auth/spaces | 列出可进入的工作区，或传 workspace 切换 |
| GET、POST、DELETE /auth/shares | 列出本人的只读访问者，或传 username 添加和撤销 |
| GET /templates | 四个可直接运行的合成样例任务 |
| POST /validate | 编译原生策略，返回节点数量、预热及额外周期 |
| POST /check-job | 编译并校验任务及归档。查询参数 normalize=true 时校验策略、任务结构和样本来源，填齐可选字段，不读取主行情归档 |
| POST /import | 解析允许的策略格式和转换说明 |
| POST /preview | 传 indicators、bars、interval_secs，返回逐点指标值，最多 2,000 根 |
| GET /assets | 当前工作区草稿和最新发布版本 |
| GET /assets/{kind}/{id}/versions | 最近 500 个版本 |
| GET、PUT /assets/{kind}/{id} | 查询或保存。可选 draft=true 指定草稿，读取可指定 revision |
| DELETE /assets/{kind}/{id}?draft=true&revision=N | 只删除匹配版本的草稿 |
| GET /market | 分开列出 shared 和 private 归档 |
| POST /market | 传 instrument、interval_secs 和 bars，写私有归档 |
| GET /market/{id}?limit=500&before=T | 截止 T 之前的行情，升序返回，最多 2,000 根 |
| GET /events?from=T1&to=T2 | 按首次可见时间取闭区间内的公共事件，最多 10,000 条 |
| POST /jobs | 传 job、可选 source_revision 和 resume_from。接收后返回 202 及 id |
| POST /scans | 传 job、grid，全部校验后入队并返回 batch 和 ids |
| GET /jobs?before=ID | 每次最多 100 条任务。省略 before 从最新开始，用上一页最后一条 ID 向前翻页 |
| GET、DELETE /jobs/{id} | 查询任务或取消排队中、运行中的任务 |
| GET /jobs/{id}/files/{file} | 下载输入或指定报告文件 |
| GET /jobs/{id}/basis | 提取当前工作区已完成回测的累计平仓统计及匹配条件摘要 |
| GET /execution | 当前工作区模拟账本视图 |
| POST /execution | 传 job_id，校验已完成报告后按原快照模拟回放，同一任务复用同一账本 |

`kind` 支持 strategy、indicators 和 model。PUT 传入 `{"base":0,"name":"示例","content":{}}` 这样的结构，将 content 换为完整策略、指标数组或模型对象。新建时 base=0，更新时使用上次返回的 revision。草稿和发布版本各有独立修订号，冲突返回 409。发布版本只追加。只读授权可编译、导入预览、查看和下载，不能保存、删除或提交任务。

策略的 content 可为纯策略或完整任务。网页发布时使用完整任务。任务提交若指定 source_revision，纯策略版本须匹配所有策略参数，完整任务版本还须匹配合约、成本和输入数据。改过的配置可以不带 source_revision 直接提交为独立运行快照。工作区私有归档在发布、提交和完整备份时均会核验。v2 精简备份恢复后，缺少原归档的报告会在 `GET /api/desk/job?id=…` 返回 `result.archive_omitted=true`。客户端可显示原报告和完整成交，不能用其他行情代替原始回放。

v3 升级备份恢复后，已完成记录的列表和详情会返回 `summary_only=true`。详情中的 `result` 包含期初、期末权益、净盈亏、收益率、胜率、平仓次数、最大回撤和费用等汇总。查询明细前先检查标记。MCP 的 `backtest_results` 和 `backtest_detail` 的 `summary` 区段也提供此标记。

拥有写权限的用户可向 `POST /api/desk/job/rerun` 提交 `{"id":"原任务编号"}`，支持当前工作区未隐藏的完整报告和已完成汇总。服务用保存的请求重跑原策略、期间和资金设置，保留原报告。接口不会启动自动跟踪或交易。相同请求如果正在排队或计算，返回已有任务。原行情不可用、接口配置已变或缺少私有归档时需要按提示处理。

## 软件更新

登录后 `GET /api/software` 读取程序、页面和缓存的发行版本。`POST /api/software` 传 `{"action":"check"}` 查询签名清单，传 `{"action":"install","version":"x.y.z"}` 安装已经检查过的版本。便携版安装限本机首个所有者。托管网站安装限已启用管理器的站点管理员在自己的工作区操作。服务端固定下载来源，拒绝任意 URL、无效签名和降级。

站点开启[升级备份下载](updates.md#下载升级备份)且当前管理员拥有权限时，`backup_download` 表示可下载，`backup_transfer` 表示支持核验后移除服务器副本。接口沿用同源请求、会话和个人工作区校验，须带 `X-QuantXZeMo: 1`。不通过工作区 MCP 导出全站数据。

- `GET /api/software/backups` 返回有效升级备份，每项有 `id`、`target`、`created`、是否下载精简包的 `compact`、服务器快照原始字节数 `stored_bytes`、下载内容未压缩的 `bytes` 及按数据类别计字节的 `groups`。以上大小均不含外层备份清单，不能作为 ZIP 长度核验依据。
- `POST /api/software/backups/{id}` 在服务端校验后流式返回 ZIP，不改变备份。
- `POST /api/software/backups/{id}/confirm` 仅在本机文件保存完成并独立回读后调用。传入 ZIP 的 `bytes` 和小写十六进制的 `sha256`。服务端重新验证原目录和清单，核对压缩文件的长度与摘要，匹配后只移除这份升级备份，成功返回 204。遇到冲突时刷新列表再核对，不能用原始数据大小代替 ZIP 大小。

## 交易工作台

本节的相对路径使用 `/api/desk` 前缀，沿用上文的登录和工作区。行情请求头 `X-Quant-Tape` 取 `public`（默认）、`sample` 或本工作区可访问的归档标识。平台名为 `gate`、`bitget`、`okx`、`binance`。时间戳是 UTC 秒。浏览器把回测日期控件的北京时间转换为 UTC 日期、分钟或秒字符串再提交。

| 方法与路径 | 约定 |
|---|---|
| GET /profiles | 当前可编辑配置、指标、分组和 revision，equivalent_profiles 将等价 ID 映射到列表代表。显式指定 revision 时返回该版原始快照 |
| GET /profiles/templates | 可复用的内置策略模板，不写入当前工作区 |
| POST /profiles/compile | 传入 source 源码和可选 parameters 对象。按当前因子库返回 profile、inputs 和 inspection，只编译，不保存 |
| POST /profiles/source | 传入可编辑策略对象或工作台导出文件，校验后返回 source。生成规则见 [QXS 1](qxs.md) |
| POST /indicator-series | 传入 indicator_library、interval、bars，可选 offset。每根为 [开盘秒,开,高,低,收,量]。可附 open_interest 快照。依赖 OI 且未提供快照时，根据公开行情的 symbol、exchange 取数。prime 可补充预热，data_sources 可独立选择信号价格、成交量和持仓量 |
| POST /profiles/normalize | 传入单条策略对象，转换并验证旧评分配置，返回可编辑策略。不保存、不启动 |
| POST /profiles/save | revision、profile，可传 create_only。/profiles/a3/save 为相同入口 |
| POST /profiles/activate、/profiles/delete | revision、id。/profiles/a3/delete 为删除别名 |
| GET /profiles/versions | 最近 100 个整库版本及内置版本 0 |
| GET /profiles/versions?strategy_id=A3-1 | 在当前工作区的最近 100 个整库记录中，合并同一策略连续相同的快照，另列内置版本。返回 `revision`、`name` 和保存时间 `created`。`boundary=true` 表示窗口最早的快照，其原始保存时间可能更早。按 `GET /profiles?revision=N` 读取相应快照 |
| POST /profiles/restore | revision、target，将原版本内容存成新版本 |
| POST /indicators/save | revision、indicator_catalog、factor_groups，可带 renames 映射 |
| GET /symbols、/overview | 合约列表、当前工作区总览 |
| GET /terminal/candles、/terminal/overview | symbol、exchange、interval，按 before、after 等请求图表窗口 |
| GET /terminal/live | symbol、exchange、interval，返回同源认证的 SSE 盘中行情。仅 public 与 sample 可用，归档不订阅 |
| GET /terminal/prices | 传入 `exchange` 获取对应平台的 USDT 永续价格快照。合约目录与快照使用同一公开行情源。交易前另行读取交易精度和限制 |
| GET /terminal/prints | 传入报告的 `exchange`、`symbol` 和成交时刻 `ts`（秒）。仅公开源查同平台市场成交。每行含毫秒、价格、有符号数量（正买负卖）和成交编号字符串。`unit` 标明单位，`aggregated` 区分聚合成交。前后各 `radius` 秒，至多各 120 秒。密集时缩短窗口，`complete` 仅针对实际返回的窗口。不会用于撮合、对账或填补策略输入。为 Gate 的早期逐笔数据设置 `Accept: application/x-ndjson, application/json`。常规请求返回 JSON。需要访问官方月档时，流中先发送 `pending: true` 的下载或校验进度，最后一行返回 `archived: true` 的结果。中断后可重新发起相同请求 |
| POST /terminal/signals、/terminal/preview | 传 profile、symbol、exchange 等参数，计算图表信号或仓位预览，不向账户写入成交 |
| GET /events、POST /events/refresh | 读取事件与资讯、刷新公开资讯 |
| POST /event-study | 使用历史事件因子做分时间段研究 |
| POST /range | 按策略、合约、平台和采样解析全部可用历史。与 /backtest 共用策略参数，返回 UTC 起止边界，不生成回测 |
| POST /backtest | 传已保存的 strategy_id 和 revision，或一份 profile 草稿，另传 symbol、start、end、exchange、sample_seconds、research_settings。新回测缺省 research_settings.initial_usdt 时按 10 USDT 计算，不修改策略或既有任务。all_history 为 true 时由服务端计算开始时刻，lookup_only 只查报告，prefer_existing 优先复用 |
| POST /follow | 传 /backtest 的策略和区间参数，显式启动后台自动回测。仅支持 public 和 sample，不能传 lookup_only=true。返回任务状态，id 为首轮报告编号 |
| GET /follows | 列出当前工作区持续更新和暂停的任务，列表字段 follows。只读，不会创建任务 |
| GET /follow?id=ID | 返回 follow。首轮完成后另含动态结果 job，job.follow_id 等于 ID，job.id 固定这次读取的收盘时刻，供依据分页查询 |
| POST /follow/control | 传 id 和 action。pause 暂停续算，resume 沿用原进度，首轮失败或取消后重试会返回新的 id。save 返回固定回测报告 id |
| GET /jobs?offset=0 | 每页 8 条，返回 `research_jobs` 和 `has_more`。全历史筛选先于分页。支持 `q` 空格分词、`status`（active、queued、running、done、failed、cancelled）、`strategy_id` 和完整快照指纹 `version` |
| GET /job/versions?id=ID | 从该报告解析策略 ID，返回本工作区这个策略所有可见、已完成回测的版本、时间区间及任务编号。以 `strategy_fingerprint` 分组。它是冻结策略 JSON 的 SHA-256，`revision` 是当时的整库版本，独立草稿可能为空 |
| POST /job/restore-profile | 传 `id` 和当前整库 `revision`。只恢复报告中同 ID 的策略，原版本和其他策略保留。无变化时返回 `unchanged=true`，整库版本冲突返回 409。需要写权限 |
| GET /job/status?id=ID、/job?id=ID | 分别返回轻量进度和完整报告，工作台的完成状态为 done。`public_history` 表示回测使用公开行情，适用于普通报告和使用公开行情的因子报告。工作区快照与公开回测可以有相同的 `source`，查看逐笔时应依据此标志和当前行情选择。result.replacements 列明跨平台补行情的交易所、交易对、UTC 秒区间、采样与根数。`spot: true` 表示现货，缺省为永续。10 秒永续补齐的 `aggregation` 为 `trades` 时使用逐笔原始时间并核对分钟线，为 `active_seconds` 时使用已确认的连续秒线并跳过无成交秒定价。旧版补齐和常规同周期行情省略该字段。直接任务的 /job 返回策略快照，状态为 direct |
| GET /job/timeline?id=ID&stream=S&after=N | 读取当前回测已提交的 K 线和模拟成交增量。S 来自 `market.preview.replay.id`，N 首次为 0 |
| GET /job/evidence?id=ID&before=N | 从信号序号 N 往前读取至多 100 条，下一次用返回的 before，0 表示已到起点 |
| GET /job/signals?id=ID&start=T1&end=T2 | 从报告提取已记录的图表标记。按收盘秒 T1 < ts ≤ T2 查询，单次不超过 31 天及 50,000 个候选，包含方向、判断、价格和委托标记 |
| POST /jobs/cancel、/jobs/delete | 传 `id`。删除也可传 `ids` 列表，一次最多 100 个不同编号。仅隐藏已结束记录，保留账本。仍在排队、运行、自动跟踪或被未释放交易任务使用的报告不能移除。任一失败时整批撤销 |
| GET /runner/history?strategy_id=ID | 列出工作区中该策略各版本的历史任务。加 `task_id` 查具体流水，继续加 `before` 取更早流水。支持直接运行与从回测启动的账本。移除任务卡片或隐藏回测不销毁原始交易账本。此接口只读 |
| GET /accounts | 当前工作区的账户和 runner_online。owner_confirmation 表示当前所有者可核对实盘任务，不代表已授权。live_enabled 是旧部署标记，不作为启动依据。密钥和凭据引用不返回 |
| POST /accounts/save | label、exchange、environment。编辑须带 id、revision。外部凭据只接受对应环境的 credentials 对象，包含 key、secret 和平台要求的 passphrase |
| POST /accounts/remove、/accounts/verify | id、revision。核验会调用外部账户接口 |
| POST /runner/preview | 传 strategy_id、revision、symbol、sample_seconds、source（public 或 sample），可传 signal_source 和 runtime，读取已保存策略的参数，不读取私有账户。精细分仓使用 `source=public` 和策略绑定的合约。可运行时结果含 `realtime=true`，服务器绑定信号版本，客户端无法指定历史信号序列 |
| GET /runner/limits | 按 `exchange` 和 `symbol` 查询主网公开的合约杠杆范围。返回 `exchange`、`symbol` 和 `limits`（整数 `min`、`max`）。`limits=null` 表示没有统一公开范围，须按账户档位核验。该接口不读取私有账户 |
| POST /runner/prepare | 从报告启动传 job_id，直接运行传 direct 对象（字段同 preview），另传 targets。每户传 account_id、revision，可加 initial_usdt、leverage、max_notional_usdt、fixed_notional_usdt。返回每户的 job_id。直接启动的编号以 direct- 开头，绑定账户版本，使用该编号启动时必须传对应账户和 follow=true。按报告准备交易所账户时，缺省预算采用 result.strategy_capital 所指的原策略资金。本地固定回放沿用报告的 result.capital。交易所账户逐户检查可用余额，主网还检查最终杠杆，有一户超限时整批不创建。本步不启动交易 |
| POST /runner/review | 所有者核对交易所任务时提交 inspect_settings=true 和 targets，每项为 account_id、revision、job_id、follow。返回 180 秒内一次有效的 review_id，绑定当前登录会话和完整目标列表，此时没有交易任务 |
| POST /runner/start、/runner/batch | 单户传 job_id、account_id、revision、follow，批量时包在 targets 数组。未指定账户的单户请求使用本地模拟。外部账户要求核验与确认。主网实盘必须走 batch，携带 review_id，无需输入逐户确认文字，任一项不匹配则整批不启动 |
| GET /runners | 以 task_id 选中运行任务，也可按 job_id 定位。direct_runs 提供直接任务的策略和账户摘要。reports 中的 matches_current 表示报告策略快照与当前库中的同编号策略是否相同。before 查看更早流水。同一报告可以对应多个任务，推荐使用 task_id。同账户、策略、合约隐藏被后续任务替代的异常记录，运行和待对账仍可见。盘中任务的 feed_state 可为 connecting、aligning、idle、streaming。其他任务可为空。任务异常单独读取 error |
| POST /runner/stop | 传 task_id、generation，避免过时页面停止重启后的任务。外部账户进入待对账 |
| POST /runner/remove | 传 task_id、generation。只允许所有者移除当前代次的 stopped 或无委托记录的 failed 任务。历史执行流水不变 |
| POST /runner/reconcile | 传 task_id、generation 和人工核对确认。服务端重新核对账户身份、空仓和挂单 |

**启动时核对交易所设置** 适用于交易所模拟盘和实盘。变更需当前工作区所有者在网页弹窗确认。[操作步骤与范围](workbench.md#启动时核对交易所设置)

1. `/runner/prepare` 可传 `"review_position_changes":true` 允许准备一个需要切换持仓模式的批次。若省略，已知持仓模式须匹配。此时没有调整授权。
2. 向 `/runner/review` 传 `"inspect_settings":true` 和完整 `targets`。服务端按最新的签名查询结果计算差异，返回 `review_id`、按账户 ID 索引的 `checked_modes` 和 `settings_changes`。每项调整包含 `account_id`、`symbol`、`from`、`to`、`margin`、`leverage` 和当前各档 `current`。持仓模式为 `single` 或 `dual`。此请求不修改交易所。
3. 以 `checked_modes` 为准，仅对持仓模式需要改变的目标附加 `position_change`（含 `from`、`to`）。向所有者展示所有差异和整批账户数。确认后向 `/runner/batch` 传原 `review_id`、完整 `targets`，有差异时把 `settings_changes` 完整原样传作 `confirm_settings`，需要切换单双向时加 `"confirm_position_changes":true`。模拟盘保留逐户确认字段。不得复用过期、其他会话、缺项、改序或参数不同的确认。
4. 启动成功仅表示任务已登记。执行器在启动阶段对每个受影响的任务凭一次性授权复核并调整。授权绑定任务代次、账户版本、策略快照、合约和具体变更，自任务创建起有效 180 秒。读取 `/runners` 确认实际结果。单户 `/runner/start`、插件启停及仅核对持仓模式的旧请求均不能授权合约保证金和杠杆写入。

策略顶层 `margin_mode` 支持 `isolated` 或 `crossed`，与旧字段 `bitget_margin_mode` 互斥。旧配置未指定统一模式时保留原行为。杠杆取最终账户参数。停止和失败不回滚已生效的更改。

**回测任务** 接受 UTC 日期、分钟或秒，需与所选采样周期对齐。成功后先返回任务编号，轮询 `GET /api/desk/job/status?id=...` 即可，不必保持提交连接。工作区中未完成的同一请求会返回同一编号。`market.phase` 在准备期间为 `waiting`、`checking`、`loading` 或 `writing`，提交完整输入快照后为空。`market.reused` 与 `market.fetched` 分别为复用和新增的主行情根数。计算阶段用 `completed_bars`、`total_bars` 读取进度。旧记录可能没有 `market`。

任务运行时，`market.preview` 提供只读进度。所有时间都是 UTC 秒。

- `transfer` 包含合约 `symbol`、UTC 月份 `month`、已接收字节数 `received` 和总字节数 `total`。`activity` 提供当前阶段的 `label`、`done` 和 `total`。总量为零时仅展示阶段。
- `replay` 由当次计算生成。`id` 标识本次尝试，`start` 是回测起点，`end` 是当前已模拟的右边界，`step` 是显示周期。`bars` 和 `fills` 分别为已封闭图表 K 线和已公布成交的累计数量。`partial` 是正在形成的显示 K 线，下一次更新直接替换。`truncated` 表示达到 50,000 笔成交的显示上限。
- `GET /api/desk/job/timeline` 返回 `{head,after,events}`，K 线为 `[开盘秒,开,高,低,收,量]`，成交对象使用 `order_fills` 的字段。按顺序追加事件，使用本次响应中的 `head.bytes` 作为下次 `after`。即使字节数不变，末根 K 线也可能更新。只用 `head.end` 之前且已可见的成交。
- 接口校验工作区、任务和租约。新尝试应清空旧游标。任务取消、租约失效或计算完成后返回 `null`，完成结果从 `/job` 读取。临时图表不进入备份或报告。

**后台自动回测** 首次按请求区间生成或匹配一份普通回测。后续固定 `start`，只追加从 `cursor` 到下一个可用收盘的行情。`initial_end` 为初次请求的终点，`cursor` 和 `next_at` 为 UTC 秒，`cursor` 在首轮完成前为空。`last_count` 是最近一次续算根数，`added` 是首轮之后累计新增根数，不包含预热。`enabled` 表示允许续算，`ready` 表示首份报告可用。`phase` 可为首轮任务阶段、`following`、`updating`、`retry`、`paused`、`failed` 或 `cancelled`。重试期间可读取 `error` 和 `failures`。

普通 `/backtest` 和旧的 `rolling_snapshot` 请求都不会开启持续更新。自动任务使用提交时的策略和参数快照。每个工作区最多开启 32 个。动态报告不提供可交易的归档编号。需要导出或引用固定报告时，传 `{"id":"首轮编号","action":"save"}`，再用返回值查询 `/job/status`。尚无新增行情时返回首轮编号。移除首轮记录之前要暂停续算。

**图表订阅** 通过带 `X-Quant-Workspace`、`X-Quant-Tape` 的 GET 获取 `text/event-stream`。事件字段为 `symbol`、`exchange`、`source`、`interval`、`step`、`as_of`、`forming`、`mode` 和 `bar`。时间为 UTC 秒，`bar.ts` 是图表开盘时间。`mode` 取 `ws`、`rest` 或 `sample`。收到同一开盘时间的更新应覆盖末根。事件流不保证逐笔送达，重连或换周期时从 `/terminal/candles` 补读已收盘部分，不能用最后一次推送代替确认值。连接定期断开以重新检查会话。

### 校准策略的历史多空

调用 `POST /api/desk/terminal/signals` 时传入包含 `projection` 的策略快照、`exchange`、`symbol`、`start`、`end`，请求头使用 `X-Quant-Tape: public`。每次查询最多 31 天，范围含起点、不含终点。按本次选择的成交市场、价量及持仓量来源重新计算。达到并发上限时返回 `status=busy`，稍后重试。

- 查询统一走图表计算队列。`visible=[from,until]` 限定当前可见范围，省略时采用完整请求区间。只有有写权限且请求与已保存版本一致时可以请求新的计算。图表不触发交易或账户回测。
- `status=ready`、`projection=true`、`chart_version=2` 时，`rows` 给出从合约与来源匹配的原始行情重新计算的结果。图表只接受同交易所的当前版本响应，旧响应不展示。`ts` 为确认时间，`pulse` 为原始信号时间，`side` 为方向（1 多、-1 空），`price` 为确认价。只可按 `ts` 显示。`coverage` 是已完成范围，`latest_ts` 用于最近信号导航。图表不再读取旧指令、旧信号或自动校准任务的进度。
- `chart.rows`、`chart.coverage` 和 `chart.estimated` 表示按交易所公开历史行情进行的估算。`chart.pending` 表示后台正在计算。来源顺序或历史补齐设置改变后缓存分开。切换工作区、交易所、合约、策略版本或 `signal_version` 时丢弃旧页。成交和任务回测依据仍通过相应账本和 `/job/signals` 读取。

### 行情与执行设置

若采集时公开接口仍缺少最后一根已收盘的持仓量，`open_interest_coverage.pending_at` 给出该时刻的 UTC 秒。它不计入内部缺口，完成补采后新增的观测不会追改旧信号。

公开回测的成交市场由 `exchange` 指定。直接运行默认 `signal_source="account"`，按执行账户解析。普通策略和精细分仓策略可在顶层保存 `data_sources`，研究、区间查询、直接运行、信号图和指标预览也接受相同的对象。省略该对象继承策略配置，传入 `{}` 对本次请求恢复默认规则。

```json
{
  "exchange": "gate",
  "data_sources": {
    "price": {"mode": "custom", "exchanges": ["okx", "bitget"]},
    "volume": {"mode": "account"},
    "open_interest": {"mode": "custom", "exchanges": ["binance"]}
  }
}
```

例中按 OKX 与 Bitget 的均价判断信号，成交量来自 Gate，持仓量仅取币安，成交与风控使用 Gate。`custom.exchanges` 必须是非空的完整集合，支持 `gate`、`binance`、`okx`、`bitget`。各行自动去重。`account` 跟随成交市场，`volume` 和 `open_interest` 还可用 `follow_price` 或省略以跟随信号价格。仅在编译后的指标依赖持仓量时取数。

每个频道都可独立使用 `{"mode":"priority","exchanges":["okx","gate"]}`。数组按选择顺序读取，必须非空且不可重复。价格或成交量每个请求区间选首个有效来源，持仓量逐个 5 分钟时点优先取值。没有可用来源时不将缺失值记为零。解析结果中的 `priority` 保留各行的原始顺序。聚合模式只接受完整组合。

精细分仓策略可在实时运行中选用 10 秒采样和逐笔评估。历史公开行情的实际采样和覆盖以报告的 `playback` 为准。独立信号序列写入本次派生行情并校验摘要，原有训练快照与冻结指令不变。普通策略自定义 K 线输入要求 60 或 300 秒完整收盘、K 线撮合，运行时 `signal_source` 设为 `account`。持仓量单独选源时也可使用其他原有时钟。`resolved_sources` 返回解析后的选择集合，预览尚未绑定账户时可为空。精简备份排除独立行情归档。离线任务可在 `data.signal_bars` 传入与成交行情完全同步的收盘数组，或传 `{"archive":"内容摘要"}` 引用同一私有行情目录中的归档。

策略顶层的 `backfill_exchanges` 与 `data_sources` 相互独立。省略时自动补齐，`[]` 关闭，`["okx","binance"]` 表示按优先级依次补齐未覆盖的历史 K 线。元素必须是唯一的交易所代码。该顺序参与任务标识和缓存隔离。补齐不改变合约、实时执行、持仓量、标记价、资金费或逐笔成交。`result.replacements[].target` 是原市场，`exchange` 是补齐来源。旧记录可以没有 `target`。

旧字段 `aggregate_exchanges` 只用于兼容既有附加列表，禁止与 `data_sources` 同传。配置参与任务复用和快照校验。显式 `open_interest` 快照、示例行情、本地快照、绑定模型与强制日档不能叠加在线选源。历史 K 线需要同所合约数据时，缓存中的跨所补价会触发同所重取。指标响应与回测详情的 `result` 中，`open_interest_coverage` 记录有效点数 `points`、内部缺口数 `missing`、首个缺口的 UTC 秒 `first_gap` 和最后一个观测 `last`。

币安 BTC、ETH 的单次历史回测在符合[币安日档条件](workbench.md#币安历史日档)时返回 `source: "binance-daily"`。使用 `X-Quant-Tape: public`，向 `POST /api/desk/backtest` 提交 `require_daily: true` 可限定只用日档。这时必须提供已保存的 `strategy_id`、当前 `revision`、固定 UTC 时间 `start` 和 `end`，选择 `exchange: "binance"`，采样为 60 或 300 秒。不支持动态区间、自动回测或从日档报告启动账户。条件不符时直接拒绝，不切换行情源。

直接运行和历史研究都接收 `sample_seconds`（1、5、10、30、60、300）及 `runtime`。以下字段可放在回测或直接运行请求内。

```json
{
  "signal_source": "gate",
  "sample_seconds": 10,
  "runtime": { "evaluation": "200ms", "matching": "trades" }
}
```

- `signal_source` 可取 `gate`、`bitget`、`okx`、`binance`。实时缺省为 `account`，按执行账户取信号。使用模型原始市场时可传 `strategy`。回测指定交易所时，若有 `exchange` 必须一致。省略时沿用所选历史源。自动训练的精细分仓模型默认使用所属交易所的公开行情，可在网页回测请求中单独传 `workspace_snapshot: true` 复查初始快照，此时不可同时指定 `signal_source` 或 `trade_archive`。私有固定模型继续使用工作区归档。普通策略可传工作区的 `trade_archive` 标识，不能同时指定 `signal_source`。
- `runtime.evaluation` 可取 `trade`、`20ms`、`200ms`、`close`、`auto`。旧启动请求的 `evaluation_ms` 仍可用，不能和显式频率并用。原本只按主周期收盘入场的策略仍遵守原确认条件。
- `runtime.matching` 可取 `trades`、`bars`、`auto`。只影响历史和本地模拟。交易所账户使用实际回执。示例模拟只支持收盘和 K 线。
- 新报告的 `playback` 包含 `requested_seconds`、`effective_seconds`、`coverage_seconds`、`covered_windows`、`total_windows`、`runtime` 和 `estimated`。如有 `marks`，其 `five_until` 和 `minute_until` 分别表示使用 5 分钟和 1 分钟收盘标记价的区段结束时间（UTC 秒）。缺少逐笔时仅按实际可用收盘评估。旧版固定指令快照按原始参数读取。

**本地模拟示例**。先读取策略库的当前 revision。以下示例假设内置策略库尚未修改，所有行情请求都带 `X-Quant-Tape: sample`。向 `POST /api/desk/backtest` 提交

```json
{
  "strategy_id": "A3-1", "revision": 0, "exchange": "gate",
  "symbol": "ETH_USDT", "sample_seconds": 60,
  "start": "2026-10-01T00:00", "end": "2026-10-02T00:00",
  "research_settings": { "initial_usdt": 500 }
}
```

取返回的 id，等待状态 done。向 `POST /api/desk/accounts/save` 传 `{"exchange":"gate","environment":"paper","label":"本地验证"}`。用返回的账户 id、revision 和报告编号准备本地回放，按下面的结构替换值。

```json
{
  "job_id": "原回测编号",
  "targets": [
    { "account_id": "本地模拟账户编号", "revision": 1, "initial_usdt": 500 }
  ]
}
```

等 `/runner/prepare` 返回的每个 job_id 对应的回测完成，核对逐户参数。调用 `/runner/batch` 时，targets 每项只保留 account_id、revision、该户的 job_id 和 `"follow":false`。返回的 id 是任务编号，generation 是当前启动代次。用这两项定位和停止任务。可直接在[运行页](workbench.md)完成同一流程。

### 单次入场的独立复核

对当前工作区已完成的币安 1 分钟日档报告调用 `GET /api/desk/job/entry-review`，传入 `id`、已保存的轨道因子 `factor`、每次名义额 `notional`、入场与止损的整数滑点跳数 `slip_ticks` 和止盈费率（基点）`target_fee_bps`。响应包含归档标识、费用、价格步长和每次实际入场的模拟结果。最多 4,096 次入场。核算不改变原有报告或配置。详见[逐笔复核](workbench.md#逐笔复核)。

## 原生任务请求示例

先在网页注册。下例在发布目录运行，交互输入用户名和密码，用临时 Cookie 容器登录，向本机提交样例并退出会话。也可直接在网页操作。

```python
import getpass, http.cookiejar, json, pathlib, urllib.request

opener = urllib.request.build_opener(
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
)

def post(path, payload):
    req = urllib.request.Request(
        'http://127.0.0.1:8787/api/' + path,
        headers={'X-QuantXZeMo': '1', 'Content-Type': 'application/json'},
        data=json.dumps(payload).encode()
    )
    with opener.open(req, timeout=30) as response:
        return json.loads(response.read() or b'null')

post('auth/login', {'username': input('用户名 '), 'password': getpass.getpass('密码 ')})
try:
    job = json.loads(pathlib.Path('examples/rising.json').read_bytes())
    print(post('jobs', {'job': job}))
finally:
    post('auth/logout', {})
```

历史样本凯利和结算凯利任务须带 `basis`，使用样本回测的 `GET /jobs/{id}/basis` 原始结果。服务端验证来源和内容。新报告的 `summary.json` 通过 `basis_source` 标明来源，`preview.json` 在信号中给出 `estimate.closed` 及 `estimate.share`。后者为 0–1 的比例，样本不满足条件时为 null。

任务状态为 queued、running、completed、failed 或 cancelled。单独的 `job.json` 从任务接收后即可下载。报告正式发布后还可下载 `manifest.json`、`summary.json`、`preview.json`、`checkpoint.json` 和 `trades.parquet`、`equity.parquet`、`orders.parquet`、`signals.parquet`、`cancelled.parquet`。工作台报告还包含 `evidence.parquet`，记录逐条依据。多周期信号的 `evidence.qualification` 保存候选时刻、价格、ATR、`setup` 条件输入与 `confirmation` 确认结果。额外加仓信号不要求回踩，确认结果可为空。普通方向信号无此字段。大文件使用流式下载。校验报告时需保持原始文件名和全部文件。

401 表示缺少或失效的授权，403 表示权限或同源校验失败，404 表示目标不可见，409 表示版本或用户名冲突，429 表示账号请求过于频繁或已有模拟回放在运行。输入错误主要使用 400、413、422，服务端异常使用 500。客户端应同时接受 JSON 的 error 字段和框架返回的纯文本格式错误。
