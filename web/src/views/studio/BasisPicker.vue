<script setup lang="ts">
import { computed, ref } from 'vue'
import { api, copy, notify, number, utc } from '../../api'
import { completed, loadHistory, loadJobs, moreJobs, writable } from '../../workspace'
import type { Basis, Job } from '../../types'
const props = defineProps<{ job: Job }>()
const pending = ref(false)
const reports = computed(() =>
  completed.value.filter((j) => j.summary?.symbol === props.job.instrument.symbol),
)
const minimum = computed(() => props.job.strategy.sizing.min_trades ?? 20)
const last = computed(() => props.job.basis?.points.at(-1))
const lots = computed(() => Math.ceil(100 / Math.max(0.01, props.job.strategy.stages.pilot_pct ?? 100)))
const odds = computed(() => {
  const p = last.value
  return p && p.wins && p.losses && p.loss_r > 0 ? number(p.win_r / p.wins / (p.loss_r / p.losses)) : '—'
})
async function select(event: Event) {
  const el = event.target as HTMLSelectElement
  if (!el.value) {
    delete props.job.basis
    return
  }
  pending.value = true
  const job = props.job
  const id = el.value
  try {
    const basis = await api<Basis>('/jobs/' + id + '/basis')
    const check = { ...job, basis }
    await api('/check-job', 'POST', check)
    if (job !== props.job || !('min_trades' in job.strategy.sizing)) return
    job.basis = basis
    notify('已关联回测 ' + id.slice(0, 8))
  } finally {
    el.value = props.job.basis?.source || ''
    pending.value = false
  }
}
async function baseline() {
  const job = copy(props.job)
  delete job.basis
  job.strategy.sizing = { method: 'lots', lots: lots.value }
  job.strategy.name = job.strategy.name.slice(0, 70) + ' · 基准回测'
  pending.value = true
  try {
    const { id } = await api<{ id: string }>('/jobs', 'POST', { job })
    await loadJobs()
    notify('基准回测 ' + id.slice(0, 8) + ' 已提交，完成后可从列表选择')
  } finally {
    pending.value = false
  }
}
</script>
<template>
  <div class="basis-panel">
    <div class="row wrap">
      <h3>回测样本</h3>
      <button v-if="writable" class="secondary small" :disabled="pending" @click="baseline">
        提交 {{ lots }} 手基准回测
      </button>
    </div>
    <p>
      选择同一合约、信号、风控和成本的已完成回测。每次决策只使用此前已平仓的交易。样本不足或凯利值非正时跳过开仓。
    </p>
    <div class="actions wrap spaced">
      <select
        aria-label="选择样本回测"
        :disabled="pending"
        :value="job.basis?.source || ''"
        @change="select"
      >
        <option value="">选择样本回测</option>
        <option
          v-if="job.basis && !reports.some((r) => r.id === job.basis?.source)"
          :value="job.basis.source"
        >
          已绑定 · {{ job.basis.source.slice(0, 8) }}
        </option>
        <option
          v-for="r in reports"
          :key="r.id"
          :value="r.id"
          :disabled="(r.summary?.closed_trades || 0) < minimum"
        >
          {{ r.name }} · {{ r.summary?.closed_trades }} 笔平仓 · {{ r.id.slice(0, 8) }}
        </option>
      </select>
      <button class="link" @click="loadJobs">刷新列表</button>
      <button class="link" v-if="moreJobs" @click="loadHistory">加载更多</button>
    </div>
    <div v-if="last" class="facts">
      <div>
        <span>样本统计截至 · UTC</span>
        <strong>{{ utc(last.visible_at) }}</strong>
      </div>
      <div>
        <span>完整平仓 / 胜率</span>
        <strong>
          {{ last.wins + last.losses }} 笔 / {{ number((100 * last.wins) / (last.wins + last.losses)) }}%
        </strong>
      </div>
      <div>
        <span>平均盈利风险倍数 / 平均亏损风险倍数</span>
        <strong>{{ odds }}</strong>
      </div>
    </div>
    <p v-else class="muted">
      至少 {{ minimum }} 笔平仓，其中盈利和亏损各不少于 2 笔。数量不足的报告不能选择。
    </p>
  </div>
</template>
