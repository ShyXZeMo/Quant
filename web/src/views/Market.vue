<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowRight, FileDown, Upload, Database, ChevronLeft } from '@lucide/vue'
import { api, copy, notify, period, utc, saveFile } from '../api'
import { archives, examples, go, loadMarket, market, writable } from '../workspace'
import { current, step, template } from '../studio'
import type { Archive, Bar } from '../types'
import PriceChart from '../components/PriceChart.vue'

const active = ref<Archive>()
const bars = ref<Bar[]>([])
const input = ref<HTMLInputElement>()
const pending = ref(false)
const upload = ref(false)
const instrument = ref(copy(examples.value[0].instrument))
instrument.value.exchange = 'custom'
const seconds = ref(300)
const interval = computed(() => active.value?.interval_secs || 300)
function parseCSV(text: string) {
  const [header, ...lines] = text.trim().split(/\r?\n/)
  const names = header
    .toLowerCase()
    .split(',')
    .map((k) => k.trim())
  if (!['ts', 'open', 'high', 'low', 'close', 'volume'].every((k) => names.includes(k)))
    throw new Error('缺少必要的 CSV 列')
  return lines.map((line, i) => {
    const values = line.split(',')
    if (values.length !== names.length) throw new Error('第 ' + (i + 2) + ' 行列数不符')
    return Object.fromEntries(
      names.map((n, j) => {
        const s = values[j].trim()
        if (!s || !Number.isFinite(Number(s))) throw new Error('第 ' + (i + 2) + ' 行有非数字值')
        return [n, Number(s)]
      }),
    )
  })
}
async function submit() {
  const file = input.value?.files?.[0]
  if (!file) throw new Error('请选择行情文件')
  if (file.size > 12 * 1024 * 1024) throw new Error('大文件请使用命令行 archive 流式导入')
  pending.value = true
  try {
    const text = (await file.text()).replace(/^\uFEFF/, '')
    const data = file.name.toLowerCase().endsWith('.csv') ? parseCSV(text) : JSON.parse(text)
    const rows = Array.isArray(data) ? data : data.bars
    if (!Array.isArray(rows)) throw new Error('行情 JSON 应为数组或包含 bars 的对象')
    const archive = await api<Archive>('/market', 'POST', {
      instrument: instrument.value,
      interval_secs: seconds.value,
      bars: rows,
    })
    await loadMarket()
    await view(archive)
    notify('已写入私有归档 ' + archive.id.slice(0, 10))
    upload.value = false
  } finally {
    pending.value = false
  }
}
async function view(a: Archive, before?: number) {
  const next = await api<Bar[]>('/market/' + a.id + '?limit=1500' + (before ? '&before=' + before : ''))
  if (!next.length) return
  bars.value = next
  active.value = a
}
function use() {
  const a = active.value!
  if (!current.value) template(examples.value[0])
  const job = current.value!
  job.instrument = copy(a.instrument)
  job.strategy.symbol = a.instrument.symbol
  job.data = {
    events: job.data.events,
    references: job.data.references,
    interval_secs: a.interval_secs,
    version: a.id,
    archive: a.id,
  }
  step.value = 0
  go('templates')
}
</script>
<template>
  <div class="page-heading">
    <div>
      <p>共享公开行情，隔离工作区上传的私有数据。全部时间均为 UTC。</p>
    </div>
    <div class="actions">
      <button
        class="secondary"
        @click="saveFile('sample-bars.json', examples[0].data.bars!.slice(0, 100))"
      >
        <FileDown :size="15" />
        下载格式样例
      </button>
      <button class="primary" v-if="writable" @click="upload = !upload">
        <Upload :size="15" />
        导入行情
      </button>
    </div>
  </div>
  <section class="panel spaced" v-if="upload">
    <h2>新建私有行情版本</h2>
    <div class="fields">
      <label>
        交易所
        <input v-model="instrument.exchange" />
      </label>
      <label>
        合约
        <input v-model="instrument.symbol" />
      </label>
      <label>
        采样间隔（秒）
        <input type="number" v-model.number="seconds" />
      </label>
      <label>
        价格步长
        <input type="number" v-model.number="instrument.tick_size" />
      </label>
      <label>
        手数步长
        <input type="number" v-model.number="instrument.lot_size" />
      </label>
      <label>
        合约面值
        <input type="number" v-model.number="instrument.contract_size" />
      </label>
    </div>
    <p>CSV 表头为 ts,open,high,low,close,volume。ts 是 K 线结束的 UTC 秒数。也可上传 JSON 行情数组。</p>
    <div class="actions wrap spaced">
      <input type="file" ref="input" accept=".csv,.json" />
      <button class="primary" @click="submit" :disabled="pending">
        {{ pending ? '校验中' : '校验并归档' }}
      </button>
    </div>
  </section>
  <section class="panel spaced">
    <div class="row">
      <h2>行情归档</h2>
      <span class="caption">{{ market.shared.length }} 个共享 · {{ market.private.length }} 个私有</span>
    </div>
    <div class="table-wrap" v-if="archives.length">
      <table>
        <thead>
          <tr>
            <th>合约 / 交易所</th>
            <th>范围</th>
            <th>间隔</th>
            <th>起止时间</th>
            <th>根数</th>
            <th>数据版本</th>
            <th>操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="a in archives" :key="a.id">
            <td>
              <strong>{{ a.instrument.symbol }}</strong>
              <small>{{ a.instrument.exchange }}</small>
            </td>
            <td>{{ market.private.includes(a) ? '私有' : '共享' }}</td>
            <td>{{ period(a.interval_secs) }}</td>
            <td>{{ utc(a.from) }} — {{ utc(a.to) }}</td>
            <td>{{ a.rows.toLocaleString() }}</td>
            <td class="mono">{{ a.id.slice(0, 10) }}</td>
            <td>
              <button class="link" @click="view(a)">
                查看
                <ArrowRight :size="14" />
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <div class="blank-line" v-else>
      <Database :size="19" />
      还没有归档行情，可从文件导入或使用内置样例。
    </div>
  </section>
  <section class="panel spaced">
    <div class="row wrap">
      <div>
        <h2>{{ active?.instrument.symbol || 'ETH_USDT' }}</h2>
        <p>
          {{
            active
              ? '归档 ' +
                active.id.slice(0, 10) +
                ' · ' +
                utc(bars[0].ts) +
                ' 至 ' +
                utc(bars.at(-1)!.ts)
              : '合成行情 · 离线样例'
          }}
        </p>
      </div>
      <div class="actions" v-if="active">
        <button class="link" v-if="active.from < bars[0].ts" @click="view(active, bars[0].ts)">
          <ChevronLeft :size="14" />
          更早
        </button>
        <button class="link" v-if="active.to > bars.at(-1)!.ts" @click="view(active)">最新</button>
        <button class="secondary small" @click="use">用于策略</button>
      </div>
    </div>
    <PriceChart
      :seconds="interval"
      :bars="active ? bars : examples[0].data.bars!"
      :initial="active ? interval : 900"
    />
  </section>
</template>
