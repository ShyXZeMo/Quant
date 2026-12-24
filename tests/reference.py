"""Optional one-time parity fixture generation. No imports from any trading service."""

import json
import sys
from pathlib import Path
from types import SimpleNamespace

root = Path(sys.argv[1]).resolve()
sys.dont_write_bytecode = True
sys.path.insert(0, str(root))
from gatequant.indicator_series import IndicatorLibrary

out = Path(__file__).resolve().parent / "fixtures"
out.mkdir(exist_ok=True)
for file in ("eth-a3-1-factors.json", "eth-a1-margin-200.json"):
    (out / file).write_bytes((root / "config" / file).read_bytes())

definitions = json.loads((out / "eth-a3-1-factors.json").read_bytes())["profile"]["rules"][
    "indicator_library"
]
variants = {
    "trail1": "UTTRAIL(1, 6)",
    "side1": "UTCROSS(trail1, 1)",
    "hull144": "HULL(144)",
    "stc1": "STC(7,4,10,0.5)",
    "turn1": "STCTURN(stc1,25,75)",
    "supertrend": "STDIR(12,2.5)",
    "rel": "RSI(c,10)",
    "qqe": "QQETRAIL(rel,3)",
    "ma": "SMA(c,21)",
    "dev": "STD(c,16)",
    "average": "EMA(c,7)",
    "rising": "CROSS(c,ma)",
    "lag": "REF(c,5)",
    "ratio": "IF(close > ma, ma / close, 0)",
}
definitions.extend({"id": key, "name": key, "expression": expr} for key, expr in variants.items())
bars = []
for i in range(400):
    o = 2000 + (i * 7 % 29) * 0.27
    c = o + (i * 17 % 13 - 6) * 0.11
    bars.append(
        SimpleNamespace(open=o, high=max(o, c) + 0.18, low=min(o, c) - 0.31, close=c, volume=i * 7)
    )
values = IndicatorLibrary.parse(definitions).series(bars)
(out / "legacy-series.json").write_text(
    json.dumps(
        {"indicators": definitions, "values": values},
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
    ),
    encoding="utf-8",
)

# This profile has no events. Isolate optional external feed modules and test only
# the old pure compiler/evaluator on synthetic condition boundary values.
sys.modules["gatequant.event_factors"] = SimpleNamespace(OUTPUTS=(), INPUTS=())
from gatequant import factor_rules as rules

model = json.loads((out / "eth-a3-1-factors.json").read_bytes())["profile"]["rules"]
assert "events" not in model
compiled = rules.compile_rules(model)
ids = [item["id"] for item in model["indicator_library"]]
expected = []
for i in range(72):
    cur = {"ut_signal": (-1, 0, 1)[i % 3], "hull_signal": (-1, 0, 1)[i // 3 % 3]}
    prev = {"price_close": 99 if i % 2 else 101, "ut_trail": 100}
    clean = {
        "atr_pct": (0.29, 0.30, 0.31, None)[i // 9 % 4],
        "floor48": 95 + i % 4,
        "ceiling48": 103 + i % 4,
    }
    hourly = {"atr_value": 0.1 * (i % 7 + 1)}
    frame = {
        key: [values.get(k) for k in ids]
        for key, values in [("cur", cur), ("prev", prev), ("bar", clean), ("hour", hourly)]
    }
    state = {
        "entry": 100,
        "gain": 16 if i >= 36 else 15.999,
        "age": i * 4,
        "side": 1,
        "deviation": 1 if i % 2 else 1.01,
    }
    groups = []
    for key in rules.GROUPS:
        result = rules.assess(compiled["groups"][key], frame, state, empty=key == "market")
        groups.append(None if result["missing"] else result["passed"])
    risk = [
        rules.evaluate(compiled["risk"][key], frame, state)
        for key in ("size", "stop_long", "stop_short", "activation", "giveback", "wick")
    ]
    stages = [
        [rules.evaluate(r[key], frame, state) for key in ("when", "limit")]
        for r in compiled["stages"]
    ]
    expected.append(
        {"frame": frame, "state": state, "groups": groups, "risk": risk, "stages": stages}
    )
(out / "legacy-groups.json").write_text(
    json.dumps(expected, allow_nan=False, separators=(",", ":")), encoding="utf8"
)
