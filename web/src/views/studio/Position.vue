<script setup lang="ts">
import { Plus, X } from '@lucide/vue'
import { computed } from 'vue'
import BasisPicker from './BasisPicker.vue'
import type { Sizing, SizingMethod, Job } from '../../types'
import GroupEditor from './GroupEditor.vue'

const props = defineProps<{ job: Job }>()
const s = computed(() => props.job.strategy)
const methods: Record<SizingMethod, [string, Partial<Sizing>]> = {
  lots: ['固定手数', { lots: 1 }],
  fixed: ['固定名义金额', { notional_usdt: 1000 }],
  margin: ['可用保证金比例', { pct: 10 }],
  ratio: ['可开数量比例', { pct: 10 }],
  expression: ['比例公式', { expression: '10' }],
  loss: ['单笔亏损预算', { max_loss_pct: 1 }],
  kelly: ['预测凯利', { fraction: 0.5, win_rate_pct: 50, reward_risk: 1.5 }],
  historical: ['历史样本凯利', { fraction: 0.5, min_trades: 30 }],
  settled: ['结算凯利', { fraction: 0.5, min_trades: 30 }],
}
const targets = {
  stop_long: '多仓止损',
  stop_short: '空仓止损',
  take_long: '多仓止盈',
  take_short: '空仓止盈',
}
function change(e: Event) {
  const method = (e.target as HTMLSelectElement).value as SizingMethod
  s.value.sizing = { method, ...methods[method][1] }
  if (!['settled', 'historical'].includes(method)) delete props.job.basis
}
function optional(e: Event) {
  const el = e.target as HTMLInputElement
  return el.value === '' ? null : el.valueAsNumber
}
function maxAdds(e: Event) {
  const n = Number((e.target as HTMLInputElement).value)
  s.value.stages.max_adds = n
  if (!n) Object.assign(s.value.stages, { pilot_pct: 100, pullback_pct: null, add_delay_secs: 0 })
}
</script>
<template>
  <section class="panel">
    <h2>仓位预算</h2>
    <div class="fields">
      <label>
        仓位算法
        <select :value="s.sizing.method" @change="change">
          <option v-for="([label], key) in methods" :key="key" :value="key">{{ label }}</option>
        </select>
      </label>
      <label>
        杠杆倍数
        <input type="number" v-model.number="s.leverage" min="1" max="200" />
      </label>
      <label>
        总名义上限（USDT）
        <input
          type="number"
          :value="s.risk.max_notional_usdt"
          @input="s.risk.max_notional_usdt = optional($event)"
          placeholder="按可用额度"
        />
      </label>
      <label v-if="s.hedge">
        多仓独立预算（%）
        <input
          type="number"
          min="1"
          max="99"
          :value="s.risk.long_share_pct"
          @input="s.risk.long_share_pct = optional($event)"
          placeholder="留空时两侧共享额度"
        />
      </label>
      <label v-if="s.sizing.method === 'lots'">
        下单手数
        <input v-model.number="s.sizing.lots" type="number" />
      </label>
      <label v-if="s.sizing.method === 'fixed'">
        名义金额（USDT）
        <input type="number" v-model.number="s.sizing.notional_usdt" />
      </label>
      <label v-if="'pct' in s.sizing">
        比例（%）
        <input type="number" v-model.number="s.sizing.pct" />
      </label>
      <label v-if="s.sizing.method === 'expression'">
        比例公式（%）
        <input class="mono" v-model="s.sizing.expression" />
      </label>
      <label v-if="s.sizing.method === 'loss'">
        亏损预算（%）
        <input type="number" v-model.number="s.sizing.max_loss_pct" />
      </label>
      <label v-if="'fraction' in s.sizing">
        凯利系数（0–1）
        <input type="number" v-model.number="s.sizing.fraction" />
      </label>
      <template v-if="s.sizing.method === 'kelly'">
        <label>
          假设净胜率（%）
          <input type="number" v-model.number="s.sizing.win_rate_pct" />
        </label>
        <label>
          假设净盈亏比
          <input type="number" v-model.number="s.sizing.reward_risk" />
        </label>
      </template>
      <label v-if="'min_trades' in s.sizing">
        最少结算样本
        <input type="number" min="20" v-model.number="s.sizing.min_trades" />
      </label>
    </div>
    <BasisPicker v-if="'min_trades' in s.sizing" :job="job" />
  </section>
  <section class="panel">
    <h2>分仓与追加</h2>
    <div class="fields">
      <label>
        追加次数上限
        <input type="number" min="0" max="20" :value="s.stages.max_adds" @input="maxAdds" />
      </label>
      <template v-if="s.stages.max_adds">
        <label>
          首仓预算（%）
          <input type="number" v-model.number="s.stages.pilot_pct" />
        </label>
        <label>
          追加间隔（秒）
          <input type="number" v-model.number="s.stages.add_delay_secs" />
        </label>
        <label>
          回踩幅度（%）
          <input
            type="number"
            :value="s.stages.pullback_pct"
            @input="s.stages.pullback_pct = optional($event)"
            placeholder="留空时仅按同向信号追加"
          />
        </label>
      </template>
    </div>
    <p v-if="s.stages.max_adds">
      {{
        s.stages.pilot_pct === 100
          ? '每次追加重新计算可开预算。'
          : '剩余计划按剩余追加次数分配，受当前可用额度限制。'
      }}
    </p>
    <div v-for="(item, i) in s.stages.reductions" :key="i" class="condition">
      <span class="ordinal">{{ i + 1 }}</span>
      <input class="mono" v-model="item.when" aria-label="减仓条件" />
      <label class="inline">
        减仓 %
        <input class="weight" type="number" v-model.number="item.pct" />
      </label>
      <button class="icon" aria-label="删除减仓" @click="s.stages.reductions.splice(i, 1)">
        <X :size="16" />
      </button>
    </div>
    <button class="link add" @click="s.stages.reductions.push({ when: 'gain >= 2', pct: 50 })">
      <Plus :size="15" />
      分级减仓
    </button>
  </section>
  <section class="panel">
    <h2>退出与保护</h2>
    <p>止盈止损使用价格变动百分比，支持公式。留空表示关闭相应保护。</p>
    <div class="fields two">
      <label v-for="(title, k) in targets" :key="k">
        {{ title }}（%）
        <input
          class="mono"
          :value="s.risk[k] ?? ''"
          @input="s.risk[k] = ($event.target as HTMLInputElement).value || null"
          placeholder="未设置"
        />
      </label>
    </div>
    <div class="checks">
      <label class="toggle">
        <input type="checkbox" v-model="s.risk.exit_on_opposite" />
        反向信号平仓
      </label>
      <label class="toggle">
        <input
          type="checkbox"
          :checked="!!s.risk.trailing"
          @change="s.risk.trailing = s.risk.trailing ? null : { activation: '2', giveback: '40' }"
        />
        追踪止盈
      </label>
    </div>
    <div class="fields two" v-if="s.risk.trailing">
      <label>
        净浮盈激活（%）
        <input class="mono" v-model="s.risk.trailing.activation" />
      </label>
      <label>
        峰值净收益回吐（%）
        <input class="mono" v-model="s.risk.trailing.giveback" />
      </label>
    </div>
    <div v-for="(item, i) in s.risk.tighten" :key="i" class="condition">
      <span class="ordinal">{{ i + 1 }}</span>
      <input class="mono" v-model="item.when" aria-label="收紧条件" />
      <label class="inline">
        限幅 %
        <input class="weight" v-model="item.limit" />
      </label>
      <button class="icon" aria-label="删除收紧" @click="s.risk.tighten.splice(i, 1)">
        <X :size="16" />
      </button>
    </div>
    <button class="link add" @click="s.risk.tighten.push({ when: 'age >= 24', limit: '1' })">
      <Plus :size="15" />
      止损收紧阶段
    </button>
    <GroupEditor label="多仓退出" :group="s.groups.exit_long" hint="未设置额外的多仓退出信号。" />
    <GroupEditor label="空仓退出" :group="s.groups.exit_short" hint="未设置额外的空仓退出信号。" />
  </section>
  <section class="panel">
    <h2>暂停与冷却</h2>
    <div class="fields two">
      <label>
        最长持仓（秒）
        <input
          type="number"
          :value="s.risk.max_holding_secs"
          @input="s.risk.max_holding_secs = optional($event)"
          placeholder="不限"
        />
      </label>
      <label>
        平仓冷却（秒）
        <input type="number" v-model.number="s.risk.cooldown_secs" />
      </label>
      <label>
        每日亏损阈值（%）
        <input
          type="number"
          :value="s.risk.daily_loss_pct"
          @input="s.risk.daily_loss_pct = optional($event)"
          placeholder="不限"
        />
      </label>
      <label>
        连续亏损上限
        <input
          type="number"
          :value="s.risk.loss_limit"
          @input="s.risk.loss_limit = optional($event)"
          placeholder="不限"
        />
      </label>
    </div>
    <p>当日触发阈值后暂停开仓，保护性退出继续生效。每日以 UTC 零点为界。</p>
  </section>
</template>
