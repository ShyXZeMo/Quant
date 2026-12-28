# 策略、行情和回放

主交易台的五步工作流和按账户运行见 [工作台使用说明](workbench.md)。本篇的草稿、完整任务与参数扫描操作位于 [研究工具 → 任务模板](http://127.0.0.1:8787/#tools/templates)，命令行示例使用相同的引擎。

QXS 源码、因子库导入和完整的函数表见 [QXS 1 语言手册](qxs.md)。

## 输入文件

先看 [9 根手算多头](../examples/rising.json)、[空头](../examples/falling.json)、[联动输入](../examples/linked.json) 和 [双均线趋势](../examples/trend.json)。任务格式为 `quantxzemo.job.v1`，由合约 `instrument`、策略 `strategy`、成本 `simulation` 和数据 `data` 组成。两种历史凯利还须携带 `basis` 回测样本。策略格式为 `quantxzemo.strategy.v1`。

- 合约使用 `exchange`、`symbol`、`tick_size`、`lot_size`、`contract_size`。一手对应 `lot_size × contract_size` 个基础币。所有委托、成交和期末数量都使用整数手。名义金额等于价格乘基础币数量。
- 时间为 UTC 整秒。K 线 `ts` 是右开区间的结束时点。首根起点是 `ts - interval_secs`。时间对齐且连续，重复、缺口、逆序、非法 OHLC 和可见时点倒退均会拒绝。
- `visible_at` 为首次可用时点，不得早于 `ts`。省略表示收盘即可见。可选的 `mark` 缺省取收盘价。未给 `funding_bps` 时该根不结资金费。给定正值时多仓支付、空仓收取。仅在实际应结算的记录上填写。
- `liquidity_lots` 限制同一采样可成交的总手数。零表示这一时点没有可用流动性。省略表示没有这个限制。成交量 `volume` 不会自动换算为可成交手数。
- `data.version` 是展示标签。每个任务只能选择内联 `bars` 或一个不可变 `archive` 摘要。归档身份结合合约单位、间隔和原始行情内容计算，文件层另有校验值。
- 事件和参考行情嵌入任务快照。下载只引用归档的 `job.json` 时，目标环境还需相同内容的归档。跨机器复制整个工作区可使用备份恢复。

### 草稿、版本与任务

- 「保存草稿」保留未完成的编辑内容。草稿可以继续修改，发布不会覆盖已有草稿。
- 「保存版本」校验策略、合约、成本和行情后追加一份只读配置。重新打开会恢复这些输入。网页保存较大的内联任务时，会把主行情转为当前工作区的私有归档。修改任何输入后可以发布新版本，或直接作为独立快照回测。
- 标题栏的「导出 JSON」与第 5 步的「导出完整任务」都保留当前编辑的策略、数据或归档引用、合约、费用及已选的样本。策略管理页的导出取对应版本的原内容。
- 任务被接收后，输入快照独立保存。后来修改草稿、指标组或冻结模型不会改变已运行的任务。
- `validate --strategy 文件名` 可检查原生策略、旧因子配置、已转换配置及完整任务。若任务引用公开归档，还需通过 `--data` 指到对应数据目录。私有归档在原工作区通过网页验证。

### 导入行情

网页支持 JSON 数组、含 `bars` 的对象，以及带标题行的数值 CSV。网页上传的行情归当前工作区。大文件可在管理端使用 `archive` 分批导入，**该命令写入公共归档**。CSV 使用合约和采样间隔与之相符的任务模板。示例列如下。

```csv
ts,open,high,low,close,volume,liquidity_lots
1704067260,100,102,99,101,120,2
1704067320,100,103,99,102,120,2
```

```sh
./quantxzemo --data ./lab archive --spec examples/rising.json --output archived.json
./quantxzemo --data ./lab backtest --offline --spec archived.json --output archived-run
./quantxzemo --data ./lab archive --spec examples/rising.json --csv prices.csv --output from-csv.json
```

### 公开 K 线与事件

下面两个命令只使用随包附带的本地合成数据，结果出现在同一数据目录的共享行情及事件库中。示例合约 DEMO_USDT 为虚构名称。

```sh
./quantxzemo --data ./lab collect --instrument examples/public/gate.json --interval-secs 60 --count 3 --end 1704067380 --response examples/public/candles.json
./quantxzemo --data ./lab events --file examples/public/events.json
```

`collect` 省略 `--response` 时才会向指定交易所发起只读公开请求。先确定交易所、真实合约、当前合约面值和数量步长。输入合约名统一写作 `ETH_USDT` 这样的格式。仅覆盖 USDT 永续以及 60、300、900、1800、3600、14400 秒周期，每次 1 至 50,000 根。结束时点取最后一根的收盘秒。只缓存各来源最近 8,192 条已导入 K 线，历史归档独立保存。网络失败、超出交易所保留范围、返回缺口或状态异常时，缩短区间或检查原始返回。

适配器按 [Gate 永续 K 线](https://www.gate.com/docs/futures/api/index.html)、[Binance USDⓈ-M K 线](https://developers.binance.com/en/docs/products/derivatives-trading-usds-futures/market-data/rest-api/Kline-Candlestick-Data)、[Bitget 统一账户行情](https://www.bitget.com/legacy-docs/uta/public/Get-Candle-Data) 和 [OKX 历史 K 线](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-candlesticks-history) 的返回形式归一化。当前只做了协议样例验证。真实网络、地区可达性、限流和接口后续变化未验证。K 线接口不会补入历史资金费、真实标记价或原站发布时间，本版历史采集假设收盘即知。

事件文件为 `occurred_at`、`visible_at`、`source`、`title`、`score` 组成的对象数组。公共事件通过编辑器第 2 步按区间主动合并。已提交的任务不会因发布新事件而改变。来源为空表示读取所有来源。按首次可见时间维护窗口，支持要求有效事件和发布后冻结新增仓位。缺失事件分数保持未知。平台不自行抓取新闻或估计事件评分。

## 工作台配置

工作台保存 `gatequant.factors.v1` 规则。已有评分配置在打开当前策略库、复制历史或导入时会先比较原版与转换后的执行计划、费用和杠杆覆盖结果。可等价转换时使用下表的统一字段。历史快照、只读基线和离线归档仍可按原始定义读取。下表中的路径均相对于策略的 `rules`。

| 字段 | 用途 |
| --- | --- |
| `indicator_library`、`groups` | 每个策略一份指标库，市场、多空入场及多空退出各有条件组 |
| `scores.direction`、`scores.regime`、`scores.atr` | 分别提供 `direction / direction_score`、`trend / regime_score`、`atr_pct`。可独立启用，引用前须配置 |
| `confirm_samples` | 入场连续确认次数 |
| `sizing`、`risk.size` | 仓位算法或基础可开数量占比。名义上限使用 `risk.max_notional_usdt`，双向预算可加 `risk.long_share_pct` |
| `allocation`、`max_adds` | 首仓占比 `pilot_pct`、预留风险 `reserve_risk_usdt`、回踩比例 `pullback_pct`、最短间隔 `add_delay_secs`。可加更大的 `deep_pullback_pct`。使用时追加次数须与档位数相同 |
| `reductions` | 按顺序检查 `when` 公式，根据 `pct` 减少剩余仓位。不能与逐笔分仓或联动分仓叠加 |
| `risk.take_long / take_short` 或 `risk.take_roe_pct` | 方向价格距离和保证金收益率目标互斥。后者随本次杠杆换算 |
| `risk.breakeven_pct`、`risk.trailing_points_pct` | 保本与固定距离跟踪。固定距离跟踪和峰值回吐互斥 |
| `risk.max_holding_secs`、`risk.exit_on_opposite` | 持仓时限及反向退出 |
| `risk.daily_loss_pct`、`risk.loss_limit`、`risk.cooldown_secs` | 日亏、连亏与同向冷却限制 |

策略顶层的 `components` 用于[校准与条件动作](components.md)，`execution_modules` 用于联动分仓，`performance_risk` 用于绩效暂停与预警。变更参数时请核对实际启用的执行方式。精细撮合需要匹配的数据源。选择支持增量采样的行情源后可从保存版本直接运行，旧指令归档仅供回测。

## 组合规则

在「因子库」写时序计算，在条件、仓位和风险中引用结果。名称不区分大小写，指标 ID 以英文字母开始，允许数字及下划线，最长 32 字符，须避开行情字段和函数名。同一快照可以前向引用，循环依赖会报错。每个来源按自己的可见时钟推进。

| 写法 | 含义 |
|---|---|
| `EMA(close, 6)` | 在指标组内定义快速均线 |
| `100 * ATR(14) / close` | 波动率百分比 |
| `cur.fast > cur.slow` | 主周期当前预览或确认值 |
| `prev.fast <= prev.slow` | 上一根已确认的主周期 |
| `bar.atr_pct < 0.3` | 最新一根经过异常影线处理的完整主周期 |
| `hour.atr_value`、`m5.fast` | 最新完整小时或 5 分钟时钟，无未收盘值 |
| `ref_spot.last_price` | 独立参考源 spot 上定义的 last_price 指标 |
| `side * event_score > 0` | 筛选与最终入场方向相符的事件 |
| `gain >= 4`、`age >= 24` | 持仓收益百分比或持仓小时数 |

支持加减乘除、比较、`MIN`、`MAX`、`ABS`、`IF`、`AND`、`OR` 和 `NOT`。运算结果为有限数，布尔真值为 1。除零或缺少依赖会返回未知。运行时只执行通过编译的策略，不允许加载外部程序或访问文件系统。每组最多 12 行，最多嵌套 5 层，总共不超过 160 项。指标最多 128 个，公共计算节点最多 2,048 个。

| 指标族 | 写法 |
|---|---|
| 基础字段 | open、high、low、close、volume、tr，或 O、H、L、C、V，以及 TIME、BAR_INDEX、OI、MARK_PRICE、FUNDING_BPS |
| 滚动计算 | SMA、EMA、RMA、WMA、STD、SUM、AVEDEV、LLV、HHV、REF，传入序列和周期 |
| 波动与动量 | ATR(14)、RSI(close, 14)、HULL(55)、STDIR(12, 2.5) |
| 方向与交叉 | UTTRAIL(2, 6)、UTCROSS(trail, 1)、CROSS(fast, slow)、CROSSUNDER(fast, slow) |
| 其他 | STC(7, 4, 10, 0.5)、STCTURN(stc, 25, 75)、QQETRAIL(rel, 3) |

- 条件组 `all` 要求全部通过，`any` 要求至少一项，`count` 指定最少命中数，`score` 用数值加权平均与阈值比较。空的市场过滤组允许通过，空的方向或退出组不触发。两个方向同时成立视为冲突。
- `close` 只在主周期结束确认。盘中 `intrabar` 需要更细行情，每次预览读取当前前缀，仅在收盘时写入一个正式窗口值。辅助聚合从对齐的完整周期开始。主周期和额外周期必须是采样间隔的整数倍。
- `confirm_samples` 要求连续确认，`first` 限制每个主周期首次触发。双向模式分方向计数。未达到显式预热、被异常影线标记、参考源过期时不增加风险。界面显示的编译预热为依赖长度估计，指标实际仍需可用值。
- 联动源用 `references` 配置标识、周期、预热、最短延迟和最大年龄。实际可见时间取显式可见时间和收盘加延迟二者较晚者。过期依据原始收盘时间计算。主行情与参考行情可独立采样。见 [联动任务](../examples/linked.json)。
- 一般策略不需要模型。仅当已绑定的策略公式实际引用 `model_score` 时，模型才参与预热、评分和入场判断。选择模型后未引用该变量时，报告标为「未使用」。旧 A1 的历史校准流程不在本版运行。
- 冻结模型计算偏置加各特征乘权重，可选 Logistic 映射。只有 `trained_until` 早于当前可见时间时才推断。模型不能循环使用自身输出。历史版本及权重会嵌入任务。上传模型时须自行保证训练数据的时间边界准确。
- 普通状态包括 `price`、`mark`、`equity`，启用相应来源后可用 `event_count`、`event_age`、`event_score`、`model_score`。过滤及持仓阶段可以访问 `side`，多为 +1，空为 −1。仓位允许 `capacity`、`entry`、`adds`，持仓另有 `gain`、`age`、`net`、`peak`。异常影线判定使用 `deviation`，不读取当前指标。

## 仓位、成交与风险

支持固定手数、固定名义额、可开数量比例、保证金比例、自定义百分比、亏损预算、预测凯利、历史样本凯利和结算凯利。普通仓位算法无需样本回测。预测凯利由用户输入胜率和盈亏比。

### 使用已完成的回测计算仓位

1. 设置方向条件、风控、合约、采样周期和模拟成本，启用对应方向的止损。在「仓位与风控」选择历史样本凯利或结算凯利。可直接提交固定手数的基准回测，也可选已有的同条件报告。每次回测只运行一个账户。
2. 选择报告后服务器验证工作区、报告清单和样本统计，保存策略版本或提交回测时重新核对。策略名称、编号和仓位算法允许不同。更改信号、保护规则、合约、采样间隔或模拟成本后需重新选择匹配的样本。网页能看到报告的完整样本量，实际决策使用的子集以时间为准。
3. 每笔平仓按计入成本的净盈亏与初始风险的比值统计。零盈亏不计入胜负。最少样本数可设 20–10,000，默认 30。盈利和亏损都至少两笔，且各自风险倍数之和均须大于零。决策时只读取首次可见时间**严格早于本次决策**的统计。未满足条件、凯利比例为零或不足一手时，不新开仓。
4. 设胜率为 p，平均盈利风险倍数与平均亏损风险倍数绝对值之比为 b，凯利系数为 c。计算 `(p − (1 − p) / b) × c` 并限制在 0 到 1。历史样本凯利以可用资金乘杠杆再乘这一比例，结算凯利以权益乘这一比例作为亏损预算，按止损距离和双边手续费换算名义金额。两者都要通过资金与持仓上限检查。
5. 「研究报告」中的「仓位依据」给出来源回测编号。展开「方向信号」可核对最近 200 条信号当时可用的样本数及比例。完整信号时间在 `signals.parquet`，原始累计统计在 `job.json` 的 `basis.points`。按可见时间严格向前查找即可复核。

统计只取已结算的交易。前 1,024 笔逐次记录，同一时刻合并。此后样本量每翻倍保留 64 个累计统计点，并在报告末尾补齐最终统计。两次更新之间继续使用较早的统计。0.1.0 旧报告仅在报告结束后能使用期末合计。若要在原区间内回看每一步，请用新版重跑基准。

### 分批、撮合和风控

首仓比例低于 100% 时分配剩余计划，按剩余追加次数分批并受可用额度限制。100% 时若启用追加，每次重新计算额度。风险中可设置总名义金额上限。双向持仓设置 `long_share_pct` 后，空仓取剩余比例，两侧不互借。价格变动可使已有仓位超过开仓时预算。限额只约束后续新增。

同刻顺序为已有成交、资金费和盯市、行情及事件推进、信号确认、保护和退出、允许的新增委托。模拟成交从首次可见加下单延迟之后的首个可成交开盘开始，时间相等时允许。先减仓再增仓，同类按委托号排序。买入按最小价格步长向上，卖出向下，单边滑点加半个价差。费用与资金变动保留八位小数。内部行情和指标用双精度浮点，极端数量级不保证十进制精确。

止盈止损按每条采样的标记价判断，缺省使用收盘价。追踪使用样本的有利极值，异常影线使用收盘价。触发后提交退出意图，在下一可成交时点处理。回放没有逐笔盘口、盘中真实触发路径、交易所全量保证金档位和强平引擎。维持保证金近似按总名义金额计算。期末不强制平仓。

## 扫描和断点

```sh
./quantxzemo scan --spec examples/trend.json --grid examples/grid.json --output sweep
./quantxzemo backtest --offline --spec longer.json --resume prior-run --output continued-run
```

扫描只允许修改已存在的指定标量。示例 [grid.json](../examples/grid.json) 扫描两种杠杆和三种均线表达式。命令行最多 128 组，顺序计算，`ranking.json` 按净收益率降序、最大回撤升序列出全部报告位置。网页每批最多 16 组，沿用工作区排队上限。

续算任务要包含从原起点开始的完整数据。引擎版本、合约、策略、成本、间隔和过去已可见的事件及参考行情必须一致。续算验证历史前缀并复用旧编码列块，不会重新计算过去的决策。对比逻辑行和汇总值，分块方式不同可导致压缩字节不同。任何修订需要新建全量任务。

### 持仓方式与运行行情

- 普通因子与精细撮合使用 `rules.hedge`。联动分仓用 `execution_modules.context.hedge` 选择双向共享，或沿用旧版的 `execution_modules.context.long_pct` 固定比例。切回共享时清除固定比例。通过插件编辑时，持仓方式会同步到基础规则。
- `signal_source`、`sample_seconds`、评估频率和模拟撮合均为独立启动参数。省略或填 `account` 按每个账户取价。也可指定信号平台。精细分仓需要保留原数据源时填 `strategy`。同一批次可以有多家交易所，信号来源选择和信号版本必须一致。
- 订单按执行账户的合约精度取整。先计算本次任务的总可用额度，再扣除同一任务对侧已占用和未完成的增仓。减仓到账后才释放对应预算。
