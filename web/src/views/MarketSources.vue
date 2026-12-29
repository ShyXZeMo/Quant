<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import {
  Activity,
  Plus,
  ArrowUp,
  ArrowDown,
  Pencil,
  Trash2,
  RefreshCw,
  ShieldCheck,
  Radio,
  Database,
  Server,
} from '@lucide/vue'
import { api, notify } from '../api'
import SourceEditor from './SourceEditor.vue'
import MarketGroupTest from './MarketGroupTest.vue'
import {
  venues,
  kinds,
  modes,
  create,
  detail,
  channel,
  channels,
  filteredSymbol,
  time,
  type Kind,
  type Venue,
  type Provider,
  type Config,
  type Status,
  type Reading,
} from './marketSources'

const venue = ref<Venue>('binance')
const symbol = ref('ETH_USDT')
const data = ref<Status>()
const busy = ref('')
const error = ref('')
const results = ref<Record<string, { ok: boolean; text: string }>>({})
watch([venue, symbol], () => {
  results.value = {}
})
const editor = ref<{ provider: Provider; index: number }>()
const config = computed(() => data.value?.config || { providers: [], connected: false })
const active = computed(() => config.value.providers.filter((p) => p.mode !== 'disabled').length)
const list = computed(() =>
  config.value.providers.map((p, index) => ({ p, index })).filter(({ p }) => p.venue === venue.value),
)
const channelsView = computed(() =>
  channels.map((k) => {
    const all = list.value.filter(({ p }) => channel(p.kind) === k)
    const rank = (p: Provider) =>
      p.mode === 'preferred' ? 0 : p.mode === 'disabled' ? 4 : p.kind === 'snapshot' ? 3 : 2
    const sorted = all.sort((a, b) => rank(a.p) - rank(b.p))
    return {
      k,
      groups: [
        sorted.filter(({ p }) => p.mode === 'preferred'),
        sorted.filter(({ p }) => p.mode !== 'preferred'),
      ],
    }
  }),
)
const names = { candles: '合约 K 线', interest: '合约持仓量', contracts: '合约规格' }
const hosts = {
  binance: 'fapi.binance.com',
  gate: 'api.gateio.ws',
  okx: 'openapi.okx.com',
  bitget: 'api.bitget.com',
}
const address = (p: Provider) => p.url.split('/')[2] || ''
const fail = (e: unknown) => {
  error.value = e instanceof Error ? e.message : String(e)
}
async function load() {
  busy.value = 'refresh'
  error.value = ''
  try {
    data.value = await api<Status>('/market-sources')
    results.value = {}
  } catch (e) {
    fail(e)
  } finally {
    busy.value = ''
  }
}
async function save(providers: Provider[], connected = config.value.connected) {
  if (!data.value || busy.value) return
  busy.value = 'save'
  error.value = ''
  try {
    const config: Config = { providers, connected }
    data.value = await api<Status>('/market-sources', 'PUT', { revision: data.value.revision, config })
    results.value = {}
    notify('行情接口已保存')
  } finally {
    busy.value = ''
  }
}
function manage(action: Promise<void>) {
  action.catch(fail)
}
function open(kind: Kind, index = -1) {
  error.value = ''
  editor.value = {
    index,
    provider: index < 0 ? create(venue.value, kind) : config.value.providers[index],
  }
}
async function insert(provider: Provider) {
  const items = config.value.providers.slice()
  const index = editor.value?.index ?? -1
  if (index < 0) items.push(provider)
  else items[index] = provider
  await save(items)
}
function remove(index: number) {
  const p = config.value.providers[index]
  if (!window.confirm('移除「' + p.name + '」的配置？已完成的回测会保留。')) return
  manage(save(config.value.providers.filter((_, i) => i !== index)))
}
function connected() {
  const enabled = !config.value.connected
  if (
    enabled &&
    !window.confirm(
      '允许新建的交易所任务使用已启用的行情接口？持仓量采样可能影响信号。成交、合约规格和下单仍由账户交易所处理。',
    )
  )
    return
  manage(save(config.value.providers, enabled))
}
function adjacent(index: number, dir: number) {
  const providers = config.value.providers,
    p = providers[index]
  if (p.mode === 'disabled') return -1
  for (let i = index + dir; i >= 0 && i < providers.length; i += dir) {
    const q = providers[i]
    if (
      p.venue === q.venue &&
      channel(p.kind) === channel(q.kind) &&
      p.mode === q.mode &&
      (p.kind === 'snapshot') === (q.kind === 'snapshot')
    )
      return i
  }
  return -1
}
function move(index: number, dir: number) {
  const next = adjacent(index, dir)
  if (next < 0) return
  const items = config.value.providers.slice()
  ;[items[index], items[next]] = [items[next], items[index]]
  manage(save(items))
}
async function test(kind: Kind, index = -1) {
  const provider = index < 0 ? undefined : config.value.providers[index]
  const key = index < 0 ? kind : String(index)
  busy.value = key
  error.value = ''
  const name = filteredSymbol(symbol.value)
  try {
    const r = await api<Reading>('/market-sources/test', 'POST', {
      provider,
      kind,
      venue: venue.value,
      symbol: name,
    })
    results.value[key] = { ok: true, text: detail(r) }
  } catch (e) {
    results.value[key] = { ok: false, text: e instanceof Error ? e.message : String(e) }
  } finally {
    busy.value = ''
  }
}
onMounted(load)
</script>
<template>
  <div class="pref-main feeds">
    <section class="pref-block">
      <header class="feed-flex">
        <h2>行情接口</h2>
        <div class="feed-actions">
          <button class="icon" title="刷新状态" aria-label="刷新状态" :disabled="!!busy" @click="load">
            <RefreshCw :size="15" />
          </button>
          <button class="primary small" :disabled="!!busy || !data" @click="open('candles')">
            <Plus :size="16" />
            新增接口
          </button>
        </div>
      </header>
      <p>按交易所独立选源。依次尝试优先接口、原生接口和备用接口。多所持仓量仍须同一时刻全部到齐。</p>
      <div v-if="error" class="feed-error" role="alert">{{ error }}</div>
      <template v-if="data">
        <div class="feed-toolbar">
          <nav aria-label="行情交易所" class="feed-venues">
            <button
              v-for="(text, v) in venues"
              :key="v"
              :aria-pressed="venue === v"
              :disabled="!!busy"
              @click="venue = v"
            >
              {{ text }}
            </button>
          </nav>
          <label class="inline">
            测试
            <input
              v-model="symbol"
              aria-label="测试合约"
              maxlength="40"
              :disabled="!!busy"
              @change="symbol = filteredSymbol(symbol)"
            />
          </label>
        </div>
        <section
          v-for="{ k, groups } in channelsView"
          :key="k"
          class="feed-group"
          :aria-label="names[k]"
        >
          <div class="feed-flex">
            <h3>{{ names[k] }}</h3>
            <button
              class="link"
              :aria-label="'新增' + names[k] + '接口'"
              :disabled="!!busy"
              @click="open(k)"
            >
              <Plus :size="14" />
              添加
            </button>
          </div>
          <template v-for="(group, n) in groups" :key="n">
            <div v-if="n === 1" class="feed-row">
              <div class="feed-flex">
                <div class="feed-name">
                  <Server :size="15" />
                  <b>{{ venues[venue] }} 官方</b>
                  <span class="feed-tag">原生</span>
                </div>
                <button
                  class="secondary small"
                  :aria-label="'测试原生' + names[k]"
                  :disabled="!!busy || !symbol"
                  @click="test(k)"
                >
                  <Activity :size="14" />
                  {{ busy === k ? '测试中…' : '测试' }}
                </button>
              </div>
              <small>{{ hosts[venue] }} {{ k === 'interest' ? '· 5 分钟 · 单边基础币' : '' }}</small>
              <div v-if="results[k]" role="status" :class="results[k].ok ? 'feed-ok' : 'feed-error'">
                {{ results[k].text }}
              </div>
            </div>
            <div v-for="{ p, index } in group" :key="p.name" class="feed-row" :data-source="p.name">
              <div class="feed-flex">
                <div class="feed-name">
                  <Radio :size="15" v-if="p.kind === 'stream' || p.kind === 'snapshot'" />
                  <Database v-else :size="15" />
                  <b>{{ p.name }}</b>
                  <span class="feed-tag" :class="p.mode">{{ modes[p.mode] }}</span>
                </div>
                <div class="feed-actions">
                  <template v-if="adjacent(index, -1) >= 0 || adjacent(index, 1) >= 0">
                    <button
                      class="icon"
                      title="上移"
                      aria-label="上移"
                      :disabled="!!busy || adjacent(index, -1) < 0"
                      @click="move(index, -1)"
                    >
                      <ArrowUp :size="15" />
                    </button>
                    <button
                      class="icon"
                      title="下移"
                      aria-label="下移"
                      :disabled="!!busy || adjacent(index, 1) < 0"
                      @click="move(index, 1)"
                    >
                      <ArrowDown :size="15" />
                    </button>
                  </template>
                  <button
                    class="icon"
                    title="编辑"
                    aria-label="编辑"
                    :disabled="!!busy"
                    @click="open(p.kind, index)"
                  >
                    <Pencil :size="15" />
                  </button>
                  <button
                    class="icon"
                    title="移除"
                    aria-label="移除"
                    :disabled="!!busy"
                    @click="remove(index)"
                  >
                    <Trash2 :size="15" />
                  </button>
                  <button
                    class="secondary small"
                    :disabled="!!busy || !symbol"
                    @click="test(p.kind, index)"
                  >
                    <Activity :size="14" />
                    {{ busy === String(index) ? '测试中…' : '测试' }}
                  </button>
                </div>
              </div>
              <small>
                {{ address(p) }} · {{ kinds[p.kind] }} · {{ p.symbols.join('、') || '全部合约' }}
              </small>
              <small v-if="p.kind === 'snapshot'" class="feed-caution">
                仅作近似采样，排在精确历史之后
              </small>
              <template v-if="data.health[index]">
                <small v-if="data.health[index].last">
                  {{ time(data.health[index].last!.checked) }} · {{ data.health[index].last!.message }}
                </small>
                <small v-for="s in data.health[index].observations" :key="s.symbol">
                  {{ s.symbol }} · {{ s.count }} 笔{{ s.last ? ' · 最新 ' + time(s.last) : '' }}
                </small>
              </template>
              <div
                v-if="results[index]"
                role="status"
                :class="results[index].ok ? 'feed-ok' : 'feed-error'"
              >
                {{ results[index].text }}
              </div>
            </div>
          </template>
        </section>
        <div v-if="venue === 'binance'" class="feed-quick">
          <b>免密采集</b>
          <button class="link" :disabled="!!busy" @click="open('stream')">币安收盘推送</button>
          <button class="link" :disabled="!!busy" @click="open('snapshot')">
            LiquidVision 持仓快照
          </button>
          <small>启用后由服务器采集，无法补录启用前的分钟线或快照。</small>
        </div>
      </template>
      <p v-else-if="busy">读取配置中…</p>
    </section>
    <MarketGroupTest v-if="data" :revision="data.revision" />
    <section v-if="data" class="pref-block">
      <div class="feed-flex">
        <h2>使用范围</h2>
        <span class="pref-count">已启用 {{ active }} 个 · 版本 {{ data.revision }}</span>
      </div>
      <p>
        保存后用于全站公开行情图表、新回测和新模拟任务。运行中的交易任务保留启动时的接口方案。更改来源后，等待执行的任务可能需要重新复核。
      </p>
      <label class="checkbox feed-live">
        <input
          type="checkbox"
          :checked="config.connected"
          :disabled="!!busy"
          @click.prevent="connected"
        />
        允许新交易所任务使用自定义 K 线和持仓量
      </label>
      <small>
        <ShieldCheck :size="14" />
        账户连接、下单和交易所执行规格始终使用原交易所接口。启用采样可能改变策略信号。
      </small>
    </section>
    <SourceEditor
      v-if="editor"
      :initial="editor.provider"
      :editing="editor.index !== -1"
      :save="insert"
      @close="editor = undefined"
    />
  </div>
</template>
<style src="../styles/marketSources.css"></style>
