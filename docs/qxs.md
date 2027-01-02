# QXS 1 量化策略语言

QuantXZeMo 的工作台、命令行和回测器共用 Rust 编译器。脚本写在 UTF-8 的 `.qxs` 文件里。编译会检查输入参数、依赖关系、读取时点、持仓变量的适用阶段和资金规则，生成工作台可编辑的因子快照。用户代码没有文件、网络、主机命令或直接操作交易账户的接口。

## 在工作台试跑

1. 进入「策略工作台 → 策略源码」。可打开已有策略、加载 `.qxs` 或试用内置均线示例。从因子库搜索输出 ID，点击即可插入 `use`。
2. 按 Ctrl + Enter 编译。报错会定位到相关的声明或条件行。右侧列出预热、周期、持仓量依赖和可编辑输入。改动参数后重新编译。Ctrl + / 可切换整行注释。
3. 「应用到草稿」仅修改当前同 ID 草稿。需要保留原策略时选「导入为副本」。源码和策略 JSON 都可单独下载。「导入策略」也接受这两种文件，冲突 ID 按副本处理。
4. 选择匹配的行情再回测。在普通回测中选择 Binance 时，符合条件的 BTC 或 ETH 收盘策略自动使用[历史日档](workbench.md#币安历史日档)。包含合约和行情的完整任务可用 `quantxzemo backtest --offline --spec example.job.json --output result` 运行。只编译、保存或导入均不会启动模拟或实盘任务。

保存时冻结所有已用公式及依赖。修改因子库只影响以后编译的 `use`。脚本原文随可编辑快照保存在 `rules.qxs`，运行时使用已校验的规则。仅更改行情来源、保证金模式或表现风控时，导出器会尝试只更新相应的 `module` 声明，重新编译并逐字段核对快照，保留函数、输入参数与其他注释。若修改涉及被 `bind` 绑定的模块，或其他可视化改动或因子库更新使原文失效，重新导出时会从当前快照重建等价源码，必要时把因子展开成本地定义。此时原注释、函数或参数范围可能丢失。导出器会重新编译并核对执行计划与成本，发现差异就停止导出。

## 一份可编译的策略

```qxs
qxs 1
strategy QXS-CROSS "均线交叉示例"
symbol ETH_USDT
period 15m
set timing = close
set first = true

input int fast = 12 range 2 60
input int slow = 26 range 3 200
input float exposure = 1 range 0.1 10
input bool use_short = true
require fast < slow
const history = slow * 3
set warmup = history

fn rising(x) = x > x[1]
use rsi14
plot quick "快线" = EMA(close, fast)
plot smooth "慢线" = EMA(close, slow)
state up_bars "连续上行" = 0 -> IF(rising(quick), SELF + 1, 0)
let bull = CROSS(quick, smooth)
let bear = CROSSUNDER(quick, smooth)

long = bull && rsi14 < 75
short = use_short && bear && rsi14 > 25
exit_long = bear
exit_short = bull
size = exposure
stop_long = 2
stop_short = 2
take_long = 4
take_short = 4
set replay.capital_usdt = 1000
set replay.fee_per_side_pct = 0.04
```

交易参数用于说明语法。回测前检查杠杆、单位、手续费和可用数据，尤其是未提供资金费、价差或滑点的离线任务。

## 常用因子速查

[出厂因子库](../config/factors.json) 包含 66 组、102 个输出。每行导入一个输出，例如 `use macd_hist`。编译器会带上它依赖的 `macd_line` 和 `macd_signal`。本地因子库允许使用相同 ID 配置不同公式，复核历史版本时以任务里冻结的定义为准。

| 类别 | 可直接放在 `use` 后的输出 ID | 口径 |
| --- | --- | --- |
| 均线 | `ma5 ma10 ma20 ma60 ema12 ema20 ema26 ema60 dema20 tema20 hull_ma` | MA 为算术平均，Hull 为 55 周期 |
| 趋势 | `macd_line macd_signal macd_hist st_line10 st_side10 ut_trail ut_signal stc_line stc_signal` | MACD 为 12/26/9，柱值是快慢线差与信号线之差的两倍。收盘 Supertrend 与旧 `sq_dir` 转向定义有区别 |
| 波动 | `atr14 atr_pct atr_rank96 bb_mid bb_upper bb_lower` | ATR 为价格单位，`atr_pct` 为占收盘价的百分比，布林带为 20 周期均值加减两倍总体标准差 |
| 方向强度 | `di_plus14 di_minus14 dx14 adx14` | 方向运动及真实波幅用 Wilder 平滑。ADX 表示强弱，多空需结合正负 DI 或别的方向信号 |
| 摆动与动量 | `rsi14 rsv9 k9 d9 j9 cci20 willr14 roc12 mom10 bias20 price_z20` | ROC 和 BIAS 为百分数，MOM 为价差，威廉指标为 −100 到 0。K、D 依次使用三期 RMA |
| 通道 | `dc_high20 dc_mid20 dc_low20 kc_high20 kc_mid20 kc_low20` | 唐奇安包含当前根，突破前一窗口可比较 `C > dc_high20[1]`。肯特纳使用 EMA 20 加减两倍 ATR 10 |
| 量价 | `vol_ratio vol_p90 obv_line mfi14 vwap20 vwma20` | VWAP 按典型价，VWMA 按收盘价，均为滚动 20 根。OBV 从零累加。成交量分位为近 96 根 P90 |
| 持仓量 | `oi_qty oi_lag5 oi_roc16 oi_up16` | 分别为当前合约数量、前 300 秒、16 周期增幅百分数、16 次变化中的严格增仓次数。历史切换时点由 HS 策略单独配置 |

`EMA` 与 `RMA` 以首个完整窗口的算术平均为初值，后续平滑系数分别为 `2 / (n + 1)` 和 `1 / n`。缺数会使连续窗口重新积累，滞后引用按时点保留空位。首根真实波幅用最高价减最低价。遇到零分母的指标一般返回未知，RSI 在连续横盘时取 50，MFI 在双向资金流均为零时取 50。相同名称在不同图表平台可能使用不同种子、单位或平滑方式。

## 语句与作用域

- 首条有效语句是 `qxs 1`。`strategy ID "名称"`、`symbol 合约`、`period 主周期` 各写一次。主周期可为 `5m`、`15m`、`30m`、`60m`，底层采样间隔须与周期匹配。每行一条语句，括号内可换行。双引号外的 `#` 和 `//` 开始行注释。
- 关键字按示例使用小写。名称可用双引号含中文，表达式和标识符使用 ASCII。序列和函数标识符以字母开头，最多 32 位，可含数字和下划线，比较时忽略大小写。合约、策略 ID 和 JSON 模块沿用工作台规则。
- `input int|float|bool 名称 = 默认值` 声明可覆盖参数。数值可追加闭区间 `range 最小值 最大值`。`const` 定义由输入、先前常量及标量函数算出的值。`require` 仅接受编译期常量表达式，结果为零时拒绝编译。窗口长度可直接写 `n * 2` 等常量运算。
- `fn 名称(参数) = 表达式` 定义纯函数，可访问参数、常量和已声明序列。函数在编译时展开，不支持递归。最多 4 个参数、12 层调用。`let` 建立副图输出，`plot` 建立价格主图输出，同一根的普通定义可前向引用，但依赖必须无环。
- `use macd_hist as momentum separate "柱值"` 导入并改名。`as 名称`、`price` 或 `separate`、显示名均可省略。编译器按依赖关系复制关联定义，避免自动绑定到恰好同名的局部变量。
- `state 名称 = 初值 -> 更新式` 等于 `REC(初值, 更新式)`。`SELF` 是同一状态上次提交的值，首次为初值。各周期独立保存状态。盘中预览只投影，收盘才提交，不会被同一根上的重复报价多次累加。

## 表达式与时间

字段 `open high low close volume` 可简写 `O H L C V`，成交量也可写 `VOL`。`TR` 为真实波幅，`TIME` 为当前采样或聚合收盘时间的 UTC 秒，`BAR_INDEX` 从零起算。`MARK_PRICE` 缺省采用收盘价，`FUNDING_BPS` 仅在输入有值时可读。`OI`、`OPEN_INTEREST` 读取同一时间的合约持仓量。

| 写法 | 含义 |
| --- | --- |
| `x[1]`、`REF(x, 1)` | 当前计算流的上一个值，偏移为非负整数，禁止读取未来 |
| `cur.fast` 或 `fast` | 在规则中读取主周期当前因子。可写裸名，显式命名的序列优先于同名执行变量 |
| `prev.fast` | 上一次已确认主周期的读数 |
| `bar.fast` | 经过异常影线处理的主周期读数 |
| `m5.fast`、`m30.fast`、`hour.fast` | 在各自独立的时间流上重新计算指标。额外周期最多 8 个，须兼容采样间隔 |
| `ref_spot.fast` | 已配置的独立参照源 spot 的可见值。参照源没有持仓量时钟，不能从中读取 OI |
| `runtime.entry`、`runtime.gain` | 明确读取执行变量。没有同名局部输出时可省略 `runtime.` |

`let`、`plot`、`state` 在各自时序中计算。窗口函数可直接写在条件里，编译时会生成 `qx_auto_N` 序列。需要跨周期时先给结果命名，再在条件中指定前缀，例如 `let smooth = EMA(C, 20)` 配 `long = m5.smooth > hour.smooth`。不能把持仓盈亏放进指标历史。

从高到低依次为历史下标、幂 `^`、一元运算、`* / %`、`+ -`、比较 `< <= == != >= >`、`&&`、`||`。幂为右结合，`-2^2` 等于 −4。连续比较应写成 `a < b && b < c`。非零表示真，零表示假。未预热、缺数据、除零和无效数值传播为未知。用 `ISNA(x)` 检查，`NZ(x, 替代值)` 显式替换。`IF(条件, 真值, 假值)` 按条件选值，时序子表达式仍会逐根更新。不能用不存在的 OI 人为构造增仓。

### 内置函数

| 类别 | 名称与参数 |
| --- | --- |
| 标量 | `ABS(x) NEG(x) SIGN(x) SQRT(x) LN(x) EXP(x) FLOOR(x) CEIL(x) ROUND(x) TANH(x) SOFTSIGN(x)` |
| 二元与逻辑 | `MIN(a,b) MAX(a,b) MOD(a,b) POW(a,b) CLAMP(x,lo,hi) AND(a,b) OR(a,b) NOT(a) IF(test,a,b) NZ(x,y) COALESCE(x,y) ISNA(x)` |
| UTC 日历 | `HOUR(t) MINUTE(t) WEEKDAY(t)`，周一为 1，周日为 7 |
| 窗口 | `SMA(x,n) EMA(x,n) RMA(x,n) WMA(x,n) SUM(x,n) STD(x,n) AVEDEV(x,n) HHV(x,n) LLV(x,n)`。STD 采用总体标准差，AVEDEV 取相对均值的平均绝对偏差 |
| 统计 | `CHANGE(x,n)` 为差值，`ROC(x,n)` 为百分数增幅，`ZSCORE(x,n)` 为标准分，`MEDIAN(x,n)` 为中位数 |
| 交叉与计数 | `CROSS(a,b) CROSSUNDER(a,b) COUNT(test,n) EVERY(test,n) EXISTS(test,n)` |
| 顺序统计 | `QUANTILE(x,n,q)` 含当前值，`q` 范围 0 到 1，按 `(样本数 − 1) × q` 线性插值。`PERCENTRANK(x,n)` 为窗口内小于等于当前值的百分比 |
| 条件分位 | `PRIOR_QUANTILE(x,test,n,q)` 只用前 n 个时点内条件为真的值，排除本根。未选中的时点也占一格。尚未满窗或选中集合为空时返回未知。条件未知或应纳入的数值缺失时重新积累窗口 |
| 状态 | `RUNLEN(test)` 连续为真长度，`BARSSINCE(test)` 上次成立距今根数，`VALUEWHEN(test,x)` 最近成立时的 x，`REC(seed,更新式)` 保存用户状态 |
| 限次 | `THROTTLE(test,桶长秒数,次数上限,最小间隔秒数)` 按 Unix 纪元对齐分桶。只统计已通过的信号，跨桶保留最小间隔，不依赖账户是否成交 |
| 趋势 | `ATR(n) RSI(x,n) HULL(n) SUPERTREND(n,k) ST_SIDE(n,k)`。后两项使用收盘确认的 Supertrend 轨道和方向，多为 1、空为 −1 |
| 旧模板兼容 | `UTTRAIL(k,n) UTCROSS(trail,开关) STC(n,fast,slow,alpha) STCTURN(x,lo,hi) STDIR(n,k) QQETRAIL(a,b)`。`STDIR` 保留旧转向算法 |
| 持仓量 | `OI_AT(延迟秒数)` 要求 0 到 86400 之间且为 300 的整数倍。只读取准确时间且当时已可见的合约数量，不插值 |

## 信号、仓位与退出

`market` 是市场过滤，`long`、`short` 产生方向，`exit_long`、`exit_short` 处理退出。空市场组放行，空方向与退出组不触发。默认一组的多个条件需全部成立。每个组可在条件之前用 `group` 声明一次。

```qxs
group long count 2
long = quick > smooth
long = rsi14 > 50
long = up_bars >= 3
group short score 0.65
short 2 = quick < smooth
short 1 = rsi14 < 45
```

`all` 要求全部成立，`any` 要求至少一项，`count N` 要求至少 N 项，`score S` 要求正权重加权平均值不低于 S。`any` 或 `count` 已满足时可直接为真。其他情况下缺失项使结果未知。每组最多 12 项，嵌套组最多 5 层，总计 160 项。复杂嵌套结构可由可视化编辑器生成 `group long = {…}`。

- 一般条件可读取 `price mark equity`。事件、评分和模型变量依赖对应组件。市场过滤还可读 `side`，多为 1，空为 −1。
- `size` 表示下单容量的百分数，正数且最多 100。入场计算可读取 `capacity entry adds`。`stop_long stop_short take_long take_short` 是相对入场价的百分比距离，常量应大于 0 且小于 100。工作台默认仓位百分数为 1，默认多空止损距离为 2。
- 持仓规则可读 `gain age net peak entry adds side`，`age` 以小时计。`tighten 条件 => 限值` 增加分级保护，`reduce 条件 => 百分数` 增加减仓。启用 `set risk.trailing = true` 后设置 `activation` 和 `giveback`。异常影线规则 `wick` 通过 `deviation` 判断，不能读取当前指标。
- `set timing = close` 在收盘时决策，`intrabar` 使用盘中样本。`set first = true` 每主周期限制首次触发。`confirm_samples` 控制连续确认，`hedge max_adds leverage warmup clean_warmup percentage_budget` 分别设置双向、追加、杠杆、预热及预算。
- `set risk.` 后可接 `max_notional_usdt long_share_pct take_roe_pct breakeven_pct trailing_points_pct max_holding_secs daily_loss_pct loss_limit cooldown_secs exit_on_opposite trailing`。
- `set replay.` 后可接 `capital_usdt fee_per_side_pct slippage_per_side_pct spread_full_pct maintenance_pct normalized start_month end_month`。费率 `0.04` 表示 0.04%。工作台发起回测时可单独覆盖初始资金等请求参数，精确核对应使用冻结任务。
- `module 名称 = JSON` 用于 `allocation execution sizing scores events reductions components projection execution_modules data_sources aggregate_exchanges backfill_exchanges performance_risk margin_mode bitget_margin_mode`。值沿用已有组件的 JSON 结构并通过执行计划校验。不要同时定义 `reduce` 和 `module reductions`。参照 [ETH 联动示例](../config/strategies/ETH-A1.qxs) 与 [多周期示例](../config/strategies/D2-1.qxs)。

源码上限 256 KiB、4,096 行、1,024 条语句，最多 64 个输入、64 个函数、128 个输出、2,048 个共享计算节点。单条表达式和展开结果最多 512 个 ASCII 字符、96 个节点。指标累计窗口预热上限 4,096 根，窗口总容量上限 262,144 项。额外周期、状态和用户显式预热会增加执行所需时间。长期状态续算应保存检查点。

## 用代码决定仓位

普通策略可以直接把一条仓位语句写进源码。下面四种写法互斥，也不能与 `size` 或 `module sizing` 同时声明。

| 语句 | 返回单位 | 示例 |
| --- | --- | --- |
| `size_principal` | 启动分配本金的保证金百分数 | `size_principal = IF(side > 0, 5, 2.5)` |
| `size_equity` | 下单时权益的保证金百分数 | `size_equity = 2` |
| `size_lots` | 合约张数 | `size_lots = FLOOR(principal / 10)` |
| `size_notional` | 名义金额，USDT | `size_notional = MIN(principal * 2, 500)` |

仓位公式可读取 `principal`、`equity`、`leverage`、`lot_size`、`side`、`entry`、`adds`、`capacity`。其中 `lot_size` 是每张对应的标的数量。百分数 5 表示 5%。分配本金 1,000 USDT、2 倍杠杆和 5% 对应的目标保证金是 50 USDT，目标名义金额为 100 USDT。计算要考虑下单价格、合约面值和剩余容量，向下取到整张。余额不足一张时跳过。百分数的正值上限为 100。已有的 `size` 仍按下单容量的百分数计算。

在带有 `projection` 的精细分仓里，`size` 可被参考模型使用。实际分仓由 `projection.allocation`、风控和阶段动作控制。不要再叠加上表的普通仓位语句。

### 为精细分仓绑定输入

从已有精细分仓策略导出源码后，可在 `projection.allocation` 对象内添加以下字段，保留其他必填字段。选择 `none` 时还需将 `projection.context.cap` 设为 0。

```json
"principal": {
  "base_usdt": 10,
  "rounding": "exact",
  "notional": "none",
  "scale_budget": true,
  "scale_targets": true
}
```

把初始分配本金除以基准本金得到倍数 K。每轮先算基准手数，再换算首仓、追加和减仓。K 在当前运行期间保持不变。浮盈、浮亏或钱包划转不重置 K。权益风险比例仍按当时权益计算。风险预算上限和净收益保护金额分别通过两个开关选择是否乘 K。首仓风险份额使用 0 至 1 的比例，单笔权益风险比例使用百分数。实际分配还可能被命中的规则、剩余保证金和交易所限制压低。

- `exact` 要求 K 为正整数。`down` 可以用非整数倍数，按实际整张向下取整，低于最小张数的仓位不会强行开仓。
- `fixed` 使用原名义上限，`scaled` 使用原上限乘 K，`none` 取消策略固定上限。没有声明 `principal` 的旧策略沿用原有逻辑。
- `bind` 只能更新已经声明的数值或布尔字段，可用从 0 开始的数组下标。字符串、对象和数组请直接编辑相应的 `module`。不能重复定义同一字段。下面的例子要替换现有同名语句。把 `bind` 放在被绑定的模块之后。

```qxs
input float capitalUSDT = 10 range 0.01 1000000
input float riskPct = 25 range 0.01 100
input bool scaleBudget = true
set replay.capital_usdt = capitalUSDT
# 此处保留原有 projection.costs 和 projection.allocation 定义
bind projection.costs.simulation.capital = capitalUSDT
bind projection.allocation.risk_pct = riskPct
bind projection.allocation.principal.scale_budget = scaleBudget
```

### 编写信号与执行阶段

编辑器中的阶段按钮可以跳到第一条对应语句。下表给出每组规则所属的配置路径。在同一阶段按书写顺序执行，不能再用 `module` 重复定义同一组规则。每个阶段只有执行路径实际启用时才生效。修改训练与特征定义后应重新检查数据及模型兼容性。

| 阶段 | 配置路径 | 主要用途 |
| --- | --- | --- |
| `on screen` | `components.screen.rules` | 方向、回踩深度与等待 |
| `on train` | `projection.training_rules` | 训练样本信号 |
| `on target` | `projection.reference.target` | 调整参考目标 |
| `on quote` | `projection.reference.quote` | 逐笔保护与退出 |
| `on candle` | `projection.reference.candle` | K 线收盘判断 |
| `on sizing` | `components.sizing` | 分配与目标调整 |
| `on entry` | `projection.entry_rules` | 首仓上限、分配与追加计划 |
| `on pullback` | `projection.pullback_rules` | 回踩时调整追加 |
| `on protect` | `components.protection` | 持仓保护与减仓 |

下面是可以替换进已有分仓策略的片段。首仓与追加支持 `=` 写入数值或参数，用 `:=` 明确表示运行时公式。也可以只写 `=> tag` 供后续规则检查。其他阶段用 `=` 写入公式。一个阶段内同一条规则不能重复写一个字段。后续匹配的分仓规则可以覆盖先前同名字段。

```qxs
on entry "small_long" when side > 0 => plan_share = 0.5, pilot_lots := MAX(1, FLOOR(order.principal / order.factor / 5))
on pullback "halt_add" when AND(small_long, adverse_bps > 80) => add_scale = 0
```

首仓和追加可读 `side`、`loss_age_secs`、`atr`、策略特征与已经判断过的规则标签。另有首仓计划确定时的 `order.principal`、`order.equity`、`order.leverage`、`order.lot_size`、`order.quote`、`order.mark`、`order.factor`。只有追加阶段能用 `adverse_bps`。不启用等比时 `order.factor` 为 1。开启等比时，手数限制写基准张数，避免重复乘 K。

首仓可写 `plan_share`、`pilot_lots`、`pullback`、`pilot_bps` 和追加字段。追加可写 `add_lots`、`add_multiple`、`add_scale`、`deep_lots`、`add_bps`、`deep_bps`。张数上限须为整数，`pilot_lots` 至少为 1，追加张数可为 0。回踩距离是小数比例，如 0.008 表示 0.8%。`_bps` 是基点。深层字段需要先启用深层回踩。变量越界、重复赋值、无法求值或计算结果违反字段限制时会报错。

用 `archive` 声明的历史归档策略只能调整既有信号之后的执行规则。分仓路径对应 `execution_modules`，只支持 `on entry` 与 `on pullback`。不允许改写历史输入或由此直接启动实时交易。旧只读模板可先在工作台转换为支持的可编辑策略。通过 MCP 读取和验证源码的参数见 [MCP 使用说明](mcp-setup.md#通过-mcp-编写策略)。

## 命令行

以下命令在含有可执行程序的解压目录中运行。输出文件和报告目录请用新名字。命令行默认使用软件内置的因子库。`compile` 和 `source` 可通过 `--factors config/factors.json` 显式指定一套完整因子库。修改自定义库时保留 `indicator_catalog` 输出定义和 `factor_groups` 分组，确保每个输出恰好属于一组。单次编译不会修改工作台。

```powershell
.\QuantXZeMo.exe source --preset HS-OI-BTC-N --output current.qxs
.\QuantXZeMo.exe validate --strategy current.qxs
.\QuantXZeMo.exe compile --file current.qxs --param required_up=13 --output edited.json
.\QuantXZeMo.exe source --file edited.json --output reopened.qxs
.\QuantXZeMo.exe compile --file current.qxs --native --output native.json
.\QuantXZeMo.exe compile --file current.qxs --factors config/factors.json --output custom.json
```

精细分仓可直接用 `.qxs` 读取本地逐笔归档。示例假定已备好匹配的市场和模型目录，脚本中已声明 `capitalUSDT`。可选的 `--from`、`--until` 使用 UTC 秒，区间左闭右开。

```powershell
.\QuantXZeMo.exe backtest --offline --input .\market --spec .\strategy.qxs --param capitalUSDT=1000 --output .\report-1000
.\QuantXZeMo.exe verify --report .\report-1000
```

`compile` 默认输出 `gatequant.profile.v1` 工作台文件。`--native` 只输出引擎策略与模拟配置。`--market` 从现有完整任务取出行情与合约配置，重新绑定脚本的策略和成本，再校验完整任务。这个过程会清除旧任务的凯利基准，不会生成缺失的行情。

将同合约自带行情的任务命名为 `BTC.job.json` 后，可在本地调整并复核。

```powershell
.\QuantXZeMo.exe compile --file current.qxs --market BTC.job.json --param max_run=32 --output alternate.job.json
.\QuantXZeMo.exe backtest --offline --spec alternate.job.json --output alternate-report
.\QuantXZeMo.exe verify --report alternate-report
.\QuantXZeMo.exe trace --spec alternate.job.json --output alternate.csv
```

`trace` 使用模拟器的实际计算槽位，按主周期收盘输出 UTC 时点、可见时间、收盘价、信号方向、风控许可、委托和成交条数以及 `cur.输出ID`。加 `--all-samples` 可保留全部采样。无信号时方向和许可为空，未知因子留空。成交数也包含退出，判断首仓或加仓须查报告的 `trades.parquet`。跟踪仅适用于普通 K 线任务。示例中的 `max_run` 只改变信号筛选，默认绩效风控仍有效。

## HS 优选历史复原

[BTC 源码](../config/strategies/HS-OI-BTC-N.qxs) 和 [ETH 源码](../config/strategies/HS-OI-ETH-N.qxs) 复用持仓量、Supertrend 轨道和方向。原始输入只有普通 U 本位合约 K 线、合约数量及模拟参数。交易记录仅用于运行后的样本核对。没有把历史入场时刻、方向标签或未来收益写进策略。

| 步骤 | 默认规则 |
| --- | --- |
| 取样 | 每 15 分钟收盘，早于北京时间 2026-11-17 00:00 取同时点持仓量，之后取前 5 分钟的快照。`cutover` 是根据历史差异选定的假设，设为 0 可全程延后读取 |
| 增仓 | 最近 16 次变化至少 12 次严格增加。总增幅为 `100 × (当前量 / 16 根前的量 − 1)` |
| 动态门槛 | 仅从前 2,880 个时点中筛选次数达标者。取其增幅的 90% 分位数，与 3% 取较小值。当前总增幅须达到门槛 |
| 持续性 | `max_run=0` 关闭。正数时要求截至当前连续次数达标的长度不超过该值。`32` 只作样本内对照。相同历史订单不能唯一识别这一参数 |
| 频率 | 每币每 UTC 日一次，北京时间 08:00 换日，两次通过至少间隔 14,400 秒。频率限制先于钱包、持仓和绩效风控 |
| 多空 | 收盘确认的 Supertrend 使用 Wilder ATR，周期 10，倍数 3。正方向做多，负方向做空 |
| 仓位与退出 | 初始资金 3,000 USDT、20 倍、目标名义额 12,000 USDT，按可用容量截断。允许一次同向追加。入场价到取整轨道的百分比作为对称止盈和止损距离。单边手续费 0.04%，价差和滑点设为零 |

这些条件来自对 [HunterScan 历史交易表](https://trade.hscan.app/hunter-one/history.xlsx) 的反推。时间偏移、门槛和仓位均有模型假设。不能据此确认平台内部程序、AI 模型、委托路径、真实平仓或盈利能力。

### 行情要求

- `OI_AT(0)`、`OI_AT(300)`、`oi_qty` 和 `oi_lag5` 共用策略选择的持仓量，未引用时不取数。可在[策略配置](workbench.md#跟随行情与聚合持仓量)选择来源，或在 QXS 顶层写 `module data_sources = {"open_interest":{"mode":"custom","exchanges":["binance"]}}`。Gate 账户此时只使用币安持仓量。
- `module backfill_exchanges = ["okx","binance"]` 只设置[历史 K 线缺口优先级](workbench.md#公开历史行情与补齐)。先取原市场，剩余缺口先试 OKX，再试 Binance。设为 `[]` 关闭，省略此行恢复自动。此选项不改变任何持仓量来源。
- `price`、`volume` 也支持独立选择。多所 OHLC 分别求均值，成交量按基础币合计，账户风控和撮合保持在自身市场。自定义价格或成交量使用 1 或 5 分钟收盘采样。旧版 `module aggregate_exchanges` 保留原语义，不能与新模块同用。
- HS 默认 5 分钟采样、15 分钟主周期。2,897 根建立统计，另用 112 根初始化限次状态，编译预热参考为 3,009 根（约 31.34 天）。实际请求还会预留周期边界和取样延迟。区间很短也要满足预热长度。
- 各所统一为 **单边持仓的基础币数量**，例如 BTC 或 ETH。合计前按交易所去重，只取 UTC 5 分钟时间戳的交集。任一成员缺失就没有该时刻的合计值。不会插值、沿用旧值或改拿其他交易所补齐。迟到的数据不能改写过去的判断。成交价和信号 K 线不参与持仓量求和。

| 交易所 | 数据与单位 | 5 分钟历史限制 |
| --- | --- | --- |
| [Gate](https://www.gate.com/docs/developers/apiv4/en/futures/) | USDT 合约统计 `open_interest` 按双边张数处理，乘合约面值 `quanto_multiplier` 再除以 2。统计期起点转换为期末时间。最近边界用已收完的最后一分钟核对，避免使用未完成的 5 分钟统计 | 请求起点最多回溯 180 天，需扣除预热 |
| [币安](https://developers.binance.com/docs/derivatives/usds-margined-futures/market-data/rest-api/Open-Interest-Statistics) | USDⓈ-M 的 `sumOpenInterest`，或经校验的[日归档](https://github.com/binance/binance-public-data) `sum_open_interest` | 优先复用历史日档，最近区间使用同所 REST |
| [OKX](https://www.okx.com/docs-v5/en/#trading-statistics-rest-api-get-contract-open-interest-history) | 单个 USDT 永续合约的 `oiCcy` | 最近 1,440 个观测，约 5 天 |
| [Bitget](https://www.bitget.com/docs/catalog/market/derivatives) | USDT 永续合约的 `oneSideOpenInterest` | 接口只返回最近窗口，以实际首个时间戳为准 |

Gate 双边折算依据同一时点合约 `position_size` 与行情 `total_size` 的对照。各所的张数、基础币数量和美元名义价值不能直接混算。当前 OKX、Bitget 的在线历史不足以初始化这份 HS 长窗口，适用于较短窗口或已准备好的离线数据。换来源后需要重新验证信号。

- 离线任务的 `data.open_interest` 是按时间严格递增的数组。例如 `[{"ts":1767196500,"value":94559.372},{"ts":1767196800,"visible_at":1767196810,"value":94508.169}]`。`ts` 为对齐 5 分钟的 UTC 秒，`visible_at` 为首次可见 UTC 秒，缺省取 `ts`。第二个点直到 10 秒后才可读取。历史归档通常只有观测时刻，模拟不能验证实际网络延迟。
- 工作台的币安日档回测会按合约自动取得并校验持仓量。离线回放时，将上述数组放入完整任务的 `data.open_interest`。切换合约或主行情后需重新匹配。除持仓量外的资产文档不超过 512 KiB，持仓量数组单独上限 8 MiB，HTTP 请求仍受总大小限制。
- 同一脚本的信号、风控许可和模拟成交属于三个不同结果。默认绩效风控可以暂停后续入场。对照历史时请分别报告三者。任何放宽绩效暂停的实验应留在独立的离线副本。
