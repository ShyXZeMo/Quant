<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowUpRight } from '@lucide/vue'
import {
  accounts,
  active,
  completed,
  examples,
  go,
  jobs,
  launch,
  writable,
  report,
  news,
} from '../workspace'
import { number, percent, period, utc } from '../api'
import { template } from '../studio'
import MarketPanel from '../components/MarketPanel.vue'
import JobTable from '../components/JobTable.vue'

const running = ref(false)
const recent = computed(() => completed.value[0])
const ledger = computed(() => accounts.value[0])
async function run() {
  running.value = true
  try {
    await launch(examples.value[2])
  } finally {
    running.value = false
  }
}
</script>
<template>
  <section class="panel run-shortcut">
    <div>
      <b>自动交易</b>
      <span>
        仅模拟执行 · {{ active.length ? active.length + ' 个回测任务处理中' : '暂无运行任务' }}
      </span>
    </div>
    <button class="primary" @click="go('trading')">打开运行面板 ↗</button>
  </section>
  <section class="panel summary-band">
    <div class="row">
      <h2 class="marked">
        模拟账户
        <span class="tag">{{ accounts.length ? accounts.length + ' 个账本' : '未运行' }}</span>
      </h2>
      <button class="link" @click="go('trading')">账户管理 ↗</button>
    </div>
    <p v-if="ledger">
      {{ ledger.symbol }} · {{ ledger.state }} · 余额 {{ number(ledger.cash, 4) }} USDT · 持仓
      {{ ledger.long_lots }} 多 / {{ ledger.short_lots }} 空
    </p>
    <p v-else>在交易运行页选择已完成的回测，可独立核对模拟余额、成交和持仓。</p>
  </section>
  <div class="overview-grid">
    <MarketPanel />
    <div class="side-stack">
      <section class="panel">
        <div class="row">
          <h2 class="marked">最近回测</h2>
          <button v-if="recent" class="link" @click="report(recent)">查看报告 ↗</button>
          <span v-else class="tag">离线样例</span>
        </div>
        <span class="balance-label">
          {{ recent ? '期末权益' : '样例初始资金' }}
          <small>USDT</small>
        </span>
        <strong class="balance">
          {{ number(recent?.summary?.equity ?? examples[2].simulation.capital, recent ? 4 : 2) }}
        </strong>
        <dl v-if="recent?.summary" class="ledger-facts">
          <dt>策略</dt>
          <dd>{{ recent.name }}</dd>
          <dt>收益率</dt>
          <dd :class="recent.summary.return_pct >= 0 ? 'pos' : 'neg'">
            {{ percent(recent.summary.return_pct) }}
          </dd>
          <dt>最大回撤</dt>
          <dd>{{ number(recent.summary.max_drawdown_pct) }}%</dd>
          <dt>成交笔数</dt>
          <dd>{{ recent.summary.fills }}</dd>
        </dl>
        <template v-else>
          <dl class="ledger-facts">
            <dt>策略</dt>
            <dd>{{ examples[2].strategy.name }}</dd>
            <dt>输入行情</dt>
            <dd>{{ examples[2].data.bars?.length }} 根</dd>
            <dt>采样周期</dt>
            <dd>{{ period(examples[2].data.interval_secs) }}</dd>
          </dl>
          <button class="secondary" v-if="writable" @click="run" :disabled="running">
            运行手算样例
          </button>
        </template>
      </section>
      <section class="panel">
        <div class="row">
          <h2 class="marked">策略模板</h2>
          <button class="icon" aria-label="打开策略工作台" @click="go('strategies')">
            <ArrowUpRight :size="16" />
          </button>
        </div>
        <div class="presets">
          <button v-for="item in examples" :key="item.strategy.id" @click="template(item)">
            <div>
              <strong>{{ item.strategy.name }}</strong>
              <small>
                {{ period(item.strategy.period_secs) }} ·
                {{ item.strategy.timing === 'close' ? '收盘确认' : '盘中预览' }} ·
                {{ item.strategy.indicators.length }} 个指标
              </small>
            </div>
            <ArrowUpRight :size="15" />
          </button>
        </div>
      </section>
    </div>
  </div>
  <div class="overview-grid spaced">
    <section class="panel">
      <div class="row">
        <h2 class="marked">回测任务</h2>
        <button class="link" @click="go('jobs')">全部任务 ↗</button>
      </div>
      <JobTable v-if="jobs.length" :rows="jobs.slice(0, 4)" />
      <div v-else class="blank-line">暂无回测记录</div>
    </section>
    <section class="panel">
      <div class="row">
        <h2 class="marked">事件情报</h2>
        <button class="link" @click="go('events')">全部事件 ↗</button>
      </div>
      <div v-for="(item, i) in news.slice(0, 4)" :key="i" class="line">
        <strong>{{ item.title }}</strong>
        <small>{{ utc(item.visible_at) }} · {{ item.source }}</small>
      </div>
      <div v-if="!news.length" class="blank-line">最近 7 天暂无公开事件</div>
    </section>
  </div>
</template>
