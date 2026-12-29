<script setup lang="ts">
import { ref, watch } from 'vue'
import { Activity } from '@lucide/vue'
import { api } from '../api'
import { filteredSymbol, venues, time, type Venue } from './marketSources'

type Observation = {
  name: string
  used: boolean
  age_ms?: number
  value?: number
  difference_pct?: number
}
type Result = {
  ts: number
  symbol: string
  total: number | null
  sources: { venue: Venue; source?: string; error?: string; value?: number; samples?: Observation[] }[]
}
const props = defineProps<{ revision: number }>()
const symbol = ref('ETH_USDT')
const group = ref<Venue[]>([])
const result = ref<Result>()
const error = ref('')
const pending = ref(false)
watch(
  [group, symbol, () => props.revision],
  () => {
    result.value = undefined
    error.value = ''
  },
  { deep: true },
)
async function check() {
  const revision = props.revision
  pending.value = true
  error.value = ''
  result.value = undefined
  try {
    const r = await api<Result>('/market-sources/group', 'POST', {
      revision,
      symbol: filteredSymbol(symbol.value),
      venues: group.value,
    })
    if (revision === props.revision) result.value = r
    else error.value = '配置已更改，请重新验证'
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    pending.value = false
  }
}
</script>
<template>
  <section class="pref-block">
    <h2>验证持仓量组合</h2>
    <p>可单选或多选。按已保存的接口验证同一 5 分钟时点的数据，仅影响本次测试。</p>
    <form class="feed-combine" @submit.prevent="check">
      <div class="feed-choice">
        <label v-for="(label, v) in venues" :key="v" class="checkbox">
          <input v-model="group" type="checkbox" :value="v" :disabled="pending" />
          {{ label }}
        </label>
      </div>
      <div class="feed-test">
        <label>
          组合测试合约
          <input
            v-model="symbol"
            maxlength="40"
            :disabled="pending"
            required
            @change="symbol = filteredSymbol(symbol)"
          />
        </label>
        <button class="secondary" :disabled="pending || !group.length || !symbol">
          <Activity :size="15" />
          {{ pending ? '验证中…' : '验证组合' }}
        </button>
      </div>
    </form>
    <div v-if="error" class="feed-error" role="alert">{{ error }}</div>
    <div v-if="result" class="feed-group-result" role="status">
      <small>{{ result.symbol }} · {{ time(result.ts) }} · 本地时间</small>
      <div v-for="r in result.sources" :key="r.venue">
        <div class="feed-flex">
          <span>{{ venues[r.venue] }} · {{ r.source || '不可用' }}</span>
          <b v-if="r.value !== undefined">
            {{ r.value.toLocaleString('zh-CN', { maximumFractionDigits: 8 }) }}
            {{ result.symbol.split('_')[0] }}
          </b>
          <small v-else class="feed-caution">{{ r.error }}</small>
        </div>
        <div class="feed-observation" v-for="item in r.samples" :key="item.name">
          <small :class="{ 'feed-caution': item.used || item.value === undefined }">
            {{ item.name }} ·
            <template v-if="item.value !== undefined && item.age_ms !== undefined">
              收盘前 {{ (item.age_ms / 1000).toFixed(1) }} 秒 ·
              {{ item.value.toLocaleString('zh-CN', { maximumFractionDigits: 8 }) }}
              {{ result.symbol.split('_')[0] }}
              <template v-if="item.used">· 已采用近似值</template>
              <template v-else-if="item.difference_pct !== undefined">
                · 相对历史值 {{ item.difference_pct > 0 ? '+' : ''
                }}{{ item.difference_pct.toFixed(5) }}% · 仅对照
              </template>
              <template v-else>· 仅对照</template>
            </template>
            <template v-else>该时点尚无有效采样</template>
          </small>
        </div>
      </div>
      <div v-if="result.total === null" class="feed-error">有来源缺失，本次不计算合计。</div>
      <div v-else class="feed-ok">
        合计 {{ result.total.toLocaleString('zh-CN', { maximumFractionDigits: 8 }) }}
        {{ result.symbol.split('_')[0] }}
      </div>
    </div>
  </section>
</template>
