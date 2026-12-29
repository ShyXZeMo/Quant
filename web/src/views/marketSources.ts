export const venues = { binance: '币安', gate: 'Gate', okx: 'OKX', bitget: 'Bitget' }
export const kinds = {
  candles: '收盘 K 线',
  interest: '持仓量历史',
  contracts: '合约规格',
  snapshot: '持仓量快照',
  stream: '币安收盘推送',
}
export const modes = { preferred: '优先', fallback: '备用', disabled: '已停用' }
export type Venue = keyof typeof venues
export type Kind = keyof typeof kinds
export type Mode = keyof typeof modes
export type Columns = {
  rows: string
  symbol: string
  time: string
  exchange: string
  unit: 'millis' | 'seconds'
  open_time: boolean
  open: string
  high: string
  low: string
  close: string
  volume: string
  value: string
}
export type Provider = {
  name: string
  kind: Kind
  venue: Venue
  mode: Mode
  symbols: string[]
  url: string
  columns?: Columns
}
export type Config = { providers: Provider[]; connected: boolean }
export type Status = {
  revision: number
  config: Config
  health: {
    last: { checked: number; ok: boolean; message: string } | null
    observations: { symbol: string; count: number; first: number | null; last: number | null }[]
  }[]
}
export type Reading = {
  symbol: string
  venue: Venue
  latency_ms: number
  ts?: number
  checked: number
  age_s?: number
  value?: number
  close?: number
  closed?: boolean
  points?: number
  tick_size?: number
  contract_size?: number
  lot_size?: number
}
export const channels = ['candles', 'interest', 'contracts'] as const
export function channel(k: Kind) {
  return k === 'snapshot' ? 'interest' : k === 'stream' ? 'candles' : k
}
export function columns(kind: Kind): Columns {
  const bars = kind === 'candles'
  return {
    rows: '/data',
    time: '/timestamp',
    symbol: '/symbol',
    exchange: '',
    unit: 'millis',
    open_time: bars,
    open: bars ? '/open' : '',
    high: bars ? '/high' : '',
    low: bars ? '/low' : '',
    close: bars ? '/close' : '',
    volume: bars ? '/volume' : '',
    value: bars ? '' : '/oi',
  }
}

export const example = (k: Kind) =>
  ({
    candles:
      'https://market.example.com/klines?symbol={contract}&interval={period}&startTime={start_ms}&endTime={last_ms}&limit={limit}',
    interest:
      'https://market.example.com/oi?symbol={contract}&period=5m&startTime={start_ms}&endTime={after_ms}&limit={limit}',
    contracts: 'https://market.example.com/instruments?symbol={contract}',
    snapshot: 'https://market.example.com/oi/{contract}',
    stream: 'wss://fstream.binance.com/market/ws',
  })[k]

export function create(venue: Venue, kind: Kind): Provider {
  const custom: Provider = {
    name: '',
    kind,
    venue,
    mode: 'disabled',
    url: '',
    symbols: ['ETH_USDT', 'BTC_USDT'],
  }
  if (kind === 'snapshot') {
    custom.columns = columns(kind)
    if (venue === 'binance') {
      custom.name = 'LiquidVision 币安快照'
      custom.url = 'https://liquidvision.app/api/v1/oi'
      Object.assign(custom.columns, { rows: '', exchange: '/exchange', time: '/ts' })
    }
  } else if (kind === 'stream') {
    custom.venue = 'binance'
    custom.name = '币安 1 分钟收盘推送'
    custom.url = example(kind)
  } else if (kind === 'interest' && venue !== 'binance') {
    custom.columns = columns(kind)
  }
  return custom
}

export function available(p: Provider) {
  if (p.kind === 'contracts' || p.kind === 'stream') return ['native']
  if (p.kind === 'snapshot' || (p.kind === 'interest' && p.venue !== 'binance')) return ['mapped']
  return ['native', 'mapped']
}
export function filteredSymbol(input: string) {
  let name = input.trim().toUpperCase()
  if (!name) return ''
  if (name.endsWith('_USDT')) return name
  if (name.endsWith('USDT')) name = name.slice(0, -4)
  return name + '_USDT'
}
export function symbolList(input: string) {
  return input
    .split(/[\s,，]+/)
    .filter(Boolean)
    .map(filteredSymbol)
}
export function time(s: number) {
  return new Date(s * 1000).toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  })
}
export function detail(r: Reading) {
  const items = [r.symbol, r.latency_ms + ' ms']
  if (r.ts) items.push(time(r.ts))
  if (r.tick_size !== undefined)
    items.push('价格步长 ' + r.tick_size, '面值 ' + r.contract_size, '数量步长 ' + r.lot_size)
  if (r.value !== undefined) items.push(r.value + ' ' + r.symbol.split('_')[0])
  if (r.age_s !== undefined) items.push('观测延迟 ' + r.age_s + ' 秒')
  if (r.close !== undefined)
    items.push((r.closed ? '收盘价 ' : '推送已连接 · 形成中 ') + r.close + ' USDT')
  if (r.points !== undefined) items.push(r.points + ' 笔连续数据')
  return items.join(' · ')
}
