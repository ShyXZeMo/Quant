"use strict";

function comparableReturn(metric) {
  if (metric.metric !== "formula_bps") {
    return ["btc_return_bps","target_return_bps","relative_return_bps"].includes(metric.metric) &&
      [5,15,30,60].includes(metric.lookback_minutes) ? [metric.metric,metric.lookback_minutes] : null;
  }
  if (typeof metric.formula !== "string" || typeof entryFormulaIssue !== "function" || entryFormulaIssue(metric.formula)) return null;
  // Strip only exact decimal coefficients of one. Number("1.000000000000000001") would round to one.
  const expression = metric.formula.replace(/\s/g,"").replace(/(^|[+-])0*1(?:\.0*)?\*/g,"$1").replace(/^\+/,"");
  const direct = /^(btc|target)\((5|15|30|60)\)$/.exec(expression);
  if (direct) return [direct[1]+"_return_bps",Number(direct[2])];
  const relative = /^target\((5|15|30|60)\)-btc\(\1\)$/.exec(expression) ||
    /^-btc\((5|15|30|60)\)\+target\(\1\)$/.exec(expression);
  if (relative) return ["relative_return_bps",Number(relative[1])];
  return ["formula_bps",metric.formula.trim()];
}

function duplicateFilterPairs(profile) {
  if (!profile?.signal_plan && !profile?.score_directions) return [];
  const library = new Map((profile.return_metrics || []).map(d => [d.id, d]));
  const first = new Map(), pairs = [];
  for (const [index, rule] of (profile.entry_factors || []).entries()) {
    const layer = rule.layer ?? "alpha";
    if ((rule.mode ?? "filter") !== "filter" || !["regime","alpha","execution"].includes(layer) ||
        !["both","long","short"].includes(rule.side) || !["lt","lte","gt","gte"].includes(rule.op) ||
        !Number.isFinite(rule.value) || !rule.name?.trim()) continue;
    const metric = rule.metric_id ? library.get(rule.metric_id) : rule;
    if (!metric) continue;
    const calculation = comparableReturn(metric);
    if (!calculation) continue;
    // All rows apply to the same signal path, using that path's close or its sampled quote.
    // Leave equivalent-looking aliases across layers, directions or different calculations alone.
    const key = JSON.stringify([layer,rule.side,...calculation,rule.op,rule.value]);
    if (first.has(key)) pairs.push({keep:first.get(key), remove:index, key});
    else first.set(key, index);
  }
  return pairs;
}

function renderDuplicateFilterActions(profile, locked) {
  const panel = $("duplicate-filter-actions");
  if (!panel) return;
  const protectedDraft = () => !state.draft || state.readOnly || state.profileBusy || editingDemo() ||
    (state.draft.id === "baseline" && !state.isNew);
  const pairs = locked || protectedDraft() ? [] : duplicateFilterPairs(profile);
  const rows = allFactorRows(), rules = profile?.entry_factors || [];
  const actions = pairs.filter(p => rows[p.keep] && rows[p.remove]);
  const signature = JSON.stringify([profile?.id, actions.map(p => [p.key, rules[p.keep].name, rules[p.remove].name,
    rows[p.keep].dataset.order, rows[p.remove].dataset.order])]);
  if (panel.dataset.signature === signature) return;
  panel.dataset.signature = signature;
  panel.hidden = !actions.length;
  panel.replaceChildren();
  if (!actions.length) return;
  panel.append(el("strong", "可移除的重复过滤条件"));
  for (const pair of actions) {
    const kept = rows[pair.keep], extra = rows[pair.remove];
    const line = el("div"), button = el("button", "移除重复条件", "text-link");
    const keepName = rules[pair.keep].name, removeName = rules[pair.remove].name;
    line.append(el("span", "保留「"+keepName+"」，可移除「"+removeName+"」。"), button);
    button.type = "button";
    button.setAttribute("aria-label", "移除重复条件「"+removeName+"」，保留「"+keepName+"」");
    button.onclick = () => {
      if (protectedDraft()) return;
      const current = readDraft(), visible = allFactorRows();
      if (current.id !== profile.id || !duplicateFilterPairs(current).some(p => p.key === pair.key &&
          visible[p.keep] === kept && visible[p.remove] === extra &&
          current.entry_factors[p.keep].name === keepName && current.entry_factors[p.remove].name === removeName)) return;
      extra.remove();
      state.dirty = true;
      formControls();
      const next = panel.querySelector("button") || $("save-profile");
      next?.focus();
    };
    panel.append(line);
  }
}

