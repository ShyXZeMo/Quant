//! Unauthenticated public GET requests. A configured URL is never passed to the
//! exchange client. Resolve, check the entire answer and pin that answer for TLS.
use super::{Kind, Provider};
use crate::{exchange::venue::Venue, market::collector};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url, redirect::Policy};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{net::lookup_host, sync::Semaphore, time::timeout};

const TOKENS: &[&str] = &[
    "exchange", "base", "symbol", "contract", "period", "step", "start_s", "end_s", "start_ms",
    "end_ms", "last_s", "last_ms", "after_ms", "limit",
];

pub(super) const BINANCE_STREAM: &str = "wss://fstream.binance.com/market/ws";
const LIQUIDVISION_OI: &str = "https://liquidvision.app/api/v1/oi";

pub(super) fn validate(provider: &Provider) -> Result<()> {
    let template = &provider.url;
    if provider.kind == Kind::Stream {
        ensure!(
            provider.venue == Venue::Binance && template == BINANCE_STREAM,
            "收盘推送仅支持币安官方 USDⓈ-M WebSocket"
        );
        return Ok(());
    }
    ensure!(
        template.len() <= 768
            && template
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b":/-._~?{}=&,".contains(&c)),
        "地址只能包含公开的 HTTPS 路径、普通参数和已知变量"
    );
    let mut plain = template.clone();
    for k in TOKENS {
        plain = plain.replace(&format!("{{{k}}}"), "1");
    }
    ensure!(!plain.contains(['{', '}']), "接口地址包含不支持的变量");
    let host = template
        .strip_prefix("https://")
        .and_then(|s| s.split_once('/'))
        .map(|(authority, _)| authority.strip_suffix(":443").unwrap_or(authority))
        .context("请使用 HTTPS 公网域名，包含路径且只使用 443 端口")?;
    let parsed = Url::parse(&plain).map_err(|_| anyhow::anyhow!("接口地址无效"))?;
    let name = parsed.domain().context("接口仅接受公网域名")?;
    ensure!(
        host.eq_ignore_ascii_case(name)
            && name.len() <= 253
            && name.contains('.')
            && name.split('.').all(|label| (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'))
            && ![
                ".local",
                ".localhost",
                ".internal",
                ".lan",
                ".home",
                ".arpa",
                ".onion",
                ".invalid",
                ".test"
            ]
            .iter()
            .any(|s| name.ends_with(s)),
        "仅允许公网域名，不能设置账号、端口或内网地址"
    );
    let official = match name {
        "fapi.binance.com" | "data.binance.vision" => Some(Venue::Binance),
        "api.gateio.ws" | "api.gate.com" => Some(Venue::Gate),
        "openapi.okx.com" | "www.okx.com" => Some(Venue::Okx),
        "api.bitget.com" => Some(Venue::Bitget),
        _ => None,
    };
    ensure!(
        official.is_none_or(|v| v == provider.venue),
        "官方行情地址与所选交易所不符"
    );
    if name == "liquidvision.app" && parsed.path() == "/api/v1/oi" {
        ensure!(
            provider.kind == Kind::Snapshot
                && provider.columns.as_ref().is_some_and(|c| c.liquidvision()),
            "LiquidVision 快照请使用预设的交易所、合约、时间和基础币持仓量字段"
        );
    }
    for (k, v) in parsed.query_pairs() {
        let key = k.to_ascii_lowercase().replace(['-', '_'], "");
        ensure!(
            !key.is_empty()
                && key.len() <= 50
                && ![
                    "key",
                    "token",
                    "secret",
                    "pass",
                    "signature",
                    "auth",
                    "credential",
                    "cookie",
                    "session",
                    "bearer",
                    "apikey",
                    "accessid",
                    "jwt",
                    "header",
                    "proxy",
                    "redirect",
                    "url"
                ]
                .iter()
                .any(|s| key.contains(s))
                && key != "sig"
                && !v.contains("://")
                && v.len() <= 64,
            "仅支持免密公开行情，请移除凭证、转发地址或敏感参数"
        );
    }
    let has = |vars: &[&str]| vars.iter().any(|v| template.contains(v));
    if matches!(provider.kind, Kind::Candles | Kind::Interest) {
        ensure!(
            has(&["{start_s}", "{start_ms}"])
                && has(&["{end_s}", "{end_ms}", "{last_s}", "{last_ms}", "{after_ms}"]),
            "历史接口请使用起止时间变量"
        );
        ensure!(
            provider.kind != Kind::Candles || has(&["{period}", "{step}"]),
            "K 线接口须包含周期变量"
        );
    } else {
        ensure!(
            TOKENS[4..]
                .iter()
                .all(|k| !template.contains(&format!("{{{k}}}"))),
            "快照和合约接口不使用时间或分页变量"
        );
    }
    if provider.kind != Kind::Contracts && !has(&["{symbol}", "{contract}", "{base}"]) {
        ensure!(
            provider
                .columns
                .as_ref()
                .is_some_and(|m| !m.symbol.is_empty()),
            "请在地址或响应映射中指定合约"
        );
    }
    Ok(())
}

pub(super) struct Window<'a> {
    pub symbol: &'a str,
    pub period: &'a str,
    pub step: u32,
    pub start: i64,
    pub end: i64,
    pub limit: i64,
}

