<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { ChartCandlestick, ChartLine, Minus, Plus } from '@lucide/vue'
import { api, number, period, utc } from '../api'
import type { Bar } from '../types'

const props = defineProps<{ bars: Bar[]; seconds: number; initial?: number }>()
const wrap = ref<HTMLElement>()
const width = ref(760),
  mode = ref<'line' | 'bars'>('bars')
const zoom = ref(86)
const current = ref(props.initial || props.seconds)
const choices = computed(() =>
  Array.from(new Set([props.seconds, 900, 3600, 14400, 86400])).filter(
    (v) =>
      v >= props.seconds &&
      v % props.seconds === 0 &&
      (v === props.seconds || (props.bars.length * props.seconds) / v >= 8),
  ),
)
const data = computed(() => {
  if (props.seconds === current.value) return props.bars
  const rows: Bar[] = []
  let open: Bar | undefined
  for (const b of props.bars) {
    if ((b.ts - props.seconds) % current.value === 0) open = { ...b }
    else if (open) {
      open.high = Math.max(open.high, b.high)
      open.low = Math.min(open.low, b.low)
      open.close = b.close
      open.ts = b.ts
      open.volume += b.volume
    }
    if (open && b.ts % current.value === 0) {
      rows.push(open)
      open = undefined
    }
  }
  return rows
})
watch(
  () => [props.seconds, props.bars],
  () => {
    current.value = choices.value.includes(props.initial || 0) ? props.initial! : props.seconds
    hover.value = null
  },
)
if (!choices.value.includes(current.value)) current.value = props.seconds
const overlay = ref<(number | null)[][]>([])
let version = 0
watch(
  data,
  async (bars) => {
    const id = ++version
    overlay.value = []
    if (!bars.length) return
    const result = await api<{ rows: (number | null)[][] }>('/preview', 'POST', {
      bars: bars.slice(-2000),
      interval_secs: current.value,
      indicators: [
        { id: 'ma7', name: '均线7', expression: 'EMA(c,7)' },
        { id: 'ma25', name: '均线25', expression: 'EMA(c,25)' },
      ],
    })
    if (id === version) overlay.value = result.rows
  },
  { immediate: true },
)
const items = computed(() =>
  data.value.slice(-Math.min(zoom.value, Math.max(22, Math.floor(width.value / 5)))),
)
const averages = computed(() => overlay.value.slice(-items.value.length))
const W = computed(() => Math.max(140, width.value - 73))
const H = 235
const top = 16
const total = 340
const gap = computed(() => W.value / Math.max(1, items.value.length))
const hover = ref<number | null>(null)
const pos = computed(() => Math.min(hover.value ?? items.value.length - 1, items.value.length - 1))
const item = computed(() => items.value[pos.value])
const levels = computed(() => {
  const range = items.value
    .flatMap((b) => [b.low, b.high])
    .concat(averages.value.flatMap((r) => r.filter((v): v is number => v !== null)))
  const min = Math.min(...range),
    max = Math.max(...range),
    margin = (max - min) * 0.1 || 1
  return { lo: min - margin, hi: max + margin, volume: Math.max(1, ...items.value.map((v) => v.volume)) }
})
const digits = computed(() => (levels.value.lo > 20 ? 2 : levels.value.lo > 0.1 ? 4 : 7))
const x = (i: number) => 6 + (i + 0.5) * gap.value
const y = (v: number) => top + ((levels.value.hi - v) / (levels.value.hi - levels.value.lo)) * H
const vol = (v: number) => (v / levels.value.volume) * 42
const color = (b: Bar) => (b.close >= b.open ? '#a5d981' : '#eb8580')
const last = computed(() => items.value.at(-1))
const grid = computed(() =>
  Array.from({ length: 6 }, (_, i) => levels.value.hi - (i * (levels.value.hi - levels.value.lo)) / 5),
)
const times = computed(() => {
  const n = Math.min(Math.max(2, Math.floor(W.value / 110)), items.value.length)
  return Array.from({ length: n }, (_, i) => Math.round(((i + 0.5) * items.value.length) / n - 0.5))
})
function averagePath(k: number) {
  return averages.value.map((row, i) => (row[k] === null ? '' : x(i) + ',' + y(row[k]))).join(' ')
}
const line = computed(() => items.value.map((b, i) => x(i) + ',' + y(b.close)).join(' '))
function move(event: PointerEvent) {
  const p = event.clientX - (event.currentTarget as SVGSVGElement).getBoundingClientRect().left
  hover.value = Math.min(items.value.length - 1, Math.max(0, Math.floor((p - 6) / gap.value)))
}
const resize = new ResizeObserver((entries) => {
  width.value = Math.floor(entries[0].contentRect.width)
})
onMounted(() => {
  if (wrap.value) resize.observe(wrap.value)
})
onUnmounted(() => resize.disconnect())
function changePeriod(seconds: number) {
  current.value = seconds
  hover.value = null
}
</script>

