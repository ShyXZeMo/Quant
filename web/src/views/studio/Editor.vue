<script setup lang="ts">
import { ArrowLeft, ArrowRight } from '@lucide/vue'
import {
  current as job,
  step,
  working,
  save,
  matchesSaved,
  savedRevision,
  draftRevision,
  notes,
} from '../../studio'
import { writable } from '../../workspace'
import { saveFile } from '../../api'
import DataInput from './DataInput.vue'
import Filters from './Filters.vue'
import Signals from './Signals.vue'
import Position from './Position.vue'
import Review from './Review.vue'
const steps = ['数据输入', '市场过滤', '信号与入场', '仓位与风控', '验证与运行']
const hints = ['合约与行情', '方向与事件', '触发与确认', '仓位与保护', '复核与运行']
function navigate(index: number) {
  step.value = index
  window.scrollTo(0, 0)
}
</script>

<template>
  <div v-if="job" class="panel studio">
    <div class="work-header">
      <div class="editor-title">
        <input
          aria-label="策略名称"
          v-model="job.strategy.name"
          maxlength="80"
          placeholder="输入策略名称"
        />
        <span class="tag" :class="{ completed: matchesSaved }">
          {{
            matchesSaved
              ? '已发布 v' + savedRevision
              : draftRevision
                ? '草稿 #' + draftRevision
                : '编辑中'
          }}
        </span>
      </div>
      <div class="actions">
        <button class="link" title="导出当前运行快照" @click="saveFile(job.strategy.id + '.json', job)">
          导出 JSON
        </button>
        <template v-if="writable">
          <button class="secondary small" @click="save(true)" :disabled="working">保存草稿</button>
          <button
            class="primary small"
            title="发布当前策略、行情和模拟成本"
            @click="save(false)"
            :disabled="working || matchesSaved"
          >
            保存版本
          </button>
        </template>
      </div>
    </div>
    <div class="steps">
      <button
        v-for="(v, i) in steps"
        :key="v"
        :class="{ selected: i === step, past: i < step }"
        @click="navigate(i)"
      >
        <span>0{{ i + 1 }}</span>
        <div>
          <b>{{ v }}</b>
          <small>{{ hints[i] }}</small>
        </div>
      </button>
    </div>
    <div v-for="note in notes" :key="note" class="note spaced">{{ note }}</div>
    <div class="editor-grid">
      <div class="stack">
        <DataInput v-if="step === 0" :job="job" />
        <Filters v-else-if="step === 1" :job="job" />
        <Signals v-else-if="step === 2" :s="job.strategy" />
        <Position v-else-if="step === 3" :job="job" />
        <Review v-else :job="job" />
        <div class="row step-nav">
          <button class="secondary" v-if="step > 0" @click="navigate(step - 1)">
            <ArrowLeft :size="16" />
            上一步
          </button>
          <span class="grow"></span>
          <button class="primary" v-if="step < 4" @click="navigate(step + 1)">
            下一步
            <ArrowRight :size="16" />
          </button>
        </div>
      </div>
      <details class="help">
        <summary>公式参考与当前指标</summary>
        <h3>当前指标</h3>
        <p v-if="!job.strategy.indicators.length">在第一步添加指标，可在条件中使用它的 ID。</p>
        <div class="refs" v-for="i in job.strategy.indicators" :key="i.id">
          <code>cur.{{ i.id }}</code>
          <small>{{ i.name }}</small>
        </div>
        <h3>公式参考</h3>
        <p>
          <code>cur</code>
          当前预览或收盘
        </p>
        <p>
          <code>prev</code>
          前一完整周期
        </p>
        <p>
          <code>bar</code>
          清洗后的已收盘数据
        </p>
        <p>
          <code>hour</code>
          最新完整小时
        </p>
        <p>
          <code>m5</code>
          已收盘的 5 分钟线
        </p>
        <details open>
          <summary>常用变量</summary>
          <p>
            <code>price</code>
            收盘价
          </p>
          <p>
            <code>mark</code>
            标记价
          </p>
          <p>
            <code>entry</code>
            入场均价
          </p>
          <p>
            <code>gain</code>
            顺向涨幅 %
          </p>
          <p>
            <code>age</code>
            持仓小时数
          </p>
        </details>
        <details>
          <summary>支持的时序函数</summary>
          <p>
            SMA、EMA、RMA、WMA、STD、REF、HHV、LLV、RSI、ATR、UTTRAIL、UTCROSS、HULL、CROSS、CROSSUNDER、STC、STCTURN、STDIR、QQETRAIL
          </p>
        </details>
      </details>
    </div>
  </div>
</template>
