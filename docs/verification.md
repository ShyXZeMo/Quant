# QuantXZeMo 验收方法

使用独立的临时数据目录。不要使用生产交易所密钥。公开行情受网络和交易所窗口影响，固定输入的回放、账户异常和重启测试均可单独执行。

## 实时回测、采样和账户启动

- `tests/calibrated.rs` 中的连续采样用例覆盖长时间空仓、无成交的区间和之后再次入场。对照采样总数、边界时间、权益和成交，检查缺失行情仍会报错。
- `web/e2e/stream.integration.spec.ts` 在临时工作区使用内置 UT-A1 与离线行情，提交完整回测，等待真实增量，切换周期、选择成交并恢复跟随，最后核对完成报告。`web/e2e/desk.spec.ts` 另行检查取消、重载、定位和移动端操作。
- 构建前端与发布版后可执行 `python tools/research_check.py --binary target/release/quantxzemo --web web/dist --timeline --follow`。Windows 使用带 `.exe` 的程序名。该检查从 2019 年到 2026 年 12 月生成 4,163,040 个分钟样本，逐次核对显示周期和可见时间，并将收到的每笔成交与最终报告比较。更新次数取决于机器性能。完成后再核对日线和后台增量续算。
- 按相反顺序运行相同缺口，核对只共享原生收盘。同一价格或成交量组合的两个市场同时缺失时，不得使用同一补齐市场两次。脚本、编辑器和 MCP 读写均应保留补齐顺序和独立的持仓量来源。
- 使用四家交易所的离线响应验证启动。对齐行情、等待调整和复查时任务保持启动中。复查发现账户、合约、余额、持仓、挂单、保证金或杠杆不匹配时拦截启动。只在核对通过后进入运行状态。测试不向交易所发出真实设置修改或委托。

### 空仓连续性复核

用 `tests/fixtures/calibrated.json` 的 ETH 合约参数启用双向持仓。按原周期生成完整时间轴，已确认的空采样保留上一收盘价、零成交量。分别测试全程空仓，以及开平多仓、长时间空仓、再开平空仓。用同一份归档运行两个版本并执行 `verify`。

| 合成区间 | 周期 | 旧版表现 | v0.5.2 两种情形各自的样本数 |
| --- | --- | --- | ---: |
| 1 天 | 60 秒 | 空采样时间不连续 | 1,440 |
| 1 天 | 10 秒 | 空采样时间不连续 | 8,640 |
| 365 天 | 10 秒 | 空采样时间不连续 | 3,153,600 |

比较基准为 v0.5.1。在新版中，全程空仓时零成交、权益不变。存在两次入场时有四笔成交、两笔完整交易。此项只核对时钟与记账。

## 如何复核