function branchConditionKey(c) {
  if (!c || !["rsi14","eth_return_bps","btc_return_bps","volume_ratio","atr_bps"].includes(c.field) ||
      !["lt","lte","gt","gte"].includes(c.op) || !Number.isFinite(c.value)) return null;
  return JSON.stringify([c.field,c.op,c.value]);
}

function duplicateBranchConfirmations(branch) {
  const confirmation = branch?.confirmation, indices = [];
  const sameEma = ["ema_pullback","ema_retest"].includes(branch?.rule) && confirmation?.rule === branch.rule;
  if (branch?.rule === "off" || confirmation?.rule !== "custom") return {sameEma,indices};
  const seen = new Set(branch.rule === "custom" ? (branch.conditions || []).map(branchConditionKey).filter(Boolean) : []);
  for (const [index, condition] of (confirmation.conditions || []).entries()) {
    const key = branchConditionKey(condition);
    if (key === null) continue;
    if (seen.has(key)) indices.push(index);
    else seen.add(key);
  }
  return {sameEma,indices};
}

function consolidationHints(profile, symbol, defaults) {
  const plan = profile?.signal_plan;
  if (!plan) return [];
  const scenes = {trend_up:"上涨", trend_down:"下跌", range:"震荡"};
  const sides = {long:"做多", short:"做空"};
  const stages = {regime:"市场状态识别", alpha:"交易信号过滤", execution:"提交前检查"};
  const fields = {btc_return_bps:"BTC 涨跌", eth_return_bps:"合约涨跌", atr_bps:"ATR 比例",
    volume_ratio:"成交量倍数", rsi14:"RSI14"};
  const operators = {lt:"<", lte:"≤", gt:">", gte:"≥"};
  const reverse = {lt:"gt", lte:"gte", gt:"lt", gte:"lte"};
  const notes = new Map();
  const add = (scope, message) => {
    if (!notes.has(message)) notes.set(message, new Set());
    notes.get(message).add(scope);
  };
  const label = c => fields[c.field] + " " + operators[c.op] + " " + c.value +
    (c.field.endsWith("_bps") ? " bps" : "");
  const same = (a,b) => a.op === b.op && a.value === b.value;
  const library = new Map((profile.return_metrics || []).map(metric => [metric.id, metric]));
  function returnTerm(rule) {
    const definition = rule.metric_id ? library.get(rule.metric_id) : rule;
    if (!definition || !Number.isFinite(rule.value) || !Object.hasOwn(operators, rule.op)) return null;
    let source, minutes, op = rule.op, value = rule.value;
    if (definition.metric === "btc_return_bps" || definition.metric === "target_return_bps") {
      source = definition.metric === "btc_return_bps" ? "btc" : "target";
      minutes = definition.lookback_minutes;
    } else if (definition.metric === "formula_bps") {
      // A canceled or zero-weight term still requires its own price samples.
      const m = /^\s*([+-]?)\s*(?:1(?:\.0*)?\s*\*\s*)?(btc|target)\s*\(\s*(5|15|30|60)\s*\)\s*$/.exec(definition.formula);
      if (!m) return null;
      source = m[2]; minutes = Number(m[3]);
      if (m[1] === "-") { op = reverse[op]; value = -value; }
    } else return null;
    return {source, minutes, op, value};
  }
  const globalRules = (profile.entry_factors || []).map(rule => ({rule, term:returnTerm(rule)}));
  const shock = profile.market_filters?.btc_shock_fraction ?? defaults?.btc_shock_fraction;
  const shockMode = profile.builtin_factors?.btc_shock || "inherit";
  const shockSide = profile.builtin_factors?.btc_shock_side || "both";
  const [decimal, exponent="0"] = String(shock).split(/e/i);
  const shockBps = Number(decimal+"e"+(Number(exponent)+4));
  for (const [scene, sceneName] of Object.entries(scenes)) for (const [side, sideName] of Object.entries(sides)) {
    const direction = plan.directions?.[scene];
    if (direction !== side && direction !== "both") continue;
    const route = plan.overrides?.[scene]?.[side] || plan.defaults?.[side];
    if (!route || route.rule === "off" || !route.confirmation) continue;
    const scope = sceneName+"·"+sideName, confirmation = route.confirmation;
    const duplicates = duplicateBranchConfirmations(route);
    if (duplicates.sameEma) {
      add(scope, "入场规则与附加确认使用相同的快 EMA 条件，只核对一次。");
    }
    if (confirmation.rule !== "custom") continue;
    const quote = route.boll?.signal_timing === "quote" && !/^(above|below)_/.test(route.boll.output);
    for (const [index,c] of (confirmation.conditions || []).entries()) {
      if (!branchConditionKey(c)) continue;
      if (duplicates.indices.includes(index)) add(scope, "「"+label(c)+"」在本方向的条件中重复，只核对一次。");
      if (!["btc_return_bps","eth_return_bps"].includes(c.field)) continue;
      const source = c.field === "btc_return_bps" ? "btc" : "target";
      if (source === "btc" && Number.isFinite(shock) && shock>0 && shockMode !== "off" &&
          (shockSide === "both" || shockSide === side)) {
        const publicCheck = {op:side === "long" ? "gt" : "lt", value:(side === "long" ? -1 : 1)*shockBps};
        if (same(c, publicCheck)) add(scope, "「"+label(c)+"」与公共 BTC 逆向门槛使用相同的已收盘 5 分钟窗口和边界。"+
          (shockMode === "observe" ? "公共项仅观察，附加确认会拦截。" : "公共项在市场检查阶段生效，附加确认在入场规则中判定。"));
      }
      for (const {rule, term} of globalRules) {
        if (!term || rule.mode === "off" || (rule.side !== side && rule.side !== "both")) continue;
        const sameSource = source === term.source;
        if (!sameSource && symbol !== "BTC_USDT") continue;
        const name = "「"+rule.name+"」", compare = "附加确认「"+label(c)+"」与"+name;
        if (term.minutes !== 5) {
          if (same(c,term)) add(scope, compare+"的回看窗口分别为 5 和 "+term.minutes+" 分钟。");
        } else if (quote) {
          if (same(c,term)) add(scope, compare+"分别取已收盘 5 分钟 K 线和盘中滚动中价。");
        } else if (same(c,term)) {
          const why = rule.mode === "observe" ? "仅记录观察值" : "在「"+stages[rule.layer || "alpha"]+"」阶段判定";
          add(scope, compare+"的已收盘窗口和比较边界相同。"+name+why+"。"+
            (sameSource ? "" : "合约涨跌与 BTC 涨跌仅在当前 BTC 合约上对应。"));
        } else if (term.value === c.value && ((term.op.startsWith("g") && c.op.startsWith("g")) ||
                   (term.op.startsWith("l") && c.op.startsWith("l")))) {
          add(scope, compare+"的阈值相同，等于阈值时通过结果不同。");
        }
      }
    }
  }
  return [...notes].map(([message, scopes]) => [...scopes].join("、")+"时，"+message);
}
