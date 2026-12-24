<script setup lang="ts">
import { computed, ref } from 'vue'
import { number, utc } from '../api'
import type { Point } from '../types'
const props = defineProps<{ rows: Point[] }>()
const focus = ref<number>()
const mode = ref<'equity' | 'drawdown_pct'>('equity')
const series = computed(() =>
  props.rows.map((p) => (mode.value === 'equity' ? p.equity : -p.drawdown_pct)),
)
const low = computed(() => Math.min(...series.value))
const high = computed(() => Math.max(...series.value))
const x = (i: number) => 5 + (i * 985) / Math.max(1, props.rows.length - 1)
const y = (v: number) =>
  high.value === low.value ? 120 : 215 - (195 * (v - low.value)) / (high.value - low.value)
const points = computed(() => series.value.map((v, i) => x(i) + ',' + y(v)).join(' '))
const index = computed(() => Math.min(focus.value ?? props.rows.length - 1, props.rows.length - 1))
const color = computed(() => (mode.value === 'equity' ? '#a5d981' : '#eb8580'))
function move(e: PointerEvent) {
  const box = (e.currentTarget as SVGElement).getBoundingClientRect()
  focus.value = Math.max(0, Math.round(((e.clientX - box.left) / box.width) * (props.rows.length - 1)))
}
</script>
<template>
  <div v-if="rows.length" class="equity-chart">
    <div class="row wrap">
      <div>
        <strong class="nums">
          {{ number(series[index], 4) }} {{ mode === 'equity' ? 'USDT' : '%' }}
        </strong>
        <small>{{ utc(rows[index].ts) }} UTC</small>
      </div>
      <div class="segments">
        <button :class="{ on: mode === 'equity' }" @click="mode = 'equity'">权益曲线</button>
        <button :class="{ on: mode === 'drawdown_pct' }" @click="mode = 'drawdown_pct'">回撤</button>
      </div>
    </div>
    <div class="plot">
      <div class="axis nums">
        <span v-for="n in [0, 1, 2, 3, 4]" :key="n">{{ number(high - ((high - low) * n) / 4) }}</span>
      </div>
      <svg
        viewBox="0 0 1000 235"
        preserveAspectRatio="none"
        role="img"
        aria-label="回测曲线"
        @pointermove="move"
        @pointerdown="move"
        @pointerleave="focus = undefined"
      >
        <defs>
          <linearGradient id="equity" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" :stop-color="color" stop-opacity=".2" />
            <stop offset="1" :stop-color="color" stop-opacity=".02" />
          </linearGradient>
        </defs>
        <line
          v-for="i in [0, 1, 2, 3, 4]"
          :key="i"
          x1="0"
          x2="1000"
          :y1="20 + i * 48.75"
          :y2="20 + i * 48.75"
          stroke="#a1bd9c26"
        />
        <polygon :points="'5,220 ' + points + ' 990,220'" fill="url(#equity)" />
        <polyline
          :points="points"
          fill="none"
          stroke-width="2.3"
          :stroke="color"
          stroke-linejoin="round"
          vector-effect="non-scaling-stroke"
        />
        <line :x1="x(index)" :x2="x(index)" y1="12" y2="220" stroke="#a4b5a7" stroke-dasharray="5 4" />
        <circle :cx="x(index)" :cy="y(series[index])" :fill="color" r="4.5" />
      </svg>
    </div>
    <div class="row caption nums">
      <span>{{ utc(rows[0].ts) }}</span>
      <span>{{ utc(rows.at(-1)!.ts) }}</span>
    </div>
  </div>
</template>
