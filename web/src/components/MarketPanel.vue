<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { ChartCandlestick } from '@lucide/vue'
import { archives, examples, go } from '../workspace'
import { api, compact, number, percent, period, utc } from '../api'
import type { Bar, Job } from '../types'
import PriceChart from './PriceChart.vue'
const props = defineProps<{ jobId?: string }>()
const chartState = ref<'ready' | 'loading' | 'failed'>('ready')
const data = ref(examples.value[0].data)
const instrument = ref(examples.value[0].instrument)
const bars = computed(() => data.value.bars || [])
const latest = computed(() => bars.value.at(-1)!)
const day = computed(() => bars.value.slice(-Math.max(1, Math.floor(86400 / data.value.interval_secs))))
const range = computed(() => period(day.value.length * data.value.interval_secs).replace('1D', '24h'))
const change = computed(() => (latest.value.close / day.value[0].open - 1) * 100)
const digits = computed(() =>
  Math.max(2, Math.min(9, Math.ceil(-Math.log10(instrument.value.tick_size)))),
)
const selected = ref(examples.value[0].data.version)
const feeds = computed(() =>
  examples.value.filter((e, i, list) => list.findIndex((v) => v.data.version === e.data.version) === i),
)
watch(
  [selected, () => props.jobId],
  async ([key, id], _, cleanup) => {
    let outdated = false
    cleanup(() => {
      outdated = true
    })
    chartState.value = 'loading'
    try {
      const job = id ? await api<Job>('/jobs/' + id + '/files/job.json') : undefined
      const archive = archives.value.find((a) => a.id === key)
      const archiveId = job?.data.archive ?? (!job ? archive?.id : undefined)
      if (archiveId) {
        const prices = await api<Bar[]>('/market/' + archiveId + '?limit=1800')
        if (outdated) return
        if (!prices.length) throw new Error('该归档没有可展示的行情')
        data.value = {
          bars: prices,
          version: archiveId,
          interval_secs: job?.data.interval_secs ?? archive!.interval_secs,
          archive: archiveId,
        }
        instrument.value = job?.instrument ?? archive!.instrument
      } else {
        if (outdated) return
        const sample = job ?? feeds.value.find((v) => v.data.version === key) ?? feeds.value[0]
        data.value = sample.data
        instrument.value = sample.instrument
      }
      chartState.value = 'ready'
    } catch (e) {
      if (outdated) return
      chartState.value = 'failed'
      throw e
    }
  },
  { immediate: true },
)
</script>
<template>
  <section class="panel market-panel">
    <div v-if="chartState !== 'ready'" class="empty">
      {{ chartState === 'loading' ? '加载行情…' : '行情读取失败' }}
      <button v-if="chartState === 'failed'" class="link" @click="go('market')">检查行情 ↗</button>
    </div>
    <template v-else>
      <div class="market-head">
        <div class="instrument">
          <span class="coin">
            <i v-if="instrument.symbol.startsWith('ETH_')" />
            <ChartCandlestick v-else :size="19" />
          </span>
          <div>
            <h2>{{ instrument.symbol.replace('_', ' / ') }}</h2>
            <small>
              {{
                jobId
                  ? '回测快照 · ' + jobId.slice(0, 8)
                  : data.archive
                    ? instrument.exchange + ' · 已归档'
                    : '合成行情 · 离线样例'
              }}
            </small>
          </div>
        </div>
        <div class="market-switch">
          <label v-if="!jobId">
            切换行情
            <select aria-label="选择行情" v-model="selected">
              <option v-for="sample in feeds" :value="sample.data.version" :key="sample.data.version">
                {{ sample.instrument.symbol }} · 样例
              </option>
              <option v-for="a in archives" :key="a.id" :value="a.id">
                {{ a.instrument.symbol }} · {{ period(a.interval_secs) }} · {{ a.id.slice(0, 8) }}
              </option>
            </select>
          </label>
          <button class="link" @click="go('market')">行情中心 ↗</button>
        </div>
      </div>
      <div class="price-row nums">
        <strong>{{ number(latest.close, digits) }}</strong>
        <span>USDT</span>
        <b :class="change >= 0 ? 'pos' : 'neg'">{{ percent(change) }}</b>
      </div>
      <div class="market-stats">
        <div>
          <span>{{ range }} 最高</span>
          <b>{{ number(Math.max(...day.map((b) => b.high)), digits) }}</b>
        </div>
        <div>
          <span>{{ range }} 最低</span>
          <b>{{ number(Math.min(...day.map((b) => b.low)), digits) }}</b>
        </div>
        <div>
          <span>资金费率</span>
          <b>{{ latest.funding_bps == null ? '—' : number(latest.funding_bps / 100, 4) + '%' }}</b>
        </div>
        <div>
          <span>{{ range }} 成交量</span>
          <b>{{ compact(day.reduce((v, b) => v + b.volume, 0)) }}</b>
        </div>
      </div>
      <PriceChart
        :bars="bars"
        :seconds="data.interval_secs"
        :initial="data.archive || jobId ? data.interval_secs : 900"
      />
      <div class="chart-foot">
        <span>
          <i />
          上涨
          <i />
          下跌
        </span>
        <span>{{ utc(latest.ts) }} UTC · {{ period(data.interval_secs) }} 采样</span>
      </div>
    </template>
  </section>
</template>