在完整源码目录构建后运行以下检查。端到端测试在单独的回环端口启动工作台，Windows 默认用 Edge。运行环境见 [项目说明](../README.md)。

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cd web
npm ci
npm run format:check
npm run build
npm test
cd ..
```

在源码根目录核对 MCP、工作区和绑定逻辑。Windows 的可执行文件名加 `.exe`。

```sh
python tools/mcp_check.py --binary target/debug/quantxzemo --web web/dist
python tools/binding_check.py --binary target/debug/quantxzemo --web web/dist
```

## 验证行情接口

在临时工作区按[行情接口使用说明](market-sources.md)测试。执行 `cargo test --locked --lib workbench::feeds::` 核对接口顺序、私网和凭证拒绝、并发版本、原生返回 451 时的行为、快照时间边界、收盘确认、持仓量缺项与来源标记。构建服务和前端后，在 web 下运行 `npx playwright test market-sources.spec.ts`，覆盖管理员设置、权限、组合结果显示、桌面与手机布局和精简备份恢复。组合面板的自动化展示测试使用固定响应，真实连通性请在目标站点另行验证。

检查「从服务器测试」和「验证组合」的区别。先单测各接口，再启用相同合约的备用配置，等待至少一个收盘周期并刷新采集记录。联合测试需核对每家交易所的来源、时间、基础币数。任一来源无效时合计应为空。关闭使用范围开关并确认原有交易所任务配置和下单路径未改变。

## 验证免密钥行情

在需要核实网络连通性的机器上，用 Node.js 22 或更高版本运行独立检查。只读取公开数据，不读取工作区或交易账户，不写入策略行情。第一条命令用固定输入测试，第二条等到下一次有至少 30 秒准备时间的 5 分钟收盘，输出一行 JSON。

```sh
node --test tools/binance_public_check.test.mjs
node tools/binance_public_check.mjs
```

加 `--watch` 可以逐个收盘检查，遇到缺失或请求失败会以非零状态退出。运行结果仅能证明当前机器的连通性。

- K 线取币安 USDⓈ-M 官方 WebSocket。核对合约、5 分钟窗口、最终确认和交易所事件时间，等本机时钟越过收盘和事件时间才输出。
- 币安持仓量取 [LiquidVision 的免费实时快照](https://liquidvision.app/api/v1/oi)，按交易所和合约过滤，仅使用单边原币数量 `oi`。Gate 取公开合约的单边 `position_size × quanto_multiplier`。同币种两边都有效时才显示 `sampled_total`。
- 检查用的时间限制为币安快照距收盘最多 120 秒，Gate 响应距收盘最多 25 秒，两个响应都须在收盘前至少 2 秒收到。Gate 这里只记录接收时间。两份快照采样时间可能不同，合计值只用于评估误差。它不会替代按同一时刻合计的 `OI_AT`，也无法补齐采集前或断线时的历史。

## 重点检查

- 用 Gate 作为回测成交市场，信号价格选择 OKX 和 Bitget，成交量只选 Gate，持仓量只选 Binance。核对持仓量没有混入其他交易所。再同时选择 Gate 和 Binance，核对同一时刻的持仓量总和、来源去重、报告重开和缺口提示。两次都保留 Gate 成交。可运行 `cargo test --locked --test interest` 复核固定输入。联网环境可另跑 `cargo test --locked --lib workbench::interest::tests::public_ -- --ignored --test-threads=1` 核对公开数据，无需交易所账户。
- 运行 `cargo test --locked --lib -- independent_clocks_share ordinary_tape_clocks evaluation_never_changes historical_mark_grids missing_tail_estimates`。覆盖四种评估频率、两种模拟撮合、完整与缺失的归档窗口、尾部无交易和部分成交。
- 使用临时工作区选择同一平台的本机逐笔归档和公开 K 线，检查报告分别保留所选来源。切换到仅有分钟线的公开历史时，确认秒级请求显示实际可用周期和估算标记。重新打开报告核对来源与选择项。
- 运行模式切到交易所时检查撮合锁定为交易所回执，不提交订单。用合成行情测试边界标记价、同毫秒不同成交和已结束窗口的迟到消息。

- 盘中行情按新成交触发。分别验证 200 毫秒与 20 毫秒的最短评估间隔、重复成交过滤、断线重连、同秒多个信号、恢复后防重以及收盘指标只推进一次。
- 多周期策略验证参照行情延迟、过期缓存和单分钟缺口。仅在同一交易所、同一合约、连续且已收盘的一分钟数据齐全时聚合五分钟线。真实缺口未恢复时停止推进。
- 验证多账户任务独立、A3-1 与 D2-1 双向持仓、策略切换、账户位置稳定、重试收起旧异常、移除暂停或异常任务后保留流水，以及未决委托阻止更新。用固定响应区分交易所资产、合约和持仓模式问题。
- 用合成账户核对持仓模式切换。实盘及模拟盘各覆盖一方向的混合批次，取消、Esc、预算变更、过期及跨会话提交均不能沿用确认。四家适配器离线检查两个方向的签名请求、回执、独立回读及单次写入，覆盖挂单、其他合约有仓、身份变化、回执丢失和回读不一致。测试不使用交易所密钥或真实资金。
- 使用离线响应测试 Bitget 模式与杠杆。覆盖全仓、逐仓双向、缺失权限、拒绝或延迟回读、同值免写、普通委托和保护单。比较不同保证金设置下的策略编译结果和成本，确保执行设置不会改变回测。
- 运行页检查桌面和窄屏布局、跟随最新、悬停、缩放和后台任务。对比指针事件与整张图表重绘次数，保持悬浮字段和指针所指 K 线一致。
- 只读、研究、共享工作区不允许实盘启停。校验过期、签名不符、参数变动、撤销授权和重放均被拒绝。浏览器回归覆盖登录、跨工作区隔离、一次性绑定与版本设置。
- 自动回测固定初始起点，比较多次追加与一次完整回放。检查退出网页后继续推进、进程重启恢复、输入归档复用和任务取消。

### 策略组合与交易所设置

- 用默认杠杆和两组覆盖值编译 14 个内置可运行模板，比较转换前后的完整计划与模拟成本。对照旧版导出、历史读取、同一 ID 切换执行方式和完全相同配置的合并与拆分。
- 浏览器中将两份同名异公式的指标组合到同一策略。核对依赖引用、条件去重和评分层。添加两档回踩与条件减仓，保存并回测。检查校准组件按需引入、冲突不覆盖和撤销后保留新编辑。
- 在离线适配器中覆盖仅改杠杆、仅改保证金、全仓、单双向加合约配置、设置已相符、无授权、授权已过期、确认后状态变化等情况。检查无匹配权限时不能写入，丢失回执时不重试写入，确认成功后必须重新读取。断言没有提交交易委托。

### 账号菜单与版本历史

- 从交易总览和回测研究点用户名，核对只有账号设置、退出登录两个操作，桌面与手机都可以在原导航进入设置、策略工作台与交易运行。复核旧书签转到同一界面，账号设置可以检查更新。
- 在隔离工作区只修改 A3-1 的保证金模式。分别下载内置配置和保存后的版本，比对完整 JSON。复制内置版本后核对新 ID、原保证金模式、策略库版本和运行任务没有改变。切换策略、变更其他策略不会生成当前策略的重复记录。
- 分别验证个人工作区和只读工作区。访问其他账号的同名策略不得返回私有版本。

### 回测权益、账户限额与逐笔恢复

- 运行 `cargo test --locked --lib -- workbench::ticks::raw:: exchange::public::precision::`，覆盖四个平台连续多次跳号、同毫秒和跨收盘边界的跳号。确认按原记录逐笔交付，未插入成交。另测明确断线和订阅积压，要求重叠的两端记录一致，允许中间编号不连续。

- 用隔离工作区分别提交未指定资金和自定义 37.25 USDT 的回测。核对结果为 10 和 37.25，策略库版本、原始启动金额、旧报告保持不变。
- 用两份本地账户快照模拟可用余额 920 USDT。输入 920 和 920.01，核对仅第二户标红，既不截断金额也不提交启动。再同时触发杠杆超限，检查桌面和手机布局。
- 重放时间略快、相同毫秒多笔、重复、乱序、断线以及委托回执抵达前的成交。检查尚未到时的价格无法提前使用，停止推送后到时仍能处理最后一笔，同一价格事件不重复评估。
- 可选联网检查 `cargo test --locked --lib workbench::ticks::tests::public_streams -- --ignored --nocapture` 只订阅四个平台的公开成交。需观测跨分钟行为时，使用独立工作区的本地模拟账户和公开行情，观察至少三分钟，检查盘中与收盘策略的评估时间。
- 打开相同合约、相同时间段的四个平台报告，确认选中成交时 K 线与逐笔同步切换，上一平台的列表不再可见。验证 OKX 报告可从归档读取 10 秒 K 线，示例源不会生成市场逐笔。可选联网检查 `cargo test --locked --lib public_trade_detail_follows_report_market -- --ignored --nocapture`，仅请求各平台的合约报价和近期公开成交。

### 最小手算

在发布目录运行。Windows 把 `./quantxzemo` 换为 `.\QuantXZeMo.exe`。首次运行请使用不存在的输出路径。

```sh
./quantxzemo backtest --spec examples/rising.json --offline --output out-long
./quantxzemo backtest --spec examples/falling.json --offline --output out-short
./quantxzemo verify --report out-long
./quantxzemo verify --report out-short
```

相同 9 根行情，初始资金均为 1,000，1 手对应 1 单位，单边费用为成交额的 0.001。每个方向均产生两笔委托、四次成交，期末无持仓及未完成委托。

| 样例 | 开仓 | 平仓 | 实现毛损益 | 费用 | 期末权益 |
|---|---|---|---:|---:|---:|
| rising | 买 2 × 100、1 × 102 | 卖 2 × 106、1 × 107 | 17 | 0.621 | 1016.379 |
| falling | 卖 2 × 105、1 × 103 | 买 2 × 101、1 × 100 | 11 | 0.615 | 1010.385 |

以上可直接在 `preview.json` 中逐笔复算。原生报告 preview.json 只保留最近 200 笔成交、200 个信号和抽样后的权益曲线。工作台明细读取最多 50,000 笔成交，信号依据支持向前翻页。全量明细以 Parquet 为准。

## 发行包

```sh
python tools/notices.py
python tools/package.py source
cargo build --release --locked
```

Windows x64 在构建后运行

```powershell
python tools/package.py windows
python tools/smoke.py dist/QuantXZeMo-Windows-x64-v0.3.23
python tools/runner_check.py --binary dist/QuantXZeMo-Windows-x64-v0.3.23/QuantXZeMo.exe
python tools/restart_check.py dist/QuantXZeMo-Windows-x64-v0.3.23
```

Linux x64 安装目标工具链和 musl 编译工具后运行

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl
python tools/package.py linux
python tools/smoke.py dist/QuantXZeMo-Linux-x64-v0.3.23
```

