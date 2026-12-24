<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowRight, Copy, Download, FlaskConical, Plus, Save, Upload } from '@lucide/vue'
import { api, asset, copy, notify, saveFile, utc } from '../api'
import { examples, go, libraries, loadAssets, writable } from '../workspace'
import { current, mergeIndicators, newId, step } from '../studio'
import type { Entry, Indicator } from '../types'
import IndicatorRows from '../components/IndicatorRows.vue'

interface Check {
  rows: (number | null)[][]
  warmup: number
  nodes: number
}
const rows = ref<Indicator[]>(copy(examples.value[0].strategy.indicators))
const input = ref<HTMLInputElement>()
const name = ref('趋势与波动')
const id = ref(newId())
const revision = ref(0)
const result = ref<Check>()
const evaluated = ref('')
const valid = computed(() => evaluated.value === JSON.stringify(rows.value))
const data = examples.value[0].data
function reset(items: Indicator[], title: string) {
  rows.value = copy(items)
  name.value = title
  id.value = newId()
  revision.value = 0
  result.value = undefined
}
async function open(row: Entry) {
  const doc = await asset<Indicator[]>(row)
  reset(doc.content, row.name)
  id.value = row.asset
  revision.value = row.revision
}
async function preview() {
  const definitions = JSON.stringify(rows.value)
  result.value = await api<Check>('/preview', 'POST', {
    bars: data.bars!.slice(-400),
    interval_secs: data.interval_secs,
    indicators: rows.value,
  })
  evaluated.value = definitions
}
async function publish() {
  const v = await api<{ revision: number }>('/assets/indicators/' + id.value, 'PUT', {
    name: name.value,
    base: revision.value,
    content: rows.value,
  })
  revision.value = v.revision
  notify('已保存指标组 v' + revision.value)
  await loadAssets()
}
function insert() {
  if (!current.value) return
  const count = mergeIndicators(current.value.strategy.indicators, rows.value)
  step.value = 0
  go('templates')
  notify('已加入 ' + count + ' 个指标')
}
async function upload() {
  const file = input.value?.files?.[0]
  if (!file) return
  input.value!.value = ''
  const doc = JSON.parse(await file.text())
  const set = Array.isArray(doc)
    ? doc
    : (doc.indicators ?? doc.strategy?.indicators ?? doc.profile?.rules?.indicator_library)
  if (!Array.isArray(set)) throw new Error('请选择指标数组或含 indicators 的配置')
  await api('/preview', 'POST', { indicators: set, bars: [], interval_secs: 300 })
  if (doc.profile || doc.strategy) notify('已单独载入指标定义，策略规则与模型没有导入')
  reset(set, doc.name || doc.strategy?.name || doc.profile?.name || file.name.replace(/\.json$/i, ''))
}
</script>
<template>
  <div class="page-heading">
    <div>
      <p>组合时序函数，检查依赖关系，用合成行情验证输出。</p>
    </div>
    <div class="actions">
      <input type="file" hidden accept=".json" ref="input" @change="upload" />
      <button class="secondary" @click="input?.click()">
        <Upload :size="15" />
        导入
      </button>
      <button class="secondary" @click="reset([], '新指标组')">
        <Plus :size="16" />
        新建指标组
      </button>
    </div>
  </div>
  <div class="library-grid">
    <section class="panel library">
      <h3>已保存</h3>
      <p v-if="!libraries.length" class="hint">还没有保存的指标组</p>
      <button
        v-for="l in libraries"
        :key="l.asset"
        :class="{ selected: id === l.asset }"
        @click="open(l)"
      >
        {{ l.name }}
        <small>v{{ l.revision }}</small>
      </button>
      <h3>内置定义</h3>
      <button
        v-for="t in examples"
        :key="t.strategy.id"
        @click="reset(t.strategy.indicators, t.strategy.name)"
      >
        {{ t.strategy.name }}
      </button>
    </section>
    <div class="stack">
      <section class="panel">
        <div class="row wrap">
          <input class="name-input" aria-label="指标组名" v-model="name" />
          <div class="actions">
            <button
              class="icon"
              @click="reset(rows, name + ' · 副本')"
              aria-label="复制指标组"
              title="复制指标组"
            >
              <Copy :size="16" />
            </button>
            <button
              class="icon"
              @click="saveFile(id + '.json', { name, indicators: rows })"
              aria-label="导出指标组"
              title="导出指标组"
            >
              <Download :size="16" />
            </button>
            <button class="primary small" v-if="writable" @click="publish">
              <Save :size="15" />
              保存版本
            </button>
          </div>
        </div>
        <IndicatorRows :rows="rows" />
        <div class="note">
          可引用 open、high、low、close、volume 和其他指标 ID。例如用 EMA(close, 12) 定义 fast，再使用
          fast - EMA(close, 26) 计算差值。
        </div>
        <div class="actions spaced wrap">
          <button class="secondary" @click="preview" :disabled="!rows.length">
            <FlaskConical :size="16" />
            校验并预览
          </button>
          <button v-if="current" class="link" @click="insert">
            加入编辑中的策略
            <ArrowRight :size="15" />
          </button>
        </div>
      </section>
      <section class="panel" v-if="result && valid">
        <div class="row">
          <h2>最近输出</h2>
          <span class="tag completed">预热 {{ result.warmup }} 根 · {{ result.nodes }} 节点</span>
        </div>
        <p>合成 ETH 样例，5 分钟采样。显示最后 8 根的计算值。</p>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>UTC</th>
                <th v-for="r in rows" :key="r.id">{{ r.name }}</th>
              </tr>
            </thead>
            <tbody class="nums">
              <tr v-for="(r, i) in result.rows.slice(-8)" :key="i">
                <td>{{ utc(data.bars!.at(i - 8)!.ts).slice(5) }}</td>
                <td v-for="(n, j) in r" :key="j">{{ n === null ? '—' : Number(n.toFixed(6)) }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </section>
    </div>
  </div>
</template>
