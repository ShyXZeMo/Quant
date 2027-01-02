<div align="center">
  <img src="web/public/quantxzemo.png" width="100" height="100" alt="QuantXZeMo 火焰 K 线图标">
  <h1>QuantXZeMo</h1>
  <p><strong>面向 USDT 永续合约的多交易所量化工作台</strong></p>
  <p>用同一份策略编写交易规则、回放历史行情、核对模拟成交，并在授权账户上运行。</p>

  <a href="https://github.com/ShyXZeMo/Quant/releases/latest"><img alt="最新稳定版" src="https://img.shields.io/github/v/release/ShyXZeMo/Quant?label=release&amp;color=52944e"></a>
  <a href="https://github.com/ShyXZeMo/Quant/actions/workflows/verify.yml"><img alt="Windows 和 Linux 构建验证" src="https://github.com/ShyXZeMo/Quant/actions/workflows/verify.yml/badge.svg?branch=main"></a>

  <p>
    <a href="https://github.com/ShyXZeMo/Quant/releases/latest"><b>下载最新版本</b></a> ·
    <a href="docs/workbench.md">工作台指南</a> ·
    <a href="docs/qxs.md">策略语言</a> ·
    <a href="docs/operations.md">部署与备份</a> ·
    <a href="docs/mcp-setup.md">MCP 接入</a>
  </p>
</div>

![在工作台主图和成交列表中查看历史回测](docs/screenshots/interactive-backtest.png)

<p align="center"><sub>离线示例行情下的回测界面。图中成交均为模拟结果。</sub></p>

## 最新版本

**[v0.5.5](https://github.com/ShyXZeMo/Quant/releases/latest) · 策略源码、等比仓位与版本回看**

在[策略工作台](docs/workbench.md)用 [QXS](docs/qxs.md) 编写信号、首仓、追加、保护和退出规则。可按启动本金、当前权益、合约张数或名义金额计算仓位。精细分仓可选择基准本金、取整方式及名义上限。已有策略保留原有仓位设置。

通过 [MCP](docs/mcp-setup.md) 读取和校验源码，也可以直接回测草稿。回测研究支持搜索记录、按原配置重跑和恢复单条策略。成交流水按策略版本和任务查看。行情日志与异常提示集中在「监控与迭代」。[升级前请先核对任务与备份](docs/updates.md)。

## 从策略到成交

| 工作区 | 可以做什么 |
| --- | --- |
| [策略工作台](docs/qxs.md) | 用 QXS 或可视化编辑器组合指标和共享因子，设置多空条件、仓位和退出规则，保存可复核的版本。 |
| [行情配置](docs/market-sources.md) | 接入 Gate、Binance、OKX 和 Bitget，分别选择信号价格、成交量和持仓量来源，单独设置历史缺口的补齐顺序。 |
| [回测研究](docs/workbench.md) | 在 K 线上跟随模拟进度，缩放图表、定位成交。运行结束后检查开仓依据、费用、权益和回撤。 |
| [交易运行](docs/runtime-reliability.md) | 先用本地模拟账户演练，再按账户设置预算、杠杆和风险上限。交易所执行使用单独的授权与交易账本。 |

## 快速开始

从[最新稳定版](https://github.com/ShyXZeMo/Quant/releases/latest)下载对应系统的完整包和同名 `.sha256` 校验文件。安装包已包含工作台和运行程序。

| 系统 | 启动方法 |
| --- | --- |
| Windows x64 | 完整解压 Windows ZIP，保留同目录的 `web` 文件夹，双击 `QuantXZeMo.exe`。 |
| Linux x64 | 解压 Linux `.tar.gz`，进入程序目录，执行 `./quantxzemo web --no-open`。远程访问可使用 SSH 端口转发。 |

1. 打开[本地工作台](http://127.0.0.1:8787/)，注册工作区账号。第一次体验无需交易所密钥。
2. 在右上角切换到「示例行情 · 离线」，到「策略工作台」选择 `UT-A1`，设置 ETH 合约和回测区间。
3. 提交回测，在「回测研究」点选一笔交易定位到 K 线，查看开仓与平仓的时点。完成后可从「回测记录」重新打开报告。

> 示例行情仅用于熟悉操作。跨交易所价格、流动性、资金费和撮合方式都会影响结果。杠杆交易可能造成重大损失，启用执行前请复核账户、合约和风险上限。

### 在命令行核对一笔回测

在解压目录运行以下命令，输出目录应为新路径。Windows PowerShell 将 `./quantxzemo` 换成 `.\QuantXZeMo.exe`。

```sh
./quantxzemo backtest --offline --spec examples/rising.json --output result-long
./quantxzemo verify --report result-long
```

这个固定样例从 1,000 USDT 开始，已实现毛损益 17 USDT，手续费 0.621 USDT，期末权益应为 **1,016.379 USDT**，多空仓位均为零。更多示例见[策略与回放](docs/strategy.md)和[验收与复核](docs/verification.md)。

## 项目起源

QuantXZeMo 源自 Python 项目 **GateQuant**。早期交易台围绕 ETH 永续合约开发，逐步加入了多交易所接入、账户管理和交易复盘。为了让历史回测、持续模拟和实际交易共用一套规则，项目将策略计算和撮合迁入 Rust 引擎，并将常用指标整理成可复用的因子库。

原 GateQuant 的账户、密钥、账本和运行任务不会自动迁入。请为 QuantXZeMo 使用独立数据目录。现有工作区升级前请阅读[升级与恢复说明](docs/updates.md)。

## 从源码构建

本地构建依赖 Rust stable（2024 edition）、Node 24、npm、Python 3.11 或以上及系统 C/C++ 链接工具。Linux 的静态包另需 `musl-tools` 和 `rustup target add x86_64-unknown-linux-musl`。发布包启动不依赖 Python、Node 或 Rust。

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
- 使用 `python tools/smoke.py` 并传入解压目录可验证安装包。
- [代码分层与扩展](docs/architecture.md) 说明从哪里添加函数、行情或新执行能力。依赖信息和随附声明见 `THIRD_PARTY_NOTICES.txt`。