对比外部 SHA-256 与包内 `SHA256SUMS`。解压源码到新目录，再次构建，检查编译时依赖、静态资源和相对链接。跨版本测试可给 `tools/smoke.py` 追加 `--previous <旧版程序>`。签名与安装验证流程见[软件更新](updates.md)。模拟环境的回执不能证明真实交易所允许某个账户交易，也不能保证收益。

## 校准与分仓

用合成时序输入运行 `cargo test --test calibrated --test risk`，覆盖多空追加、撤单、风险预算、结算、保护价、延期上限、保证金不足、区间截断、缺失成交量、提前引用和报告完整性。`web/e2e/desk.spec.ts` 覆盖归档导入、表单切换、保存并重开、依据、流水下载入口和原模板隔离。测试不连接交易账户。

历史模型由使用方在自己的环境中验证。建议冻结模型和给定时点可见的候选特征，分别在完整序列和截断序列中重算，对照共同前缀后再比较成交手数、现金流和权益变化。[回测格式说明](calibrated.md)

## 组件时间与执行一致性

`cargo test --lib` 覆盖标签严格到期、跨月剔除、窗口左端保留、持仓分组权重、规则求值顺序、逐笔信号去重、按成交减仓、断点恢复、缺失行情和工作区隔离。合成撮合只用指标与价格生成决策。更换费用应复用信号，改变方向规则应重新生成决策。浏览器测试还验证组件可以随工作台保存、回测并按阶段复用。

