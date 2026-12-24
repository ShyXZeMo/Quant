<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { RefreshCw, Play } from '@lucide/vue'
import { api, number, utc, notify } from '../api'
import {
  accounts,
  completed,
  go,
  loadAccounts,
  loadHistory,
  moreJobs,
  report,
  selectedReport,
  writable,
} from '../workspace'
import type { Ledger } from '../types'
import MarketPanel from '../components/MarketPanel.vue'
const choice = ref(selectedReport.value || completed.value[0]?.id || '')
const running = ref(false)
const selected = computed(() => completed.value.find((j) => j.id === choice.value))
const active = ref('')
function key(a: Ledger) {
  return [a.exchange, a.environment, a.account].join('/')
}
const account = computed(() => accounts.value.find((a) => key(a) === active.value) || accounts.value[0])
const label = (name: string) => (name.startsWith('run-') ? '回放 ' + name.slice(4, 12) : name)
watch(
  completed,
  (rows) => {
    if (!rows.some((j) => j.id === choice.value)) choice.value = rows[0]?.id || ''
  },
  { immediate: true },
)
function chooseLedger(event: Event) {
  active.value = (event.target as HTMLSelectElement).value
  const id = account.value?.account.replace(/^run-/, '')
  if (id && completed.value.some((job) => job.id === id)) choice.value = id
}
watch(
  choice,
  (id) => {
    const bound = accounts.value.find((a) => a.account === 'run-' + id)
    if (bound) active.value = key(bound)
  },
  { immediate: true },
)
async function replay() {
  if (!selected.value || running.value) return
  running.value = true
  try {
    const result = await api<Ledger>('/execution', 'POST', { job_id: choice.value })
    await loadAccounts()
    active.value = key(result)
    notify('模拟账本已同步 · ' + result.fills + ' 笔成交')
  } finally {
    running.value = false
  }
}
onMounted(loadAccounts)
</script>
<template>
  <div class="terminal-bar glass">
    <h2 class="marked">
      交易运行
      <span class="tag completed">模拟环境</span>
    </h2>
    <span class="grow"></span>
    <button class="link" @click="loadAccounts">
      <RefreshCw :size="14" />
      刷新账本
    </button>
  </div>
  <div class="terminal-grid">
    <MarketPanel :job-id="choice || undefined" />
    <div class="stack">
      <section class="panel">
        <div class="row">
          <h2 class="marked">运行面板</h2>
          <span class="tag">真实下单关闭</span>
        </div>
        <p>使用已完成回测的策略、行情和成本重放模拟订单。重复运行同一任务会核对账本，不会重复成交。</p>
        <template v-if="completed.length">
          <label class="spaced">
            回测快照
            <select v-model="choice" :disabled="running">
              <option v-for="j in completed" :key="j.id" :value="j.id">
                {{ j.name }} · {{ j.id.slice(0, 8) }}
              </option>
            </select>
          </label>
          <dl class="ledger-facts" v-if="selected?.summary">
            <dt>合约</dt>
            <dd>{{ selected.summary.symbol }}</dd>
            <dt>行情条数</dt>
            <dd>{{ selected.summary.samples }}</dd>
            <dt>初始资金</dt>
            <dd>{{ number(selected.summary.capital) }} USDT</dd>
          </dl>
          <div class="actions wrap">
            <button class="primary" v-if="writable" :disabled="running || !selected" @click="replay">
              <Play :size="14" />
              {{ running ? '正在回放…' : '启动模拟回放' }}
            </button>
            <button class="link" @click="selected && report(selected)">查看回测 ↗</button>
          </div>
        </template>
        <button class="primary spaced" v-else @click="go('jobs')">先运行回测 ↗</button>
        <button v-if="moreJobs" class="link spaced" @click="loadHistory">加载更早的报告</button>
      </section>
      <section class="panel">
        <div class="row wrap">
          <h2 class="marked">模拟账户</h2>
          <select v-if="account" aria-label="选择模拟账户" :value="key(account)" @change="chooseLedger">
            <option v-for="a in accounts" :key="key(a)" :value="key(a)">
              {{ label(a.account) }} · {{ a.symbol }}
            </option>
          </select>
        </div>
        <template v-if="account">
          <p v-if="choice && account.account !== 'run-' + choice" class="muted">
            此账本与上方回测快照不同。
          </p>
          <span class="balance-label">
            账户余额
            <small>USDT</small>
          </span>
          <strong class="balance">{{ number(account.cash, 4) }}</strong>
          <dl class="ledger-facts">
            <dt>运行状态</dt>
            <dd>{{ account.state }}</dd>
            <dt>执行模式</dt>
            <dd>{{ account.environment === 'paper' ? '纸面模拟' : '录制回执' }}</dd>
            <dt>多仓 / 空仓</dt>
            <dd>{{ account.long_lots }} / {{ account.short_lots }} 手</dd>
            <dt>成交 / 待处理</dt>
            <dd>{{ account.fills }} / {{ account.pending }}</dd>
            <dt>最后行情</dt>
            <dd>{{ account.last_ts ? utc(account.last_ts) + ' UTC' : '—' }}</dd>
          </dl>
        </template>
        <p v-else>暂无模拟账本。回放后可在此查看余额、持仓和成交。</p>
      </section>
    </div>
  </div>
</template>
