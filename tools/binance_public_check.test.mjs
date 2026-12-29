import assert from 'node:assert/strict'
import test from 'node:test'
import { closedCandle, gateSample, snapshot } from './binance_public_check.mjs'

const end = 1798540500000
const received = end - 13000

test('Binance futures confirms the exact close, even if the receiver clock trails slightly', () => {
    const k = {
        s: 'BTCUSDT',
        i: '5m',
        t: end - 300000,
        T: end - 1,
        x: true,
        o: '100',
        h: '120',
        l: '90',
        c: '105',
        v: '10',
    }
    const msg = { s: k.s, e: 'kline', E: end + 6, k }
    const close = (x) => closedCandle(x, k.s, end, end - 269)
    assert.equal(close(msg).end, new Date(end).toISOString())
    for (const change of [{ x: false }, { t: end }, { i: '1m' }, { T: end }, { s: 'ETHUSDT' }]) {
        assert.equal(close({ ...msg, k: { ...k, ...change } }), null)
    }
    assert.throws(() => close({ ...msg, k: { ...k, h: '95' } }))
    assert.throws(() => close({ ...msg, E: end - 1 }))
    assert.throws(() => close({ ...msg, E: end + 3000 }))
})

test('only fresh single-sided Binance quantity received before the cutoff counts', () => {
    const ok = { exchange: 'binance', symbol: 'ETHUSDT', oi: 44, oi_usd: 1111111, ts: received - 2000 }
    const read = (body, at = received) => snapshot({ body, received: at }, 'ETH', end)
    assert.equal(read([ok, { ...ok, exchange: 'gate' }]).oi, 44)
    assert.equal(read([ok, ok]), null)
    assert.equal(read([ok], end - 10), null)
    assert.equal(read([ok], end + 1), null)
    for (const change of [
        { exchange: 'bybit' },
        { symbol: 'BTCUSDT' },
        { oi: undefined },
        { oi: 0 },
        { oi: NaN },
        { stale: true },
        { ts: end - 120001 },
        { ts: received + 1 },
    ]) {
        assert.equal(read([{ ...ok, ...change }]), null)
    }
})

test('Gate position_size is already single-sided, and requires the contract multiplier', () => {
    const g = { name: 'ETH_USDT', position_size: '10000', quanto_multiplier: '0.01' }
    assert.equal(gateSample({ body: g, received }, 'ETH', end).oi, 100)
    for (const change of [
        { name: 'BTC_USDT' },
        { position_size: undefined },
        { quanto_multiplier: 0 },
    ]) {
        assert.throws(() => gateSample({ body: { ...g, ...change }, received }, 'ETH', end))
    }
    for (const at of [end + 1, end - 25001]) {
        assert.throws(() => gateSample({ body: g, received: at }, 'ETH', end))
    }
})
