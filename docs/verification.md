# QuantXZeMo 验收方法

使用独立的临时数据目录。不要使用生产交易所密钥。公开行情受网络和交易所窗口影响，固定输入的回放、账户异常和重启测试均可单独执行。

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

## 重点检查

- 盘中行情按新成交触发。分别验证 200 毫秒与 20 毫秒的最短评估间隔、重复成交过滤、断线重连、同秒多个信号、恢复后防重以及收盘指标只推进一次。
- 多周期策略验证参照行情延迟、过期缓存和单分钟缺口。仅在同一交易所、同一合约、连续且已收盘的一分钟数据齐全时聚合五分钟线。真实缺口未恢复时停止推进。
- 验证多账户任务独立、A3-1 与 D2-1 双向持仓、策略切换、账户位置稳定、重试收起旧异常、移除暂停或异常任务后保留流水，以及未决委托阻止更新。用固定响应区分交易所资产、合约和持仓模式问题。
- 使用离线响应测试 Bitget 模式与杠杆。覆盖全仓、逐仓双向、缺失权限、拒绝或延迟回读、同值免写、普通委托和保护单。比较不同保证金设置下的策略编译结果和成本，确保执行设置不会改变回测。
- 运行页检查桌面和窄屏布局、跟随最新、悬停、缩放和后台任务。对比指针事件与整张图表重绘次数，保持悬浮字段和指针所指 K 线一致。
- 只读、研究、共享工作区不允许实盘启停。校验过期、签名不符、参数变动、撤销授权和重放均被拒绝。浏览器回归覆盖登录、跨工作区隔离、一次性绑定与版本设置。
- 自动回测固定初始起点，比较多次追加与一次完整回放。检查退出网页后继续推进、进程重启恢复、输入归档复用和任务取消。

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
python tools/smoke.py dist/QuantXZeMo-Windows-x64-v0.3.15
python tools/runner_check.py --binary dist/QuantXZeMo-Windows-x64-v0.3.15/QuantXZeMo.exe
python tools/restart_check.py dist/QuantXZeMo-Windows-x64-v0.3.15
```

Linux x64 安装目标工具链和 musl 编译工具后运行

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl
python tools/package.py linux
python tools/smoke.py dist/QuantXZeMo-Linux-x64-v0.3.15
```

对比外部 SHA-256 与包内 `SHA256SUMS`。解压源码到新目录，再次构建，检查编译时依赖、静态资源和相对链接。跨版本测试可给 `tools/smoke.py` 追加 `--previous <旧版程序>`。签名与安装验证流程见[软件更新](updates.md)。模拟环境的回执不能证明真实交易所允许某个账户交易，也不能保证收益。
