//! CLI grammar and platform defaults, shared by every command.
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
    /// 将一致快照保存到独立的新目录
    Backup {
        #[arg(long)]
        output: PathBuf,
        /// 在受保护的备份中包含账号、密码验证值和只读授权，始终排除登录会话
        #[arg(long)]
        include_accounts: bool,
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
        /// 私有逐笔归档目录。指定时 spec 为工作台校准策略 JSON
        #[arg(long)]
        input: Option<PathBuf>,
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
    /// 验证报告中全部文件的校验值
    Verify {
        #[arg(long)]
        report: PathBuf,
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
