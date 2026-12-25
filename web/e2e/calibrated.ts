import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

function sha(data: Buffer | string) {
  return createHash('sha256').update(data).digest('hex')
}

function columns(values: number[]) {
  const bytes = Buffer.alloc(values.length * 8)
  values.forEach((value, i) => bytes.writeDoubleLE(value, i * 8))
  return bytes
}

export function syntheticTape() {
  const profile = JSON.parse(readFileSync('../tests/fixtures/calibrated.json', 'utf8'))
  const { context, calibrated } = profile.execution_modules
  const { start, until } = calibrated
  const dir = mkdtempSync(join(tmpdir(), 'qx-synthetic-'))
  const files: Record<string, string> = {}
  function part(name: string, data: Buffer | string) {
    writeFileSync(join(dir, name), data)
    files[name] = sha(data)
  }
  const bars = [],
    marks = []
  for (let at = start; at <= until; at += context.interval) {
    bars.push(at, 100, at - 60, 100, 101, 99, 30)
    marks.push(at, 100)
  }
  part('bars.bin', columns(bars))
  part('marks.bin', columns(marks))
  part('trades.bin', columns([(start + 120) * 1e6, 100, 40, (start + 600) * 1e6, 100, 40]))
  part('funding.bin', columns([]))
  part('coverage.bin', Buffer.alloc((until - start) / context.interval, 1))
  part(
    'signals.json',
    JSON.stringify([
      {
        entry: { id: 1, at: start + 120, side: 1, quote: 100, mark: 100, atr: 1, features: { edge: 1 } },
        stop_at: start + 120,
        stop: 88,
        units: 10,
        releases: [{ at: start + 600, cumulative: 10 }],
      },
    ]),
  )
  const manifest = JSON.stringify({
    version: 1,
    venue: context.venue,
    symbol: context.contract,
    interval: context.interval,
    start,
    until,
    files,
  })
  writeFileSync(join(dir, 'manifest.json'), manifest)
  calibrated.archive = sha(manifest)
  return { profile, dir, close: () => rmSync(dir, { recursive: true, force: true, maxRetries: 3 }) }
}
