<script setup lang="ts">
import { onMounted } from 'vue'
import ScanPanel from './ScanPanel.vue'
import { Check, FileDown, Play, RefreshCw } from '@lucide/vue'
import type { Job } from '../../types'
import { check, matchesSaved, runCurrent, savedRevision, validate, working } from '../../studio'
import { period, saveFile } from '../../api'
import { writable } from '../../workspace'
defineProps<{ job: Job }>()
onMounted(validate)
</script>
<template>
  <section class="panel">
    <div class="row">
      <h2>运行快照</h2>
      <button class="secondary small" @click="validate">
        <RefreshCw :size="14" />
        重新验证
      </button>
    </div>
    <div class="facts">
      <div>
        <span>策略</span>
        <strong>{{ job.strategy.name }}</strong>
      </div>
      <div>
        <span>运行来源</span>
        <strong>{{ matchesSaved ? '发布版本 v' + savedRevision : '当前编辑内容 · 独立快照' }}</strong>
      </div>
      <div>
        <span>合约 / 周期</span>
        <strong>{{ job.instrument.symbol }} · {{ period(job.strategy.period_secs) }}</strong>
      </div>
      <div>
        <span>数据版本</span>
        <strong class="hash">{{ job.data.version || '尚未选择' }}</strong>
      </div>
      <div>
        <span>每手基础数量</span>
        <strong>{{ job.instrument.lot_size * job.instrument.contract_size }}</strong>
      </div>
      <div>
        <span>最小报价步长</span>
        <strong>{{ job.instrument.tick_size }}</strong>
      </div>
    </div>
    <div v-if="check" class="success-line">
      <Check :size="16" />
      策略编译通过 · 输入已校验 · {{ check.indicators }} 个指标 · {{ check.nodes }} 个共享计算节点 ·
      预热参考 {{ check.warmup_bars }} 根
      <span v-if="check.open_interest_delays?.length">
        · 持仓量 {{ job.data.open_interest?.length || 0 }} 条 · 延迟
        {{ check.open_interest_delays.join(' / ') }} 秒
      </span>
    </div>
    <div v-else class="note">当前配置需要验证。执行前服务端还会校验行情和采样周期。</div>
  </section>
  <section class="panel">
    <h2>模拟资金与交易成本</h2>
    <div class="fields">
      <label>
        初始资金（USDT）
        <input type="number" v-model.number="job.simulation.capital" />
      </label>
      <label>
        单边手续费（bps）
        <input type="number" v-model.number="job.simulation.fee_bps" />
      </label>
      <label>
        单边滑点（bps）
        <input type="number" v-model.number="job.simulation.slippage_bps" />
      </label>
      <label>
        完整价差（bps）
        <input type="number" v-model.number="job.simulation.spread_bps" />
      </label>
      <label>
        维持保证金率（bps）
        <input type="number" v-model.number="job.simulation.maintenance_bps" />
      </label>
      <label>
        下单延迟（秒）
        <input type="number" v-model.number="job.simulation.latency_secs" />
      </label>
      <label>
        每次成交手数上限
        <input
          type="number"
          min="1"
          placeholder="仅受行情流动性约束"
          :value="job.simulation.max_fill_lots"
          @input="
            job.simulation.max_fill_lots = ($event.target as HTMLInputElement).value
              ? ($event.target as HTMLInputElement).valueAsNumber
              : null
          "
        />
      </label>
    </div>
    <p>1 bps 等于 0.01%。发布版本会保存这里的参数。期末保留未平仓位。</p>
  </section>
  <ScanPanel v-if="writable" :job="job" />
  <section class="panel">
    <h2>提交至服务器</h2>
    <p>收到任务编号后可关闭页面。任务使用固定策略和行情快照，仅运行离线模拟。</p>
    <div class="actions spaced">
      <button class="primary" v-if="writable" :disabled="working" @click="runCurrent">
        <Play :size="16" />
        提交回测
      </button>
      <button class="secondary" @click="saveFile(job.strategy.id + '-job.json', job)">
        <FileDown :size="16" />
        导出完整任务
      </button>
    </div>
  </section>
</template>
