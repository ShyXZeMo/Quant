use anyhow::Result;
use quantxzemo::{
    market::EventCursor,
    strategy::events::{FactorConfig, FactorTape},
};
use serde_json::{Value, json};

fn tape(v: Value) -> Result<FactorTape> {
    Ok(serde_json::from_value::<FactorConfig>(v)?
        .compile()?
        .factors
        .unwrap())
}
fn source() -> Value {
    json!({"halt":80,"weight_mode":"total","rules":[
    {"source":"Archive","match":"非农|Jobs","exclude":"修订","score":"-50 * surprise / sigma","risk":80,"confidence":80,"weight":3,"ttl":60,"half":10},
    {"source":"Archive","match":"利率","exclude":"","score":"10","risk":10,"confidence":60,"weight":1,"ttl":30,"half":0}],
    "archive":{"start":10000,"end":20000,"items":[
        {"published":10500,"seen":10600,"title":"jobs 公布 15 预期 10","sigma":5},
        {"published":10530,"seen":10630,"title":"非农修订"},
        {"published":14600,"seen":14620,"title":"非农缺少数据"}
    ]}})
}

#[test]
fn visibility_half_life_and_missing_values() -> Result<()> {
    let t = tape(source())?;
    assert_eq!(t.items.len(), 2);
    let mut c = EventCursor::default();
    assert!(c.factors(&t, 9999).blocked);
    assert_eq!(c.factors(&t, 10599).event_count, Some(0.));
    let current = c.factors(&t, 10600);
    assert!(current.blocked);
    assert_eq!(current.status, "risk");
    assert_eq!(current.event_score, Some(-30.));
    assert_eq!(current.event_surprise, Some(5.));
    let mut restored: EventCursor = serde_json::from_slice(&serde_json::to_vec(&c)?)?;
    let later = restored.factors(&t, 11200);
    assert_eq!(later.event_score, Some(-15.));
    assert_eq!(later.event_age, Some(10.));
    assert!(!restored.factors(&t, 14200).blocked);
    let missing = restored.factors(&t, 14620);
    assert_eq!(missing.event_score, None);
    assert_eq!(missing.status, "incomplete");
    assert!(missing.blocked);
    assert!(restored.factors(&t, 20000).blocked);
    Ok(())
}

#[test]
fn official_archive_delays_are_applied_before_matching() -> Result<()> {
    let mut cfg = source();
    cfg["rules"].as_array_mut().unwrap().pop();
    cfg["rules"][0]["source"] = json!("BLS-CPI");
    cfg["rules"][0]["match"] = json!("CPI");
    cfg["delay"] = json!(300);
    cfg.as_object_mut().unwrap().remove("archive");
    let t = tape(cfg)?;
    let row = t.items.iter().find(|r| r.published > t.from).unwrap();
    assert_eq!(row.seen, row.published + 300);
    assert!(row.score.is_some());
    assert_eq!(
        EventCursor::default().factors(&t, row.seen - 1).event_count,
        Some(0.)
    );
    assert_eq!(
        EventCursor::default().factors(&t, row.seen).event_count,
        Some(1.)
    );
    Ok(())
}

#[test]
fn invalid_clock_keywords_and_unknown_expressions_are_rejected() {
    let mut c = source();
    c["archive"]["items"][0]["seen"] = json!(10400);
    assert!(tape(c).is_err());
    let mut c = source();
    c["rules"][0]["match"] = json!("  | ");
    assert!(tape(c).is_err());
    let mut c = source();
    c["rules"][0]["score"] = json!("IF(1,1,future_price)");
    assert!(tape(c).is_err());
}
