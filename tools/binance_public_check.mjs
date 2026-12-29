// Node.js 22+. Independent, read-only check. Never feeds a strategy.
import { pathToFileURL } from 'node:url'
import { setTimeout as sleep } from 'node:timers/promises'

const oiURL = 'https://liquidvision.app/api/v1/oi'
const symbols = ['ETH', 'BTC']
const step = 300000
// A local clock can trail exchange time. Do not accept an OI observation
// first received within this margin of the clock boundary.
const skew = 2000
const iso = (ms) => new Date(ms).toISOString()
const finite = (x) => Number.isFinite(x) && x > 0
const number = (x) => (typeof x === 'number' || typeof x === 'string' ? Number(x) : NaN)

async function read(url) {
    const headers = url.startsWith('https://api.gateio.ws/') ? { 'X-Gate-Size-Decimal': '1' } : {}
    const res = await fetch(url, { headers, signal: AbortSignal.timeout(7000), redirect: 'error' })
    if (!res.ok) throw Error(new URL(url).hostname + ' HTTP ' + res.status)
    return { body: await res.json(), received: Date.now() }
}

export function closedCandle(msg, symbol, close, received) {
    const k = msg.k
    if (
        msg.e !== 'kline' ||
        msg.s !== symbol ||
        k.s !== symbol ||
        k.i !== '5m' ||
        k.t !== close - step ||
        k.T !== close - 1 ||
        k.x !== true
    )
        return null
    const [o, h, l, c, v] = [k.o, k.h, k.l, k.c, k.v].map(number)
    if (
        ![o, h, l, c].every(finite) ||
        !Number.isFinite(v) ||
        v < 0 ||
        h < Math.max(o, c) ||
        l > Math.min(o, c)
    )
        throw Error('invalid OHLCV')
    if (!Number.isSafeInteger(msg.E) || msg.E < close || Math.abs(received - msg.E) > skew)
        throw Error('clock mismatch or delayed kline')
    return {
        source: 'Binance USD-M WebSocket',
        end: iso(close),
        event: iso(msg.E),
        received: iso(received),
        o,
        h,
        l,
        c,
        v,
    }
}

function candle(base, close) {
    const symbol = base + 'USDT'
    return new Promise((resolve) => {
        const ws = new WebSocket(
            'wss://fstream.binance.com/market/ws/' + symbol.toLowerCase() + '@kline_5m',
        )
        const timer = setTimeout(
            () => finish({ error: 'no matching kline' }),
            close - Date.now() + 12000,
        )
        function finish(row) {
            clearTimeout(timer)
            resolve(row)
            ws.close()
        }
        ws.onerror = () => finish({ error: 'WebSocket failed' })
        ws.onclose = () => {
            clearTimeout(timer)
            resolve({ error: 'WebSocket closed' })
        }
        ws.onmessage = (event) => {
            try {
                const row = closedCandle(JSON.parse(event.data), symbol, close, Date.now())
                if (row) finish(row)
            } catch (e) {
                finish({ error: e instanceof SyntaxError ? 'invalid kline' : e.message })
            }
        }
    })
}

export function snapshot(data, base, close) {
    const found = data.body.filter((row) => row.exchange === 'binance' && row.symbol === base + 'USDT')
    if (found.length !== 1) return null
    const row = found[0]
    if (
        !finite(row.oi) ||
        !Number.isSafeInteger(data.received) ||
        (row.stale !== undefined && row.stale !== false) ||
        !Number.isSafeInteger(row.ts) ||
        row.ts > data.received ||
        data.received > close - skew ||
        close - row.ts > 120000
    )
        return null
    return { oi: row.oi, observed: iso(row.ts), received: iso(data.received), age_ms: close - row.ts }
}

export function gateSample({ body, received }, base, close) {
    const symbol = base + '_USDT'
    const lots = number(body.position_size),
        size = number(body.quanto_multiplier)
    // Gate's position_size already counts one side in lots. It differs
    // from contract_stats.open_interest, which counts both sides.
    if (
        body.name !== symbol ||
        !finite(lots) ||
        !finite(size) ||
        !finite(lots * size) ||
        !Number.isSafeInteger(received) ||
        received > close - skew ||
        close - received > 25000
    )
        throw Error('missing timely Gate contract snapshot')
    return { oi: lots * size, received: iso(received), lots, size }
}

async function gate(base, close) {
    return gateSample(
        await read('https://api.gateio.ws/api/v4/futures/usdt/contracts/' + base + '_USDT'),
        base,
        close,
    )
}

async function measure() {
    const close = Math.ceil((Date.now() + 30000) / step) * step
    const latest = new Map()
    console.error('Sampling until', iso(close))
    if (close - Date.now() > 125000) await sleep(close - Date.now() - 125000)
    const bars = symbols.map((base) => candle(base, close))
    const gateReads = sleep(close - Date.now() - 12500).then(() =>
        Promise.allSettled(symbols.map((base) => gate(base, close))),
    )
    while (Date.now() < close - 2500) {
        try {
            const data = await read(oiURL)
            for (const base of symbols) {
                const row = snapshot(data, base, close)
                if (row && row.age_ms < (latest.get(base)?.age_ms ?? Infinity)) latest.set(base, row)
            }
        } catch (e) {
            console.error(e.message)
            process.exitCode = 1
            break
        }
        await sleep(Math.min(15000, Math.max(0, close - Date.now() - 2000)))
    }
    const gates = await gateReads
    const klines = await Promise.all(bars)
    const visible = Math.max(close, ...klines.map((k) => (k.event ? Date.parse(k.event) : close)))
    while (Date.now() < visible) await sleep(visible - Date.now())
    const markets = symbols.map((base, i) => {
        const binance = latest.get(base) ?? null
        const gate = gates[i].value ?? null
        const sampled_total = binance && gate ? binance.oi + gate.oi : null
        if (gates[i].status === 'rejected') console.error(base, gates[i].reason.message)
        if (!finite(sampled_total) || klines[i].error) process.exitCode = 1
        return { base, binance_kline: klines[i], binance, gate, sampled_total }
    })
    console.log(
        JSON.stringify({
            boundary: iso(close),
            emitted: iso(Date.now()),
            source: oiURL,
            mode: 'independent pre-close samples',
            markets,
        }),
    )
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    const args = process.argv.slice(2)
    if (args.length && (args.length !== 1 || args[0] !== '--watch'))
        throw Error('Usage: node tools/binance_public_check.mjs [--watch]')
    do {
        await measure()
    } while (args.length && !process.exitCode)
}