## 逐笔执行对照

常规测试使用合成信号、临时账本和构造的回执。浏览器用例 `web/e2e/layered.spec.ts` 在隔离工作区检查数据源、模块复制和三种环境的启动预览，不提交运行任务。

持有自己的行情与预先生成的精细报告时，可单独指定 `QX_AUDIT_DATA` 为含 `market.json` 和对应生成缓存的目录，`QX_AUDIT_PROFILE` 为相应的工作台策略文件，`QX_AUDIT_REPORT` 为含 `job.json`、`execution.jsonl` 的报告目录。以下两项离线验证分别检查逐步发布的信号、分仓委托和最终结算。

```sh
cargo test --locked --release --lib compare_saved_admissions -- --ignored --nocapture
cargo test --locked --release --lib compare_streaming_execution -- --ignored --nocapture
```

`public_signal_clock` 是另一个默认跳过的可选验证。它连接公开行情、用临时模拟账本检查实时窗口，不需要交易所凭据。通过 `QX_PUBLIC_VENUE` 选择执行平台，`QX_PUBLIC_INTERVALS` 指定观察窗口个数。需要对照时再设置 `QX_PUBLIC_SIGNAL`。使用 `public_minute_clock_with_dual_positions` 或 `public_five_minute_clock_with_dual_positions` 可以用内置合成规则单独核对公开的 1 分钟或 5 分钟收盘。这两项不需要本机研究数据，默认跳过。公开行情受网络、交易所发布时间与限流影响，不能替代离线一致性检查。

