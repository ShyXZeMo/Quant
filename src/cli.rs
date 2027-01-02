//! CLI grammar and platform defaults, shared by every command.
pub mod script;
mod trader;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "quantxzemo",
    about = "QuantXZeMo · 策略研究与模拟执行",
    version
)]
pub struct Cli {
    #[arg(long, global = true, env = "QUANTXZEMO_DATA")]
    pub data: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// 在 HTTPS 反向代理后托管站点、执行端与签名更新（Linux）
    #[cfg(target_os = "linux")]
    Deploy(quantxzemo::api::Deploy),
    /// 备份账号以外的工作区、策略、账本及回测结果，可选包含账号或全部行情
    Backup {
        #[arg(long)]
        output: PathBuf,
        /// 在受保护的备份中包含账号、密码验证值和只读授权，始终排除登录会话
        #[arg(long)]
        include_accounts: bool,
        /// 与升级备份相同，仅保留业务数据和回测汇总，排除行情、成交明细和曲线
        #[arg(long, conflicts_with = "full")]
        summary_only: bool,
        /// 保留独立行情、逐笔及预热归档，适合离线逐根复盘或活动任务
        #[arg(long)]
        full: bool,
    },
    /// 校验并恢复到空目录，执行端默认禁用
    Restore {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// 校验备份的清单、文件和数据库完整性
    CheckBackup {
        #[arg(long)]
        from: PathBuf,
    },
    /// 运行工作台和默认单任务队列
    Web {
        #[arg(long, default_value = "127.0.0.1:8787", env = "QUANTXZEMO_LISTEN")]
        listen: std::net::SocketAddr,
        #[arg(long)]
        web_dir: Option<PathBuf>,
        #[arg(long)]
        no_open: bool,
        #[arg(long)]
        no_worker: bool,
        /// 使用独立 runner 进程管理策略执行
        #[arg(long)]
        no_runner: bool,
    },
    /// 独立托管运行页任务，本地模拟可断点续跑，实盘默认关闭
    Runner,
    /// 独立模拟交易端。可提供录制回执，不包含真实下单
    Trader(trader::TraderArgs),
    /// 独立运行后台任务队列
    Worker {
        #[arg(long)]
        once: bool,
    },
    /// 采集并共享已收盘的公开永续行情。指定 response 时只读本地文件
    Collect {
        #[arg(long)]
        instrument: PathBuf,
        #[arg(long)]
        interval_secs: u32,
        #[arg(long)]
        count: u32,
        #[arg(long)]
        end: Option<i64>,
        #[arg(long, requires = "end")]
        response: Option<PathBuf>,
    },
    /// 将事件 JSON 数组加入公开事件库
    Events {
        #[arg(long)]
        file: PathBuf,
    },
    /// 仅用公开收盘行情推进本机组件的校准状态，不连接交易账户
    Calibrate {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        input: PathBuf,
    },
    /// 从独立快照离线回放
    Backtest {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        offline: bool,
        /// 私有逐笔归档目录。指定时 spec 可为精细分仓 QXS 源码或策略 JSON
        #[arg(long)]
        input: Option<PathBuf>,
        /// 覆盖 QXS 输入，name=value，可重复指定
        #[arg(long, requires = "input")]
        param: Vec<String>,
        /// QXS 使用的因子库快照
        #[arg(long, requires = "input")]
        factors: Option<PathBuf>,
        /// UTC 秒，默认使用归档完整范围
        #[arg(long, requires = "input")]
        from: Option<i64>,
        #[arg(long, requires = "input")]
        until: Option<i64>,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        resume: Option<PathBuf>,
    },
    /// 串行扫描参数网格，生成每组报告和汇总表
    Scan {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        grid: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// 从离线回放导出各因子、方向、风控与委托计数
    Trace {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        output: PathBuf,
        /// 逐采样记录，默认仅保留主周期收盘
        #[arg(long)]
        all_samples: bool,
    },
    /// 验证报告中全部文件的校验值
    Verify {
        #[arg(long)]
        report: PathBuf,
    },
    /// 编译 QXS 策略，默认导出工作台可直接导入的 JSON
    Compile {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
        /// 使用 name=value 覆盖输入，可重复指定
        #[arg(long, value_name = "NAME=VALUE")]
        param: Vec<String>,
        /// 使用指定因子库快照代替出厂库（不写入工作区）
        #[arg(long)]
        factors: Option<PathBuf>,
        /// 导出原生执行快照与模拟成本
        #[arg(long)]
        native: bool,
        /// 复用任务的行情与合约精度，按脚本的策略和成本生成完整离线任务
        #[arg(
            long,
            value_name = "JOB",
            conflicts_with = "native",
            requires = "output"
        )]
        market: Option<PathBuf>,
    },
    /// 导出可编辑 QXS 源码并校验执行计划和成本
    Source {
        #[arg(long, required_unless_present = "preset", conflicts_with = "preset")]
        file: Option<PathBuf>,
        #[arg(long, required_unless_present = "file")]
        preset: Option<String>,
        /// 匹配自定义因子库快照，未匹配的公式作为本地定义导出
        #[arg(long)]
        factors: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// 校验并转换策略，拒绝不兼容的旧字段
    Import {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// 检查原生策略、导入结果、旧因子或完整任务的编译结果与预热期
    Validate {
        #[arg(long)]
        strategy: PathBuf,
    },
    /// 将 CSV 行情或内联样本归档，并生成引用归档的任务
    Archive {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        csv: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
}

pub fn default_data() -> PathBuf {
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(path).join("QuantXZeMo/data");
    }
    #[cfg(not(windows))]
    if let Some(path) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".local/share")))
    {
        return path.join("quantxzemo");
    }
    PathBuf::from("data")
}