impl Window<'_> {
    pub(super) fn url(&self, p: &Provider) -> Result<String> {
        let contract = p.venue.contract(self.symbol)?;
        ensure!(
            self.period.bytes().all(|c| c.is_ascii_alphanumeric())
                && self.step > 0
                && (0..=253402300799).contains(&self.start)
                && (self.start..=253402300799).contains(&self.end),
            "公开数据区间无效"
        );
        Ok(p.url
            .replace("{exchange}", p.venue.id())
            .replace("{contract}", &contract)
            .replace("{symbol}", self.symbol)
            .replace("{base}", self.symbol.trim_end_matches("_USDT"))
            .replace("{period}", self.period)
            .replace("{step}", &self.step.to_string())
            .replace("{start_s}", &self.start.to_string())
            .replace("{end_s}", &self.end.to_string())
            .replace("{start_ms}", &(self.start * 1000).to_string())
            .replace("{end_ms}", &(self.end * 1000).to_string())
            .replace("{last_s}", &(self.end - 1).to_string())
            .replace("{last_ms}", &(self.end * 1000 - 1).to_string())
            .replace("{after_ms}", &(self.end * 1000 + 1).to_string())
            .replace("{limit}", &self.limit.to_string()))
    }
}

// Conservative IANA special-purpose exclusions. In particular, do not permit
// IPv4-mapped, NAT64, Teredo or 6to4 addresses that could tunnel into a LAN.
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 168, ..]
                | [192, 0, 0 | 2, ..]
                | [192, 88, 99, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, ..]
                | [203, 0, 113, ..]
                | [168, 63, 129, 16]
        ),
        IpAddr::V6(v) => {
            matches!(v.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    v.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

fn addresses(addrs: &[SocketAddr]) -> Result<()> {
    ensure!(
        (1..=32).contains(&addrs.len())
            && addrs.iter().all(|a| a.port() == 443 && public_ip(a.ip())),
        "域名解析结果包含非公网地址或不受支持的网络，已拒绝请求"
    );
    Ok(())
}

fn safe_error(e: anyhow::Error) -> anyhow::Error {
    if let Some(throttled) = e.downcast_ref::<collector::Throttled>() {
        return anyhow::anyhow!("{}", throttled);
    }
    if let Some(e) = e.downcast_ref::<reqwest::Error>() {
        if let Some(status) = e.status() {
            return anyhow::anyhow!("HTTP {}", status.as_u16());
        }
        if e.is_timeout() {
            return anyhow::anyhow!("请求超时");
        }
        if e.is_connect() {
            return anyhow::anyhow!("公开行情连接失败，请检查域名解析、TLS 和网络连通性");
        }
        if e.is_body() || e.is_decode() {
            return anyhow::anyhow!("接收行情响应时连接中断");
        }
        return anyhow::anyhow!("行情请求中断");
    }
    anyhow::anyhow!("响应过大或服务尝试重定向")
}

async fn pinned(url: String, large: bool) -> Result<Vec<u8>> {
    let parsed = Url::parse(&url).map_err(|_| anyhow::anyhow!("地址无效"))?;
    let host = parsed.domain().context("缺少公网域名")?;
    let addrs = lookup_host((host, 443))
        .await
        .map_err(|_| anyhow::anyhow!("无法解析地址"))?
        .collect::<Vec<_>>();
    addresses(&addrs)?;
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .resolve_to_addrs(host, &addrs)
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .user_agent(concat!("QuantXZeMo/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| anyhow::anyhow!("公开行情客户端初始化失败"))?;
    collector::get_bounded(&client, &url, if large { 8 } else { 2 })
        .await
        .map_err(safe_error)
}

pub(super) async fn read(p: &Provider, query: &Window<'_>) -> Result<Vec<u8>> {
    static READERS: Semaphore = Semaphore::const_new(4);
    validate(p)?;
    if p.kind == Kind::Stream {
        bail!("收盘推送不支持 HTTP 查询")
    }
    let url = query.url(p)?;
    let _slot = READERS.acquire().await?;
    // Like the fixed exchange feeds, the built-in snapshot has no dynamic
    // target, path or query. Support deployments with managed DNS here only.
    // Any edit, including adding a parameter, uses the vetted, pinned client.
    if p.kind == Kind::Snapshot && p.url == LIQUIDVISION_OI {
        use crate::workbench::quotes;
        let read = || quotes::live_tail(LIQUIDVISION_OI.to_owned());
        return match read().await {
            Err(e) if quotes::temporary(&e) => {
                tokio::time::sleep(Duration::from_millis(650)).await;
                read().await.map_err(safe_error)
            }
            other => other.map_err(safe_error),
        };
    }
    timeout(
        Duration::from_secs(10),
        pinned(url, p.kind == Kind::Contracts),
    )
    .await
    .context("行情域名解析或连接超时")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_special_addresses_even_mixed_with_public_dns() -> Result<()> {
        let ok = "1.1.1.1:443".parse::<SocketAddr>()?;
        addresses(&[ok, "[2606:4700:4700::1111]:443".parse()?])?;
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.128.1",
            "192.168.0.1",
            "169.254.169.254",
            "100.100.100.200",
            "168.63.129.16",
            "192.0.2.1",
            "255.255.255.255",
            "198.19.1.1",
            "::ffff:127.0.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
            "64:ff9b::a00:1",
            "2001:db8::1",
            "2002:7f00:1::1",
        ] {
            assert!(
                addresses(&[ok, SocketAddr::new(ip.parse()?, 443)]).is_err(),
                "{ip}"
            );
        }
        Ok(())
    }
}