Bitget 的实时 1 分钟、5 分钟精细撮合允许交易所用上一根收盘价作为开盘价。验证时要对比上一笔、首笔、最高价、最低价、收盘价和成交量。信号时钟用实际首笔，指标保留交易所发布的 K 线。收盘时如果交易所仍返回旧数据，只补读同平台的公开行情。补读超时要保留错误，不得再次发单或用其他交易所的价格推进。标记价使用 `type=mark`，出现非零成交量时拒绝当作标记价处理。

### 验证公开历史和估算标记

`external_candle_replay` 默认跳过。设置 `QX_PUBLIC_VENUE`、`QX_PUBLIC_STEP`（秒）和 `QX_PUBLIC_HOURS`（小时），再运行下列命令。测试使用临时目录和公开行情，默认使用合成规则。也可在本机指定上文的行情与策略文件。公开数据不足时，核对回测的请求周期、实际周期、逐笔覆盖率及估算标记。再次准备时应命中相同归档。跨平台补源记录必须与不可变归档匹配。

```sh
cargo test --locked --release --lib external_candle_replay -- --ignored --nocapture
```

常规离线测试 `independent_clocks_share_calibration_but_not_future_prices` 会验证不同评估频率和撮合方式的组合，并检查缺失补源记录的任务无法生成报告。`overlapping_research_inputs_report_each_substituted_close_once` 检查同一时段不会重复计数。

## Gate 长区间回测

常规测试覆盖分片中断续传、版本冲突、倒序成交、跨秒重复成交、同编号冲突、编号跳号、标记价分页、任务租约、回测增量隔离与整段回测一致性。浏览器测试包含手机和桌面布局、取消任务、重开预览与订单逐笔流。

有网络时，可单独运行以下命令核对 Gate 原始公开档案。它会下载数百 MiB 数据，不需要账户或 API 凭据。仅在对应月份已经超出公开成交接口的 180 天范围后运行。

```sh
cargo test --locked --lib history::cache::gate::tests -- --ignored --nocapture
```

- 2025 年 12 月 ETH_USDT 10 秒归档有 267,641 行。与整月成交流核对后应获得 267,840 行。逐根核对原档，验证 198 根确实没有成交的空窗，以及一根实际有交易的缺失 K 线。
- 核对 2019 年 12 月与 2020 年 1 月之间的编号缺口，以及 2020 年 7 月与 8 月连续编号覆盖的无成交窗口。
- 校验一次下载后的逐笔查询能直接读到选中时点前后两笔真实交易，不能用补齐的 K 线虚构逐笔成交。

## 升级备份和恢复

运行 `cargo test --locked --lib backup` 和 `cargo test --locked --test backup`，覆盖非空闲拒绝、跨版本导出、本地校验凭证、账本及恢复查询。网页构建后，在 web 目录执行 `npx playwright test summary-restore.spec.ts compact-restore.spec.ts`。前者验证 v3 恢复后只展示历史汇总、按原配置重跑及历史记录不变，后者核对 v2 保留的成交和回撤。测试使用隔离目录与样本行情。
