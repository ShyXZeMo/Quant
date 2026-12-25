# QuantXZeMo

用同一套策略定义做历史回测、持续模拟和永续合约交易。支持 Gate、Bitget、OKX 和 Binance，多平台账户可使用不同的预算、杠杆和执行账本。

[下载稳定版](https://github.com/ShyXZeMo/Quant/releases/latest) · [工作台](docs/workbench.md) · [安装与备份](docs/operations.md) · [软件更新](docs/updates.md) · [MCP 服务](docs/mcp-setup.md)

## 0.3.18

- 普通分仓可在「持仓与加仓」设置第二次回踩。两档追加以实际首仓均价为基准，共用仓位计划和风险预算。旧模板保留原有行为。
- 工作台支持导入自有模型的校准指令和配套行情归档。可以查看信号特征、核对净收益目标和资金费、识别补位成交并下载执行流水。固定指令仅供历史研究。[输入格式与使用方法](docs/calibrated.md)

## 0.3.17

- 网页启动交易所策略时，单向、双向持仓不一致的账户会标出切换方向。核对后只列出需要切换的账户，所有者确认后按策略要求修改账户。取消保留本次输入，整批不启动。
- 支持 Gate、Bitget、OKX 和 Binance 已支持的合约账户。切换前检查仓位、挂单和资金，切换后重新核验。不会自动平仓、撤单或修改策略。停止任务后保留变更。[切换范围与限制](docs/workbench.md#启动时切换持仓模式)

## 0.3.16

- 账号设置与交易总览共用原有导航。点用户名可进入账号设置或退出登录。从原策略工作台查看版本历史、导出或复制，交易总览保留账户汇总，移除重复的本地模拟快捷栏。
- 在「策略工作台 → 验证与运行」分别设置历史回测和策略运行。新回测默认 10 USDT，可选 10、50、100、500、1,000，或手填金额。调整历史权益只影响本次回测和由它建立的自动回测。原策略的启动资金保持不变。
- 启动窗口逐户显示可用 USDT 余额。所选账户的资金预算超限时，金额框和余额提示一起标红，保留输入，调整预算或刷新核验后再继续。
- 修复 Bitget 公开行情的心跳和成交时间略快时漏掉盘中评估的问题。重连后尝试用同合约的公开成交补齐窗口。交易运行页将「连接中」「补齐中」「待成交」和逐笔间隔放在评估栏，单独显示任务错误。[运行状态说明](docs/workbench.md#交易运行与评估频率)

## 0.3.15

- 在启动窗口逐户显示 Gate、Bitget、OKX 的合约杠杆范围。只标出已选账户中超限的参数，调整当次杠杆不会改写原策略。
- 在「策略工作台 → 仓位与风控 → 仓位预算」为 Bitget 选择逐仓或全仓。启动交易所任务时按需同步该合约的保证金模式和本次杠杆，回读一致才开始运行。旧配置默认逐仓。全仓可动用共享保证金，停止后不会恢复原设置。[使用说明](docs/workbench.md#bitget-保证金模式)
- 同一账户、策略和交易对重试后，列表收起旧异常。可移除已暂停或无委托记录的异常任务，保留原始账本。切换策略时账户顺序和列表位置保持稳定。
- 网页和插件共用服务端检查。整批参数通过后才生成启动记录，执行前还会核对账户的实际设置。Binance 以账户档位为准。

## 0.3.14

- 在交易运行页，点击状态旁的策略名切换策略，也可从账户卡片启动。支持直接按已保存策略启动或选用历史报告。暂停后可从列表移除，历史账本保留。
- 公开行情的盘中策略只在有新成交时评估，默认最短间隔 200 毫秒，可选 20 毫秒。基础 K 线周期、收盘确认和回测采样独立。交易所推送节奏、网络和核验均会影响实际延迟。
- 运行页按多空方向展示具体条件和最近评估，悬浮十字线与行情绘制分离。联动策略会重新读取延迟发布的参照收盘，必要时使用同一平台五根完整的一分钟线。
- 外部 AI 只保留插件绑定。个人、共享和策略研究授权按账号隔离。服务端支持插件直接调用业务能力。客户端插件独立分发。
- 在「账号设置」切换工作区、管理只读成员、修改密码和检查版本。网页可独立升级，程序更新先检查任务并备份。

**真实资金风险**　注册、绑定交易所 API 或刷新余额不会启动交易。网页需核对账户和策略后点击启动，无需输入文字。新版插件可在已有实盘权限内直接启停，不再弹出二次确认。交易所下单可能产生真实损失。停止任务不会自动平仓或撤销挂单。部署方可设置 `QUANTXZEMO_ENABLE_LIVE=0` 禁止实盘。

## 开始使用

**Windows x64** 完整解压 ZIP，双击 `QuantXZeMo.exe`。保留程序窗口和同目录的 `web` 文件夹，按 Ctrl+C 退出。默认数据目录为 `%LOCALAPPDATA%\QuantXZeMo\data`，无需安装开发工具。

**Linux x64** 解压后运行 `./quantxzemo web --no-open`，通过本机浏览器或 SSH 转发访问 [工作台](http://127.0.0.1:8787/)。服务器独立执行、Docker、备份和升级见 [部署与恢复](docs/operations.md)。

1. 打开工作台，点「注册」创建用户名和密码。再进工作台用同一服务上的账号登录。点用户名进入「账号设置」。在行情源菜单打开行情导入、批量回测和报告工具。未登录时不需要命令行初始化。
2. 初次试用建议点右上角「公开行情」，选择「示例行情 · 离线」和默认行情平台，再点「切换行情」。内置示例价格只用于操作演练。公开行情会访问所选交易所的公开数据接口。
3. 在「策略工作台」选择 A3-1，复制后按五步调整指标、方向、信号、预算和风控。保存版本或直接回测草稿。用「回测研究」查看 K 线、订单、绩效、价格和权益回撤，点「依据」逐条检查开仓条件。若无成交，先查看候选、预热和未通过的条件。
4. 在「交易运行」点「启动策略」，或从「账户汇总」选择本次账户。默认按当前保存的策略直接运行，不需要回测报告。未建立本地模拟账户时可选择「创建模拟账户并启动」。可给多个账户分别填写资金、杠杆和名义上限。在侧栏选择原任务查看流水或继续模拟。
5. 需要手算基准、参数扫描、模型或行情文件工具时，进入 [研究工具](http://127.0.0.1:8787/#tools/templates)。交易所接入、报告快照、跟随与停止规则见 [工作台使用说明](docs/workbench.md)。

从 QuantXZeMo 0.1.0 升级时，首次注册可关联本机未认领的 `local` 工作区。0.2.0、0.3.0 已注册用户沿用原账户。原 GateQuant 的账户、密钥、账本和在运行任务不会自动迁移。请用独立的数据目录。

## 从命令行复核

下例在解压目录运行。Windows PowerShell 将 `./quantxzemo` 换为 `.\QuantXZeMo.exe`。输出目录必须是尚未创建的新路径。

```sh
./quantxzemo validate --strategy config/ut-hull.json
./quantxzemo backtest --offline --spec examples/rising.json --output result-long
./quantxzemo verify --report result-long
./quantxzemo backtest --offline --spec examples/falling.json --output result-short
./quantxzemo scan --spec examples/trend.json --grid examples/grid.json --output result-grid
```

| 同一份 9 根行情 | 成交手数 | 已实现毛损益 | 手续费 | 期末权益 | 期末多 / 空 |
|---|---|---:|---:|---:|---|
| rising | 2、1、2、1 | 17 | 0.621 | 1016.379 | 0 / 0 |
| falling | 2、1、2、1 | 11 | 0.615 | 1010.385 | 0 / 0 |

两者均从 1,000 USDT 开始。样例只用于检验撮合和记账。更完整的使用方式见 [策略与数据](docs/strategy.md)、[接口约定](docs/api.md)、[验收与复核](docs/verification.md)。

## 从源码构建

源码根目录为 `Quant`，发布目录为 `dist`。本地构建依赖 Rust stable（2024 edition）、Node 24、npm、Python 3.11 或以上及系统 C/C++ 链接工具。Linux 的静态包另需 `musl-tools` 和 `rustup target add x86_64-unknown-linux-musl`。发布包启动不依赖 Python、Node 或 Rust。

```sh
cd web
npm ci
npm run build
cd ..
cargo build --locked
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo run --locked -- --data ./local/data web
```

若本机已在项目的 `.tools` 中准备了便携工具，可在源码根目录的 PowerShell 运行 `. .\tools\local-env.ps1`。这仅调整当前终端，接下来用 `Invoke-QuantNpm` 替代上述 `npm`。标准工具链仍可直接使用。版本控制与发布包排除本机工具、编译缓存和运行数据。

开发模式可另开终端运行 `cd web`、`npm run dev`。前端代理连接本机 8787 端口。端到端测试使用独立临时数据和随机端口。Windows 默认调用 Edge，Linux 需先在 web 目录运行 `npx playwright install --with-deps chromium`，然后执行 `npm test`。

- 在 Windows 的开发环境运行 `powershell -File tools/build-windows.ps1`，或在 Linux 运行 `sh tools/build-linux.sh`。
- 已构建时可执行 `python tools/notices.py` 和 `python tools/package.py windows` 或 `python tools/package.py linux`。运行 `python tools/package.py source` 可单独打包源码。打包工具只拷贝发布清单的资源。
- 验证解压后的安装包可用 `python tools/smoke.py dist/QuantXZeMo-Windows-x64-v0.3.18`，Linux 换成对应目录。
- [代码分层与扩展](docs/architecture.md) 说明从哪里添加函数、行情或新执行能力。依赖信息和随附声明见 `THIRD_PARTY_NOTICES.txt`。

### 兼容范围

- 内置 13 份公式策略和 1 份联动分仓策略，支持评分、指标组合、条件分组、多周期确认、独立逐笔管理和通用分仓。部分模板仅供比较或曾在原回测中亏损，示例不代表收益承诺。旧版指标有对照测试，未承诺不同引擎的成交或收益逐笔一致。
- 一般策略无需校准。公式主动引用 `model_score` 才需要绑定对应的历史模型。当前内置 ETH A1 只保留无校准联动分仓版。修改过的模板、副本、已保存的历史版本、回测和任务快照均保留。
- 归档与公开行情有不同的数据覆盖。历史标记价、资金费或逐笔数据缺失时，请核对报告备注和模拟假设。当前 API 执行边界与验证范围见 [工作台说明](docs/workbench.md) 和 [验证记录](docs/verification.md)。
