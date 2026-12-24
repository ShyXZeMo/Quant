<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Copy, Download, ChartNoAxesCombined, ArrowRight } from '@lucide/vue'
import { api, download, number, percent, utc, snapshot } from '../api'
import {
  completed,
  go,
  selectedReport,
  writable,
  launch,
  archives,
  moreJobs,
  loadingHistory,
  loadHistory,
} from '../workspace'
import { editSnapshot } from '../studio'
import type { Job, Preview } from '../types'
import EquityChart from '../components/EquityChart.vue'

const row = computed(
  () => completed.value.find((j) => j.id === selectedReport.value) || completed.value[0],
)
const s = computed(() => row.value?.summary)
const basisReport = computed(() => completed.value.find((j) => j.id === s.value?.basis_source))
const preview = ref<Preview>()
const actions = { open: '开仓', add: '加仓', reduce: '减仓', close: '平仓' }
const files = [
  'job.json',
  'summary.json',
  'manifest.json',
  'preview.json',
  'trades.parquet',
  'equity.parquet',
  'signals.parquet',
  'orders.parquet',
  'cancelled.parquet',
  'checkpoint.json',
]
const file = ref(files[0])
const source = ref('')
const running = ref(false)
const input = ref<HTMLInputElement>()
const expanded = ref(false)
const reasons: Record<string, string> = {
  signal: '方向信号',
  pullback: '回踩',
  rule: '退出规则',
  opposite: '反向信号',
  stop: '止损',
  target: '止盈',
  trail: '追踪止盈',
  max_age: '持仓时长',
  reduction: '分级减仓',
  maintenance: '维持保证金',
}
const compatible = computed(() =>
  archives.value.filter(
    (a) =>
      a.instrument.symbol === s.value?.symbol && a.from === s.value?.start && a.to > (s.value?.end || 0),
  ),
)
async function resume() {
  const prior = row.value
  if (!prior || running.value) return
  running.value = true
  try {
    const file = input.value?.files?.[0]
    let job: Job
    if (file) {
      job = await api<Job>('/check-job?normalize=true', 'POST', JSON.parse(await file.text()))
    } else {
      const archive = compatible.value.find((a) => a.id === source.value)
      if (!archive) throw new Error('请选择更长的同源归档或导入完整任务')
      job = await snapshot(prior)
      job.data = { ...job.data, archive: archive.id, version: archive.id, bars: undefined }
    }
    await launch(job, null, prior.id)
  } finally {
    running.value = false
  }
}
watch(
  () => row.value?.id,
  async (id) => {
    preview.value = undefined
    expanded.value = false
    source.value = ''
    if (input.value) input.value.value = ''
    if (!id) return
    const result = await api<Preview>('/jobs/' + id + '/files/preview.json')
    if (row.value?.id === id) preview.value = result
  },
  { immediate: true },
)
</script>
<template>
  <div class="page-heading">
    <div>
      <p>使用任务快照核对权益、费用和每笔成交。</p>
    </div>
    <div class="actions wrap" v-if="row">
      <select
        aria-label="选择报告"
        :value="row.id"
        @change="selectedReport = ($event.target as HTMLSelectElement).value"
      >
        <option v-for="job in completed" :key="job.id" :value="job.id">
          {{ job.name }} · {{ job.id.slice(0, 8) }}
        </option>
      </select>
      <button v-if="moreJobs" class="secondary" @click="loadHistory" :disabled="loadingHistory">
        加载更早的报告
      </button>
      <button class="secondary" @click="editSnapshot(row)">
        <Copy :size="15" />
        复制为策略
      </button>
    </div>
  </div>
  <section class="panel empty" v-if="!s || !row">
    <ChartNoAxesCombined :size="32" />
    <h3>暂无已完成的报告</h3>
    <button v-if="moreJobs" class="secondary" @click="loadHistory" :disabled="loadingHistory">
      加载更早的报告
    </button>
    <p>运行任务后，可在这里对照完整快照和逐笔成交。</p>
    <button class="secondary" @click="go('jobs')">
      前往回测任务
      <ArrowRight :size="16" />
    </button>
  </section>
  <div v-else class="stack">
    <section class="panel">
      <div class="row wrap">
        <div>
          <h2>{{ s.strategy_name }}</h2>
          <p>
            {{ s.symbol }} · {{ utc(s.start) }} — {{ utc(s.end) }} UTC ·
            {{ s.samples.toLocaleString() }} 根
          </p>
        </div>
        <span class="tag">
          {{
            s.data_version.startsWith('synthetic') || s.data_version.startsWith('handbook')
              ? '合成样例'
              : '离线回测'
          }}
        </span>
      </div>
      <div class="metrics nums">
        <div>
          <small>期末权益 · USDT</small>
          <strong>{{ number(s.equity, 4) }}</strong>
        </div>
        <div>
          <small>净收益率</small>
          <strong :class="s.return_pct >= 0 ? 'pos' : 'neg'">{{ percent(s.return_pct) }}</strong>
        </div>
        <div>
          <small>最大回撤</small>
          <strong>{{ number(s.max_drawdown_pct) }}%</strong>
        </div>
        <div>
          <small>已平仓胜率</small>
          <strong>{{ s.closed_trades ? number((s.wins / s.closed_trades) * 100) + '%' : '—' }}</strong>
        </div>
      </div>
      <EquityChart v-if="preview" :rows="preview.equity" />
      <p v-if="preview && preview.stride > 1">
        图表按 {{ preview.stride }} 个采样点展示一次。完整结果可下载 equity.parquet。
      </p>
      <div class="facts compact">
        <div>
          <span>期初资金</span>
          <b>{{ number(s.capital, 4) }}</b>
        </div>
        <div>
          <span>已实现毛损益</span>
          <b>{{ number(s.realized, 4) }}</b>
        </div>
        <div>
          <span>未实现损益</span>
          <b>{{ number(s.unrealized, 4) }}</b>
        </div>
        <div>
          <span>手续费 / 资金费</span>
          <b>{{ number(s.fees, 5) }} / {{ number(s.funding, 5) }}</b>
        </div>
        <div>
          <span>信号 / 委托 / 成交</span>
          <b>{{ s.signals }} / {{ s.orders }} / {{ s.fills }}</b>
        </div>
        <div>
          <span>多仓 / 空仓（手）</span>
          <b>{{ s.long_lots }} / {{ s.short_lots }}</b>
        </div>
      </div>
      <p v-if="s.pending.length || s.long_lots || s.short_lots" class="note">
        期末仍有持仓或委托，未强制平仓。未完成委托 {{ s.pending.length }} 笔。
      </p>
      <p v-if="s.maintenance_calls" class="inline-error">已触发维持保证金限制，后续开仓已暂停。</p>
    </section>
    <section class="panel" v-if="preview">
      <div class="row">
        <h2>成交明细</h2>
        <span class="caption">最近 {{ preview.fills.length }} / {{ s.fills }} 笔</span>
      </div>
      <div class="table-wrap" v-if="preview.fills.length">
        <table class="nums">
          <thead>
            <tr>
              <th>时间 · UTC</th>
              <th>委托</th>
              <th>动作</th>
              <th>原因</th>
              <th>成交价</th>
              <th>手数</th>
              <th>剩余委托</th>
              <th>手续费</th>
              <th>毛损益</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="(f, i) in preview.fills" :key="i">
              <td>{{ utc(f.at) }}</td>
              <td>#{{ f.order_id }}</td>
              <td :class="f.side === 'long' ? 'pos' : 'neg'">
                {{ f.side === 'long' ? '多' : '空' }} · {{ actions[f.action] }}
              </td>
              <td>{{ reasons[f.reason] || f.reason }}</td>
              <td>{{ f.price }}</td>
              <td>{{ f.lots }}</td>
              <td>{{ f.remaining }}</td>
              <td>{{ f.fee }}</td>
              <td>{{ number(f.realized, 5) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p v-else>没有成交。可检查预热、信号、行情和可用预算。</p>
    </section>
    <section class="panel" v-if="s.basis_source">
      <div class="row wrap">
        <h2>仓位依据</h2>
        <button v-if="basisReport" class="link" @click="selectedReport = basisReport.id">
          查看样本回测
          <ArrowRight :size="15" />
        </button>
      </div>
      <p>
        回测编号
        <code class="hash">{{ s.basis_source }}</code>
      </p>
      <p>
        方向信号中列出当时已知的平仓样本和折算后的凯利比例。样本不足或比例为零时不新开仓。实际手数还受止损、保证金和合约精度限制。
      </p>
    </section>
    <section class="panel" v-if="preview?.signals.length">
      <div class="row">
        <h2>方向信号</h2>
        <button class="link" @click="expanded = !expanded">
          {{ expanded ? '收起' : '查看最近 ' + preview.signals.length + ' 条' }}
        </button>
      </div>
      <div v-if="expanded" class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>发生时间 · UTC</th>
              <th>首次可见</th>
              <th>方向</th>
              <th>入场过滤</th>
              <th v-if="s.basis_source">可用平仓样本</th>
              <th v-if="s.basis_source">凯利比例</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="item in preview.signals" :key="item.ts">
              <td>{{ new Date(item.ts * 1000).toISOString().slice(0, 19).replace('T', ' ') }}</td>
              <td>+{{ item.visible_at - item.ts }} 秒</td>
              <td>{{ item.side === 'long' ? '多' : '空' }}</td>
              <td>{{ item.allowed ? '通过' : '暂停新增' }}</td>
              <td v-if="s.basis_source">{{ item.estimate?.closed ?? 0 }} 笔</td>
              <td v-if="s.basis_source">
                {{
                  item.estimate?.share == null ? '样本不足' : number(item.estimate.share * 100, 3) + '%'
                }}
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <p>通过过滤后还需检查仓位、冷却时间和可用资金。成交以回执为准。</p>
    </section>
    <details class="panel" v-if="writable">
      <summary>基于此报告继续回测</summary>
      <p>
        选择起点一致、向后延长的行情，或上传追加行情后的完整任务。服务器校验历史、策略、成本与引擎版本，运行结果保存为新报告。
      </p>
      <div class="fields two">
        <label>
          更长的同源归档
          <select v-model="source">
            <option value="">选择行情版本</option>
            <option v-for="a in compatible" :key="a.id" :value="a.id">
              {{ a.instrument.exchange }} · {{ a.rows }} 根 · {{ a.id.slice(0, 8) }}
            </option>
          </select>
        </label>
        <label>
          完整任务优先
          <input type="file" accept=".json" ref="input" />
        </label>
      </div>
      <button class="primary small spaced" :disabled="running" @click="resume">提交续算</button>
    </details>
    <section class="panel">
      <div class="row wrap">
        <h2>复核与导出</h2>
        <div class="actions wrap">
          <select v-model="file" aria-label="选择导出文件">
            <option v-for="name in files" :key="name">{{ name }}</option>
          </select>
          <button class="secondary" @click="download(row, file)">
            <Download :size="15" />
            下载文件
          </button>
        </div>
      </div>
      <div class="facts two">
        <div>
          <span>引擎版本</span>
          <b>{{ s.engine_version }}</b>
        </div>
        <div>
          <span>模型版本</span>
          <b>{{ s.model_version || '未使用' }}</b>
        </div>
        <div>
          <span>策略 SHA-256</span>
          <code class="hash">{{ s.strategy_sha256 }}</code>
        </div>
        <div>
          <span>行情 SHA-256</span>
          <code class="hash">{{ s.tape_sha256 }}</code>
        </div>
      </div>
    </section>
  </div>
</template>
