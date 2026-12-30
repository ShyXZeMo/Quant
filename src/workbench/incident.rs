//! Classify persisted failures for operators. Only fixed text crosses MCP.
//! These codes never decide whether an account may trade or be restarted.
use super::paper::Task;
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Diagnostic {
    code: &'static str,
    summary: &'static str,
    check: &'static str,
    needs_reconciliation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    gate: Option<crate::exchange::private::GateRejection>,
}
impl Task {
    /// Retrieve the exact review, never the credentials or a current balance.
    /// A review consumed for another generation cannot describe this attempt.
    pub(crate) async fn settings_review(
        &self,
        db: &crate::storage::Store,
        workspace: &str,
    ) -> Option<serde_json::Value> {
        if !self.remote || self.state != "failed" || self.workspace != workspace {
            return None;
        }
        let row: sqlx::types::Json<crate::exchange::private::Adjustment> = sqlx::query_scalar(
            "SELECT c.proposal FROM desk_contract_switches c
             JOIN desk_tasks t ON t.id=c.task_id
             JOIN desk_live_reviews r ON r.task_id=t.id AND r.generation=t.generation
                AND r.workspace=t.workspace AND r.source_id=t.source_id AND r.account_id=t.account_id
             WHERE t.id=? AND t.workspace=? AND t.generation=? AND t.account_id=? AND t.symbol=?
                AND t.remote=1 AND t.state='failed' AND c.consumed IS NOT NULL"
        ).bind(&self.id).bind(workspace).bind(self.generation).bind(&self.account_id)
            .bind(&self.symbol).fetch_optional(&db.app).await.ok()??;
        (row.account_id == self.account_id && row.symbol == self.symbol)
            .then(|| row.review_summary())
    }

    pub(crate) fn diagnostic(&self) -> Option<Diagnostic> {
        diagnostic(&self.state, self.error.as_deref())
    }
}