<template>
  <div class="price-chart" ref="wrap">
    <div class="chart-bar">
      <b class="chart-heading">
        <i>╫</i>
        价格与成交量
      </b>
      <div class="segments">
        <button
          :class="{ on: current === sec }"
          v-for="sec in choices"
          :key="sec"
          @click="changePeriod(sec)"
        >
          {{ period(sec) }}
        </button>
      </div>
      <span class="grow"></span>
      <div class="segments">
        <button aria-label="蜡烛图" :class="{ on: mode === 'bars' }" @click="mode = 'bars'">
          <ChartCandlestick :size="16" />
        </button>
        <button aria-label="折线图" :class="{ on: mode === 'line' }" @click="mode = 'line'">
          <ChartLine :size="16" />
        </button>
      </div>
      <div class="zoom">
        <button aria-label="缩小" :disabled="zoom >= 180" @click="zoom = Math.min(180, zoom + 20)">
          <Minus :size="14" />
        </button>
        <button aria-label="放大" :disabled="zoom <= 26" @click="zoom = Math.max(26, zoom - 20)">
          <Plus :size="14" />
        </button>
      </div>
    </div>
    <template v-if="item && last">
      <div class="ohlc nums">
        <span>{{ utc(item.ts).slice(5) }}</span>
        <span>
          开
          <b>{{ number(item.open, digits) }}</b>
        </span>
        <span>
          高
          <b>{{ number(item.high, digits) }}</b>
        </span>
        <span>
          低
          <b>{{ number(item.low, digits) }}</b>
        </span>
        <span>
          收
          <b :style="{ color: color(item) }">{{ number(item.close, digits) }}</b>
        </span>
      </div>
      <svg
        :width="width"
        :height="total"
        :viewBox="'0 0 ' + width + ' ' + total"
        role="img"
        aria-label="价格与成交量"
        @pointermove="move"
        @pointerdown="move"
        @pointerleave="hover = null"
      >
        <defs>
          <linearGradient id="area" x1="0" x2="0" y1="0" y2="1">
            <stop offset="0" stop-color="#b6e779" stop-opacity=".23" />
            <stop offset="1" stop-color="#b6e779" stop-opacity="0" />
          </linearGradient>
        </defs>
        <g v-for="v in grid" :key="v">
          <line x1="5" :x2="W + 8" :y1="y(v)" :y2="y(v)" stroke="#a1bd9c26" />
          <text
            v-if="Math.abs(y(v) - y(last.close)) > 16"
            :x="width - 2"
            :y="y(v) + 4"
            text-anchor="end"
          >
            {{ number(v, digits) }}
          </text>
        </g>
        <g v-for="i in times" :key="i">
          <line :x1="x(i)" :x2="x(i)" y1="16" y2="310" stroke="#a1bd9c26" />
          <text :x="x(i)" y="332" text-anchor="middle">
            {{ utc(items[i].ts).slice(current >= 14400 ? 5 : 11, current >= 14400 ? 10 : 16) }}
          </text>
        </g>
        <g v-if="mode === 'line'">
          <polygon
            :points="x(0) + ',252 ' + line + ' ' + x(items.length - 1) + ',252'"
            fill="url(#area)"
          />
          <polyline
            :points="line"
            fill="none"
            stroke="#b6e779"
            stroke-linejoin="round"
            stroke-width="2"
          />
        </g>
        <g v-for="(b, i) in items" :key="b.ts" :fill="color(b)">
          <template v-if="mode === 'bars'">
            <line
              :x1="x(i)"
              :x2="x(i)"
              :y1="y(b.high)"
              :y2="y(b.low)"
              :stroke="color(b)"
              stroke-width="1.1"
            />
            <rect
              :x="x(i) - gap * 0.32"
              :y="Math.min(y(b.open), y(b.close))"
              :width="gap * 0.64"
              :height="Math.max(1.2, Math.abs(y(b.open) - y(b.close)))"
              rx=".55"
            />
          </template>
          <rect
            :x="x(i) - gap * 0.32"
            :y="310 - vol(b.volume)"
            :width="gap * 0.64"
            :height="vol(b.volume)"
            opacity=".45"
          />
        </g>
        <polyline
          v-if="mode === 'bars'"
          :points="averagePath(0)"
          fill="none"
          stroke="#e2bc77"
          stroke-width="1.55"
        />
        <polyline
          v-if="mode === 'bars'"
          :points="averagePath(1)"
          fill="none"
          stroke="#c1a9ef"
          stroke-width="1.55"
        />
        <line
          :x1="6"
          :x2="W + 10"
          :y1="y(last.close)"
          :y2="y(last.close)"
          stroke-dasharray="4 4"
          :stroke="color(last)"
          opacity=".6"
        />
        <rect :x="W + 6" :y="y(last.close) - 10" width="67" height="20" :fill="color(last)" rx="3" />
        <text :x="width - 4" :y="y(last.close) + 4" text-anchor="end" class="price-tag">
          {{ number(last.close, digits) }}
        </text>
        <g v-if="hover !== null">
          <line :x1="x(pos)" :x2="x(pos)" y1="10" y2="309" stroke="#a4b5a7" stroke-dasharray="3 3" />
          <line
            x1="5"
            :x2="W"
            :y1="y(item.close)"
            :y2="y(item.close)"
            stroke="#a4b5a7"
            stroke-dasharray="3 3"
          />
          <circle :cx="x(pos)" :cy="y(item.close)" r="3.5" fill="#344a5c" stroke="#fff" />
        </g>
      </svg>
      <div class="legend nums">
        <span>
          <i class="dot gold"></i>
          EMA 7
          <b>{{ averages[pos]?.[0]?.toFixed(digits) ?? '—' }}</b>
        </span>
        <span>
          <i class="dot violet"></i>
          EMA 25
          <b>{{ averages[pos]?.[1]?.toFixed(digits) ?? '—' }}</b>
        </span>
        <span>
          成交量
          <b>{{ number(item.volume, 1) }}</b>
        </span>
      </div>
    </template>
    <div v-else class="empty">当前周期没有完整行情</div>
  </div>
</template>
