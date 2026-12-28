export type Page = 'settings' | 'market' | 'templates' | 'indicators' | 'jobs' | 'reports' | 'ledger'
export interface Space {
  workspace: string
  username: string
}
export interface Access extends Space {
  admin: boolean
  home: string
  owner: string
  role: 'editor' | 'viewer'
}
export interface Instrument {
  exchange: string
  symbol: string
  tick_size: number
  lot_size: number
  contract_size: number
}
export interface Bar {
  ts: number
  visible_at?: number
  open: number
  high: number
  low: number
  close: number
  volume: number
  mark?: number
  liquidity_lots?: number
  funding_bps?: number
}
export interface News {
  occurred_at: number
  visible_at: number
  source: string
  title: string
  score: number
}
export interface Reference {
  id: string
  interval_secs: number
  delay_secs: number
  min_bars: number
  max_age_secs: number
}
export interface OpenInterest {
  ts: number
  value: number
  visible_at?: number
}
export interface Dataset {
  open_interest?: OpenInterest[]
  trade_from?: number
  references?: Record<string, Bar[]>
  version: string
  interval_secs: number
  bars?: Bar[]
  events?: News[]
  archive?: string
}
export interface Archive {
  id: string
  rows: number
  from: number
  to: number
  instrument: Instrument
  interval_secs: number
  sha256: string
}
export interface Indicator {
  id: string
  name: string
  expression: string
  pane: 'price' | 'separate'
}
export interface Condition {
  formula?: string
  group?: Group
  weight: number
}
export interface Group {
  mode: 'all' | 'any' | 'count' | 'score'
  threshold: number
  rows: Condition[]
}
export type GroupName = 'market' | 'long' | 'short' | 'exit_long' | 'exit_short'
export type SizingMethod =
  'lots' | 'ratio' | 'fixed' | 'margin' | 'expression' | 'loss' | 'kelly' | 'settled' | 'historical'
export interface Sizing {
  method: SizingMethod
  lots?: number
  pct?: number
  max_loss_pct?: number
  notional_usdt?: number
  expression?: string
  fraction?: number
  win_rate_pct?: number
  reward_risk?: number
  min_trades?: number
}
export interface Model {
  id: string
  version: string
  trained_until: number
  bias: number
  logistic: boolean
  features: { formula: string; weight: number }[]
}
export interface Strategy {
  format: string
  id: string
  name: string
  symbol: string
  period_secs: number
  timing: 'close' | 'intrabar'
  warmup: number
  clean_warmup: number
  first: boolean
  hedge: boolean
  confirm_samples: number
  indicators: Indicator[]
  groups: Record<GroupName, Group>
  leverage: number
  sizing: Sizing
  risk: {
    max_notional_usdt?: number | null
    long_share_pct?: number | null
    stop_long: string | null
    stop_short: string | null
    take_long: string | null
    take_short: string | null
    trailing: { activation: string; giveback: string } | null
    tighten: { when: string; limit: string }[]
    wick: string | null
    exit_on_opposite: boolean
    max_holding_secs: number | null
    daily_loss_pct: number | null
    loss_limit: number | null
    cooldown_secs: number
  }
  stages: {
    pilot_pct: number
    max_adds: number
    pullback_pct: number | null
    add_delay_secs: number
    reductions: { when: string; pct: number }[]
  }
  references?: Reference[]
  model: Model | null
  events: { sources: string[]; max_age_secs: number; require_fresh: boolean; freeze_secs: number } | null
}
export interface Simulation {
  capital: number
  fee_bps: number
  slippage_bps: number
  spread_bps: number
  maintenance_bps: number
  max_fill_lots: number | null
  latency_secs: number
}
export interface Basis {
  source: string
  scope: string
  points: { visible_at: number; wins: number; losses: number; win_r: number; loss_r: number }[]
}
export interface Ledger {
  workspace: string
  account: string
  exchange: string
  environment: 'paper' | 'recorded'
  symbol: string
  state: string
  samples: number
  last_ts: number | null
  cash: number
  fills: number
  pending: number
  long_lots: number
  short_lots: number
}
export interface Job {
  basis?: Basis
  format: string
  data: Dataset
  instrument: Instrument
  strategy: Strategy
  simulation: Simulation
}
export interface Inspection {
  open_interest_delays?: number[]
  warmup_bars: number
  warmup_secs: number
  nodes: number
  indicators: number
  extra_periods: number[]
}
export interface Summary {
  strategy_id: string
  strategy_name: string
  symbol: string
  samples: number
  signals: number
  orders: number
  fills: number
  closed_trades: number
  wins: number
  cash: number
  equity: number
  capital: number
  realized: number
  unrealized: number
  return_pct: number
  fees: number
  funding: number
  max_drawdown_pct: number
  long_lots: number
  short_lots: number
  pending: unknown[]
  start: number
  end: number
  engine_version: string
  model_version: string | null
  basis_source?: string
  data_version: string
  strategy_sha256: string
  tape_sha256: string
  maintenance_calls: number
}
export interface JobRow {
  batch: string | null
  parameters: Record<string, number | string | boolean> | null
  id: string
  name: string
  status: 'queued' | 'running' | 'completed' | 'failed' | 'cancelled'
  source_revision: number | null
  created: number
  started: number | null
  finished: number | null
  done: number
  total: number
  error: string | null
  summary: Summary | null
}
export interface Fill {
  signal_at: number
  visible_at: number
  order_id: number
  at: number
  price: number
  units: number
  fee: number
  side: 'long' | 'short'
  action: 'open' | 'add' | 'reduce' | 'close'
  lots: number
  realized: number
  remaining: number
  reason: string
}
export interface Point {
  ts: number
  equity: number
  close: number
  drawdown_pct: number
  cash: number
}
export interface Preview {
  signals: {
    ts: number
    visible_at: number
    side: 'long' | 'short'
    allowed: boolean
    estimate?: { closed: number; share: number | null }
  }[]
  fills: Fill[]
  equity: Point[]
  stride: number
}
export type AssetType = 'strategy' | 'indicators' | 'model'
export interface Entry {
  asset: string
  revision: number
  draft: boolean
  name: string
  created: number
  kind: AssetType
}
export interface Asset<T> {
  entry: Entry
  content: T
}
