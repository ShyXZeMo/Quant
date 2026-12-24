<script setup lang="ts">
import { computed, ref } from 'vue'
import { Plus, Layers, Trash2 } from '@lucide/vue'
import type { Job } from '../../types'
import { api, notify } from '../../api'
import { go, loadJobs, selectedBatch } from '../../workspace'
import { validate, working } from '../../studio'
const props = defineProps<{ job: Job }>()
const axes = ref([{ path: '/strategy/leverage', text: '1, 2' }])
const preset = computed(() => {
  const options = [
    { path: '/strategy/leverage', name: '杠杆倍数' },
    { path: '/strategy/confirm_samples', name: '信号确认次数' },
    { path: '/strategy/risk/cooldown_secs', name: '冷却秒数' },
    { path: '/simulation/fee_bps', name: '手续费（bps）' },
    { path: '/simulation/slippage_bps', name: '滑点（bps）' },
    { path: '/simulation/latency_secs', name: '下单延迟（秒）' },
  ]
  const sizing = props.job.strategy.sizing
  if (sizing.pct !== undefined) options.push({ path: '/strategy/sizing/pct', name: '仓位比例（%）' })
  if (sizing.lots !== undefined) options.push({ path: '/strategy/sizing/lots', name: '固定手数' })
  props.job.strategy.indicators.forEach((i, index) =>
    options.push({ path: '/strategy/indicators/' + index + '/expression', name: i.name + ' 公式' }),
  )
  return options
})
const has = (path: string) => axes.value.some((a) => a.path === path)
const formula = (path: string) => path.endsWith('/expression')
const dimensions = computed(() =>
  axes.value.map(({ path, text }) => {
    const raw = text
      .split(formula(path) ? /\n/ : /[,，\s]+/)
      .map((v) => v.trim())
      .filter(Boolean)
    return { path, values: formula(path) ? raw : raw.map(Number) }
  }),
)
const count = computed(() => dimensions.value.reduce((n, d) => n * d.values.length, 1))
function add() {
  const next = preset.value.find((p) => !has(p.path))
  if (next) axes.value.push({ path: next.path, text: '' })
}
async function start() {
  if (working.value) return
  if (dimensions.value.some((d) => d.values.some((v) => typeof v === 'number' && !Number.isFinite(v))))
    throw new Error('请检查扫描参数中的数字')
  working.value = true
  try {
    await validate()
    const result = await api<{ batch: string; ids: string[] }>('/scans', 'POST', {
      job: props.job,
      grid: { dimensions: dimensions.value },
    })
    selectedBatch.value = result.batch
    notify('已提交 ' + result.ids.length + ' 组参数，按任务队列顺序执行')
    await loadJobs()
    go('jobs')
  } finally {
    working.value = false
  }
}
</script>

<template>
  <details class="panel">
    <summary>参数扫描</summary>
    <p>沿用当前行情和规则，为每种组合单独保存完整报告。数值用逗号分隔，指标公式每行一条。</p>
    <div class="scan-axis spaced" v-for="(axis, index) in axes" :key="index">
      <label>
        扫描参数 {{ index + 1 }}
        <select v-model="axis.path" @change="axis.text = ''">
          <option
            v-for="p in preset"
            :key="p.path"
            :value="p.path"
            :disabled="axis.path !== p.path && has(p.path)"
          >
            {{ p.name }}
          </option>
        </select>
      </label>
      <label v-if="formula(axis.path)">
        公式候选
        <textarea rows="2" class="mono" placeholder="EMA(close, 8)" v-model="axis.text" />
      </label>
      <label v-else>
        取值
        <input v-model="axis.text" placeholder="1, 2, 3" />
      </label>
      <button
        v-if="axes.length > 1"
        class="icon danger"
        aria-label="移除扫描参数"
        @click="axes.splice(index, 1)"
      >
        <Trash2 :size="15" />
      </button>
    </div>
    <div class="row wrap spaced">
      <button class="secondary small" @click="add" :disabled="axes.length >= 6">
        <Plus :size="14" />
        添加参数
      </button>
      <span class="caption">共 {{ count }} 组 · 单批最多 16 组</span>
      <button class="primary" :disabled="working || count === 0 || count > 16" @click="start">
        <Layers :size="15" />
        提交扫描
      </button>
    </div>
  </details>
</template>

<style scoped>
.scan-axis {
  display: grid;
  grid-template-columns: minmax(140px, 1fr) minmax(120px, 1.25fr) auto;
  gap: 12px;
  align-items: end;
}
@media (max-width: 640px) {
  .scan-axis {
    grid-template-columns: 1fr;
  }
  .scan-axis button {
    justify-self: end;
  }
}
</style>
