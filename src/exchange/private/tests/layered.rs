//! Identical prices, quantities and fees must yield the same wallet after
//! decoding native execution reports as after consuming simulated prints.
use super::*;
use crate::{
    engine::layered::{
        Decisions, Entry,
        path::Reference,
        stream::{Edge, Flow, Paper, Portfolio, Trade},
    },
    strategy::layers::Profile,
};

fn settle(
    d: &Decisions<'_>,
    i: &Instrument,
    portfolio: &mut Portfolio,
    paper: &mut Paper,
    at: i64,
    price: f64,
) -> Result<()> {
    let venue = i.exchange.parse::<Venue>()?;
    let mode = PositionMode::required(d.cfg.hedge);
    let (idx, ticket) = portfolio.pending()[0];
    let o = &ticket.order;
    let flow = portfolio.leg(idx);
    let margin = MarginMode::Isolated;
    if o.action == Action::Close {
        let mut target = o.clone();
        target.reason = Reason::NetTarget;
        Request::net_exit(i, mode, margin, &target, "close", price)?;
    } else {
        Request::order(i, mode, margin, o, "ioc", price)?;
    }
    let want = paper
        .observe(
            d,
            flow,
            &mut Trade {
                micros: at * 1_000_000,
                price,
                units: 100.,
                first: false,
            },
        )?
        .unwrap();
    let mut raw = fill_reply(venue);
    let qty = o.remaining() as f64 * i.lot_size;
    let sign = if o.buy() { 1. } else { -1. };
    let side = if o.buy() { "buy" } else { "sell" };
    let row = if venue == Venue::Bitget {
        &mut raw["list"][0]
    } else {
        &mut raw[0]
    };
    // Fixture units are native contract counts for Gate/OKX, base units
    // for Bitget/Binance. The broker's accounting is in base units.
    match venue {
        Venue::Gate => {
            row["size"] = json!(sign * qty);
            row["close_size"] = json!(if o.action.increase() { 0. } else { sign * qty });
            row["price"] = json!(price);
            row["fee"] = json!(want.fee);
            row["create_time"] = json!(at);
        }
        Venue::Bitget => {
            row["side"] = json!(side);
            row["posSide"] = json!(mode.pos_side(o.side));
            row["tradeSide"] = json!(if o.action.increase() { "open" } else { "close" });
            row["execQty"] = json!(qty);
            row["execPrice"] = json!(price);
            row["feeDetail"][0]["fee"] = json!(want.fee);
            row["createdTime"] = json!(at * 1000);
        }
        Venue::Okx => {
            row["side"] = json!(side);
            row["posSide"] = json!(mode.pos_side(o.side));
            row["fillSz"] = json!(qty);
            row["fillPx"] = json!(price);
            row["fee"] = json!(-want.fee);
            row["fillTime"] = json!(at * 1000);
        }
        Venue::Binance => {
            row["side"] = json!(side.to_uppercase());
            row["positionSide"] = json!(mode.binance_side(o.side));
            row["qty"] = json!(qty);
            row["price"] = json!(price);
            row["commission"] = json!(want.fee);
            row["time"] = json!(at * 1000);
        }
    }
    let fills = receipts::parse(i, mode, o, "42", &raw, at)?;
    let actual = flow.exchange_report(d, &[fills[0].receipt.clone()], at as f64)?;
    assert_eq!(want.order_id, actual.order_id);
    assert!((want.value - actual.value).abs() < 1e-10);
    let mut mirror: Portfolio = serde_json::from_slice(&serde_json::to_vec(&portfolio)?)?;
    let simulated = mirror.accept(d, want)?;
    let exchange = portfolio.accept(d, actual)?;
    assert_eq!(simulated[0].point, exchange[0].point);
    assert_eq!(simulated[0].fills[0].fee, exchange[0].fills[0].fee);
    assert_eq!(
        simulated[0].fills[0].trade_net,
        exchange[0].fills[0].trade_net
    );
    assert_eq!(mirror.positions(), portfolio.positions());
    Ok(())
}

#[test]
fn native_receipts_and_simulation_share_both_sides_of_one_account() -> Result<()> {
    let p: Profile =
        serde_json::from_str(include_str!("../../../../tests/fixtures/calibrated.json"))?;
    for venue in VENUES {
        let mut i = fixture(venue).0;
        if matches!(venue, Venue::Gate | Venue::Okx) {
            i.lot_size = 1.;
            i.contract_size = if venue == Venue::Gate { 0.01 } else { 0.1 };
        }
        for hedge in [false, true] {
            let mut cfg = p.execution_modules.clone();
            cfg.hedge = hedge;
            cfg.protection.pilot_net = 0.1;
            cfg.protection.added_net = 0.15;
            cfg.context.venue = i.exchange.clone();
            cfg.context.tick_size = i.tick_size;
            cfg.context.lot_size = i.units();
            cfg.costs.simulation.latency_secs = 0;
            let d = Decisions::new(&cfg)?;
            let mut wallet = Portfolio::new(&d, Flow::new(&d, 60, 100., [[60., 100.]].into())?)?;
            let mut paper = Paper::default();
            let mut at = 100;
            for id in [1, 2] {
                let side = if id == 1 { -1 } else { 1 };
                let e = Entry {
                    id,
                    side,
                    at: at as f64,
                    quote: 100.,
                    mark: 100.,
                    atr: 1.,
                    features: [("edge".into(), 1.)].into(),
                };
                wallet.edge(
                    &d,
                    at as f64,
                    Edge::Admit(Reference {
                        entry: e,
                        stop_at: at as f64,
                        stop: 100. - 12. * f64::from(side),
                        units: 10,
                    }),
                )?;
                settle(&d, &i, &mut wallet, &mut paper, at, 100.)?;
                at += 1;
                if hedge && id == 1 {
                    continue;
                }
                if hedge {
                    assert_eq!(wallet.positions(), [4, 4]);
                }
                for close in if hedge { vec![1, 2] } else { vec![id] } {
                    for cumulative in [5, 10] {
                        wallet.edge(
                            &d,
                            at as f64,
                            Edge::Release {
                                id: close,
                                at: at as f64,
                                cumulative,
                            },
                        )?;
                        let side = wallet.pending()[0].1.order.side;
                        let price = if cumulative == 10 {
                            100. + side.sign() * 2.
                        } else {
                            100.
                        };
                        settle(&d, &i, &mut wallet, &mut paper, at, price)?;
                        at += 1;
                    }
                }
            }
            assert_eq!(wallet.positions(), [0, 0]);
            assert_eq!(wallet.stats().completed, 2);
            assert_eq!(wallet.stats().fills, 6);
        }
    }
    Ok(())
}
