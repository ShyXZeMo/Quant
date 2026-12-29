<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { X, Activity, Save, TriangleAlert } from '@lucide/vue'
import { api } from '../api'
import {
  available,
  columns,
  create,
  detail,
  example,
  filteredSymbol,
  kinds,
  symbolList,
  venues,
  type Kind,
  type Provider,
  type Reading,
} from './marketSources'

const props = defineProps<{
  initial: Provider
  editing: boolean
  save: (p: Provider) => Promise<void>
}>()
const emit = defineEmits<{ close: [] }>()
const dialog = ref<HTMLDialogElement>()
const p = ref<Provider>(JSON.parse(JSON.stringify(props.initial)))
const symbols = ref(p.value.symbols.join(', '))
const checking = ref(false)
const saving = ref(false)
const message = ref('')
const reading = ref('')
const preset = computed(() => p.value.kind === 'snapshot' && p.value.venue === 'binance')
const collected = computed(() => ['stream', 'snapshot'].includes(p.value.kind))
const testSymbol = ref(p.value.symbols[0] || 'ETH_USDT')
const format = computed({
  get: () => (p.value.columns ? 'mapped' : 'native'),
  set: (v: string) => {
    p.value.columns = v === 'mapped' ? columns(p.value.kind) : undefined
  },
})
function selectType(kind: Kind) {
  const next = create(p.value.venue, kind)
  if (p.value.name !== create(p.value.venue, p.value.kind).name) next.name = p.value.name
  next.mode = p.value.mode === 'preferred' && kind === 'snapshot' ? 'disabled' : p.value.mode
  p.value = next
}
function applyPreset() {
  const next = create('binance', 'snapshot')
  p.value = { ...next, name: p.value.name || next.name, mode: p.value.mode }
}
function payload() {
  return {
    ...p.value,
    name: p.value.name.trim(),
    url: p.value.url.trim(),
    symbols: symbolList(symbols.value),
  }
}
function error(e: unknown) {
  return e instanceof Error ? e.message : String(e)
}
async function probe() {
  if (checking.value || saving.value) return
  checking.value = true
  message.value = reading.value = ''
  try {
    const provider = payload()
    const symbol = filteredSymbol(testSymbol.value)
    const r = await api<Reading>('/market-sources/test', 'POST', {
      provider,
      venue: provider.venue,
      kind: provider.kind,
      symbol,
    })
    reading.value = detail(r)
  } catch (e) {
    message.value = error(e)
  } finally {
    checking.value = false
  }
}
async function submit() {
  if (checking.value || saving.value) return
  message.value = ''
  saving.value = true
  try {
    await props.save(payload())
    dialog.value?.close()
  } catch (e) {
    message.value = error(e)
  } finally {
    saving.value = false
  }
}
const barFields = {
  open: '开盘',
  high: '最高',
  low: '最低',
  close: '收盘',
  volume: '基础币成交量',
} as const
watch(
  [p, testSymbol, symbols],
  () => {
    message.value = reading.value = ''
  },
  { deep: true },
)
onMounted(() => dialog.value?.showModal())
</script>
<template>
  <dialog
    class="feed-editor"
    ref="dialog"
    @close="emit('close')"
    aria-labelledby="feed-title"
    @cancel="saving && $event.preventDefault()"
  >
    <form @submit.prevent="submit">
      <header class="feed-flex">
        <div>
          <small>{{ venues[p.venue] }} · USDT 永续</small>
          <h2 id="feed-title">{{ editing ? '编辑接口' : '新增接口' }}</h2>
        </div>
        <button class="icon" type="button" aria-label="关闭" :disabled="saving" @click="dialog?.close()">
          <X :size="18" />
        </button>
      </header>
      <fieldset class="feed-body" :disabled="checking || saving">
        <div class="feed-pair">
          <label>
            数据类型
            <select
              :value="p.kind"
              @change="selectType(($event.target as HTMLSelectElement).value as Kind)"
            >
              <template v-for="(text, k) in kinds" :key="k">
                <option v-if="k !== 'stream' || p.venue === 'binance'" :value="k">{{ text }}</option>
              </template>
            </select>
          </label>
          <label>
            使用方式
            <select v-model="p.mode">
              <option value="disabled">停用 · 仅保存</option>
              <option v-if="p.kind !== 'snapshot'" value="preferred">优先 · 先于原生</option>
              <option value="fallback">
                {{ p.kind === 'snapshot' ? '采样备用 · 近似值' : '备用 · 原生失败后' }}
              </option>
            </select>
          </label>
        </div>
        <label>
          接口名称
          <input v-model="p.name" placeholder="例如 币安持仓历史备用" maxlength="40" required />
        </label>
        <label>
          适用合约
          <input
            v-model="symbols"
            placeholder="ETH_USDT, BTC_USDT"
            maxlength="680"
            :required="collected"
          />
          <small>
            {{
              collected
                ? '指定 1 至 4 个合约。启用后由服务器持续采集，最多保存 7 天。'
                : '逗号分隔，留空表示所有 USDT 永续合约。'
            }}
          </small>
        </label>
        <div v-if="p.kind === 'snapshot'" class="feed-risk">
          <TriangleAlert :size="16" />
          <span>
            这是近似持仓量。只取收盘前 120
            秒内发布并收到的单边基础币数量，可能改变历史信号。缺少预热数据时不会回填。
          </span>
        </div>
        <div v-if="p.kind === 'stream'" class="feed-tip">
          币安官方 USDⓈ-M 推送。只保存已确认的 1
          分钟线，较大周期由连续分钟线合成。启用前的历史仍需其他接口提供。
        </div>
        <label>
          {{ p.kind === 'stream' ? '订阅地址' : '公开 HTTPS 地址' }}
          <textarea
            v-model="p.url"
            :placeholder="example(p.kind)"
            :readonly="p.kind === 'stream'"
            :rows="p.kind === 'stream' ? 1 : 3"
            required
            maxlength="768"
            spellcheck="false"
            autocomplete="off"
          />
          <small v-if="p.kind !== 'stream'">
            仅支持公开 GET。请使用有权访问的服务，勿填写密钥或登录信息。
          </small>
        </label>
        <button v-if="preset" class="link" type="button" @click="applyPreset">
          恢复 LiquidVision 免密示例
        </button>
        <details class="feed-help" v-if="p.kind !== 'stream'">
          <summary>地址变量与时间边界</summary>
          <div v-pre>
            <p>{exchange} 交易所 · {base} 基础币 · {symbol} 平台合约名 · {contract} 交易所合约名</p>
            <p>{period} 周期名称 · {step} 周期秒数 · {limit} 请求条数</p>
            <p>
              {start_s}、{end_s} 为秒，{start_ms}、{end_ms} 为毫秒。K
              线按开盘时间请求，含起点、不含终点。持仓量包含两个端点。
            </p>
            <p>{last_s}、{last_ms} 将终点减一秒或一毫秒。{after_ms} 将终点加一毫秒。</p>
          </div>
        </details>
        <label v-if="p.kind !== 'stream'">
          响应格式
          <select v-model="format" :disabled="available(p).length === 1">
            <option v-if="available(p).includes('native')" value="native">
              {{ venues[p.venue] }} 原生格式
            </option>
            <option v-if="available(p).includes('mapped')" value="mapped">自定义 JSON 字段</option>
          </select>
        </label>
        <div v-if="p.columns" class="feed-fields">
          <small>使用 JSON 指针。列表在根节点时留空，字段相对每一行填写。数值须按基础币计量。</small>
          <div class="feed-pair">
            <label>
              列表路径
              <input v-model="p.columns.rows" placeholder="/data/list" />
            </label>
            <label>
              合约字段
              <input v-model="p.columns.symbol" placeholder="/symbol" />
            </label>
            <label>
              交易所字段（可选）
              <input v-model="p.columns.exchange" placeholder="/exchange" />
            </label>
            <label>
              时间戳
              <input v-model="p.columns.time" required placeholder="/timestamp" />
            </label>
            <label>
              时间单位
              <select v-model="p.columns.unit">
                <option value="millis">毫秒</option>
                <option value="seconds">秒</option>
              </select>
            </label>
            <template v-if="p.kind === 'candles'">
              <label>
                时间含义
                <select v-model="p.columns.open_time">
                  <option :value="true">开盘</option>
                  <option :value="false">收盘整点</option>
                </select>
              </label>
              <label v-for="(text, k) in barFields" :key="k">
                {{ text }}
                <input v-model="p.columns[k]" required />
              </label>
            </template>
            <label v-else>
              单边持仓量
              <input v-model="p.columns.value" placeholder="/oi" required />
            </label>
          </div>
        </div>
        <small v-else-if="p.kind === 'contracts'">
          只用于图表、回测和本地模拟。交易所账户仍按官方合约规格执行。
        </small>
        <div class="feed-test">
          <label>
            测试合约
            <input v-model="testSymbol" maxlength="40" />
          </label>
          <button type="button" class="secondary" @click="probe">
            <Activity :size="15" />
            {{ checking ? '测试中…' : '从服务器测试' }}
          </button>
        </div>
      </fieldset>
      <div class="feed-footer">
        <div v-if="message" class="feed-error" role="alert">{{ message }}</div>
        <div v-if="reading" class="feed-ok" role="status">{{ reading }}</div>
        <div class="feed-flex">
          <span>
            {{ p.mode === 'disabled' ? '保存后仍处于停用状态' : '保存后应用于新的公开行情读取' }}
          </span>
          <button class="primary" :disabled="checking || saving">
            <Save :size="15" />
            保存接口
          </button>
        </div>
      </div>
    </form>
  </dialog>
</template>