fn diagnostic(state: &str, message: Option<&str>) -> Option<Diagnostic> {
    if !matches!(state, "failed" | "reconcile") {
        return None;
    }
    let e = message.unwrap_or_default();
    let has = |terms: &[&str]| terms.iter().any(|s| e.contains(s));
    let gate = crate::exchange::private::gate_rejection(e);
    let (code, summary, check) = if gate.is_some() || has(&["交易所设置未核对通过"]) {
        if gate
            .as_ref()
            .is_some_and(|g| g.operation == "position_mode")
        {
            (
                "position_mode_setting",
                "Gate 持仓模式切换未通过",
                "核对当前持仓模式、全部合约的持仓和未完成委托。",
            )
        } else if has(&["设置合约杠杆", "目标杠杆超出"]) {
            (
                "leverage_setting",
                "Gate 合约杠杆设置未通过",
                "核对合约当前保证金模式、两侧杠杆与允许的风险档位。不要重复提交设置。",
            )
        } else if has(&["切换保证金模式"]) {
            (
                "margin_setting",
                "Gate 保证金模式切换未通过",
                "先核对原有持仓、挂单和合约当前的逐仓或全仓模式。",
            )
        } else if has(&["读取合约设置", "交易所回读与目标"]) {
            (
                "setting_readback",
                "交易所设置回读未通过",
                "请核实合约两侧的实际设置，不能仅凭修改回执继续。",
            )
        } else {
            (
                "contract_setting",
                "交易所设置复核未完成",
                "启动阶段未下单。先核对已确认的修改、合约当前保证金模式和两侧杠杆。",
            )
        }
    } else if has(&["保护单", "条件单", "保护委托", "保护限价", "止损未确认"]) {
        (
            "protection",
            "保护委托核对异常",
            "立即核对交易所每侧仓位和保护委托的方向、数量与触发价。",
        )
    } else if has(&["执行端网络连接异常", "执行端读写超时"]) {
        (
            "connection",
            "执行端连接或读写超时",
            "检查网络、交易所响应及本地读写，先核对未确认的交易所委托。",
        )
    } else if has(&["执行端重启", "执行端异常中断", "运行任务异常中断"]) {
        (
            "interrupted",
            "执行端或任务中断",
            "检查进程重启、资源占用和服务日志。",
        )
    } else if has(&[
        "资金费尚未发布",
        "缺少历史资金费",
        "资金费率未覆盖",
        "资金费接口未就绪",
        "交易所没有已结算的资金费",
    ]) {
        (
            "funding_publication",
            "交易所资金费尚未核实",
            "核对该期资金费流水。旧版会因等待费率中断收盘。",
        )
    } else if has(&[
        "资金费流水",
        "资金费入账",
        "资金费金额",
        "资金费持仓",
        "资金费市场",
        "待结算资金费记录",
    ]) {
        (
            "funding_integrity",
            "资金费与账本不一致",
            "核对结算时点、执行合约、原仓位和资金费流水。",
        )
    } else if has(&[
        "可用保证金",
        "维持保证金",
        "名义上限",
        "风险额度",
        "触及参照止损",
        "可用余额",
        "开仓资金",
    ]) {
        ("risk", "执行风险限制", "检查保证金、名义额度和止损条件。")
    } else if has(&["持仓量", "open_interest"]) {
        (
            "open_interest",
            "持仓量缺失或延迟",
            "检查各持仓量来源的最新完整时段及可用历史，保留原始时间。",
        )
    } else if has(&[
        "仓位",
        "持仓不是",
        "交易所持仓",
        "实际持仓",
        "重复方向",
        "普通委托",
        "其他委托",
        "未成交委托",
    ]) {
        (
            "inventory",
            "持仓或挂单核对不一致",
            "逐侧核对成交、合约、仓位和未完成的委托。",
        )
    } else if has(&[
        "回执",
        "尚未取得成交",
        "未完整成交",
        "未完全成交",
        "拒绝委托",
        "拒绝下单",
        "交易所拒绝",
        "撤单",
        "委托未确认",
    ]) {
        (
            "execution",
            "委托或成交回执异常",
            "先按委托编号核对交易所的受理、成交和撤单记录，避免重复下单。",
        )
    } else if has(&[
        "交易所设置",
        "账户身份",
        "账户交易环境",
        "核对已失效",
        "杠杆",
        "持仓模式",
        "合约规格",
        "合约精度",
        "授权",
        "账户验证",
        "密钥",
        "签名",
        "合约与任务",
        "保证金模式",
    ]) {
        (
            "account",
            "账户或合约校验未通过",
            "核对账户身份、交易环境、合约规格、持仓模式、杠杆和授权。",
        )
    } else if has(&[
        "账本",
        "存储",
        "sqlite",
        "数据库",
        "执行端存储",
        "目录已禁用",
    ]) {
        (
            "journal",
            "账本或存储不可用",
            "检查磁盘空间、写权限、占用和账本完整性，保留原始流水。",
        )
    } else if has(&["过期", "超出已观察时间", "迟到", "延迟超限"]) {
        (
            "stale",
            "行情或信号已过期",
            "检查主机时间、网络延迟和数据补读用时，过期信号不能补发。",
        )
    } else if has(&[
        "逐笔",
        "首价",
        "首笔成交",
        "成交时间倒退",
        "乱序",
        "行情重连",
        "订阅积压",
    ]) {
        (
            "trade_stream",
            "逐笔成交不连续",
            "核对成交序号、首价和重连后的补读覆盖。",
        )
    } else if has(&["标记价", "标记价格"]) {
        (
            "mark",
            "标记价格不完整",
            "检查执行交易所的标记价格和收盘时间。",
        )
    } else if has(&[
        "收盘",
        "采样",
        "行情",
        "K 线",
        "关联市场",
        "预热",
        "数据源",
        "限流",
        "HTTP",
        "超时",
        "连接",
        "订阅已关闭",
    ]) {
        (
            "market",
            "行情或依赖数据未通过核验",
            "检查主行情、参考行情、接口可用性及采样连续性。",
        )
    } else if e.is_empty() && state == "reconcile" {
        (
            "review",
            "交易所任务等待核对",
            "查看最近的委托、成交和交易所账户状态。",
        )
    } else {
        (
            "other",
            "任务未能继续",
            "在运行页查看完整错误和最近一次成功采样时间。",
        )
    };
    Some(Diagnostic {
        code,
        summary,
        check,
        needs_reconciliation: state == "reconcile",
        gate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_verified_gate_settings_fields_cross_the_agent_boundary() {
        let read = |msg: &str| serde_json::to_value(diagnostic("failed", Some(msg))).unwrap();
        let response = read(
            "交易所设置未核对通过。Gate 主网 · 设置合约杠杆（HTTP 400 · INVALID_PARAM_VALUE）account-private-value",
        );
        assert_eq!(
            response["gate"],
            serde_json::json!({"http_status":400,"operation":"leverage","label":"INVALID_PARAM_VALUE"})
        );
        assert!(!response.to_string().contains("account-private-value"));
        let old =
            read("交易所设置未核对通过，已停止启动，未下单。Gate 主网 · 合约操作（HTTP 400）");
        assert_eq!(
            old["gate"],
            serde_json::json!({"http_status":400,"operation":"contract"})
        );
        let unknown = read("Gate 模拟盘 · 读取合约设置（HTTP 403 · INVALID_KEY secret）");
        assert_eq!(
            unknown["gate"],
            serde_json::json!({"http_status":403,"operation":"readback"})
        );
        assert!(!unknown.to_string().contains("secret"));
        for msg in [
            "Gate 主网 · 设置合约杠杆（HTTP 1000）",
            "Gate 主网 · 未知内容（HTTP 400）",
            "Gate 主网 · 合约操作（HTTP 400）",
            "Gate 主网 · 设置合约杠杆（HTTP 400 · FORBIDDEN",
        ] {
            assert!(read(msg).get("gate").is_none());
        }
    }
    #[test]
    fn guidance_is_redacted_and_cannot_downgrade_reconciliation() {
        for (input, code) in [
            (
                "无法取得完整收盘数据: 本期资金费尚未发布，不能跳过该次结算",
                "funding_publication",
            ),
            ("交易所设置与策略不一致，或核对已失效", "account"),
            (
                "交易所设置未核对通过，已停止启动，未下单。Gate 主网 · 合约操作（HTTP 400）",
                "contract_setting",
            ),
            (
                "交易所设置未核对通过。Gate 主网 · 设置合约杠杆（HTTP 400 · INVALID_PARAM_VALUE）",
                "leverage_setting",
            ),
            (
                "交易所设置未核对通过。Gate 主网 · 切换保证金模式",
                "margin_setting",
            ),
            (
                "交易所设置未核对通过。Gate 主网 · 读取合约设置",
                "setting_readback",
            ),
            ("保护单未确认，请立即核对交易所仓位和止损", "protection"),
            ("行情已过期，停止提交委托", "stale"),
            ("可用保证金或持仓模式变化", "risk"),
            ("逐笔补读超时", "trade_stream"),
            ("执行端重启，请对账后重新确认", "interrupted"),
            ("委托已受理，尚未取得成交，请核对交易所", "execution"),
            ("持仓量中断于 00:00", "open_interest"),
            ("执行端存储暂时不可用", "journal"),
            ("执行端网络连接异常", "connection"),
        ] {
            let message = format!("{input} account-private-value");
            let d = diagnostic("reconcile", Some(&message)).unwrap();
            assert_eq!(d.code, code);
            assert!(d.needs_reconciliation);
            assert!(
                !serde_json::to_string(&d)
                    .unwrap()
                    .contains("account-private-value")
            );
            assert!(
                !diagnostic("failed", Some(input))
                    .unwrap()
                    .needs_reconciliation
            );
            assert!(diagnostic("running", Some(input)).is_none());
        }
        assert_eq!(diagnostic("reconcile", None).unwrap().code, "review");
        assert!(diagnostic("stopped", None).is_none());
    }
}
