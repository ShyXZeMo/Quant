<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Download, RefreshCw } from '@lucide/vue'
import { api, number, saveFile, utc } from '../api'
import { news, go } from '../workspace'
import type { News } from '../types'

const date = (ms: number) => new Date(ms).toISOString().slice(0, 10)
const start = ref(date(Date.now() - 6 * 86400000))
const end = ref(date(Date.now()))
const filter = ref('')
const source = ref('')
const rows = ref<News[]>(news.value)
const busy = ref(false)
const count = ref(50)
const sources = computed(() => [...new Set(rows.value.map((row) => row.source))])
const visible = computed(() =>
  rows.value.filter(
    (row) =>
      (!source.value || source.value === row.source) &&
      row.title.toLowerCase().includes(filter.value.trim().toLowerCase()),
  ),
)
watch([filter, source], () => (count.value = 50))
async function load() {
  const a = Date.parse(start.value),
    b = Date.parse(end.value)
  if (!Number.isFinite(a) || !Number.isFinite(b) || a > b) throw new Error('请选择有效的起止日期')
  busy.value = true
  try {
    rows.value = (await api<News[]>('/events?from=' + a / 1000 + '&to=' + (b / 1000 + 86399))).reverse()
    count.value = 50
    source.value = ''
  } finally {
    busy.value = false
  }
}
watch(news, (value) => {
  if (start.value === date(Date.now() - 6 * 86400000) && end.value === date(Date.now()))
    rows.value = value
})
</script>
<template>
  <section class="panel">
    <div class="row wrap">
      <h2 class="marked">
        事件时间线
        <small>{{ visible.length }} 条</small>
      </h2>
      <button class="link" @click="go('strategies')">设置市场过滤 ↗</button>
    </div>
    <form class="event-tools" @submit.prevent="load">
      <label>
        开始日期 · UTC
        <input type="date" v-model="start" required />
      </label>
      <label>
        结束日期 · UTC
        <input type="date" v-model="end" required />
      </label>
      <label>
        来源
        <select v-model="source">
          <option value="">全部来源</option>
          <option v-for="s in sources" :key="s">{{ s }}</option>
        </select>
      </label>
      <label>
        关键词
        <input type="search" v-model="filter" placeholder="搜索事件标题" />
      </label>
      <button class="primary" :disabled="busy">
        <RefreshCw :size="14" :class="{ spinning: busy }" />
        查询
      </button>
      <button
        type="button"
        class="secondary"
        :disabled="!visible.length"
        @click="saveFile('events.json', [...visible].reverse())"
      >
        <Download :size="14" />
        导出
      </button>
    </form>
    <div v-if="!visible.length" class="empty">
      <h3>当前范围内暂无公开事件</h3>
      <p>可调整日期和筛选条件。回测仅使用策略中已保存的事件。</p>
    </div>
    <div class="event-line" v-for="(item, i) in visible.slice(0, count)" :key="i">
      <time>{{ utc(item.visible_at) }}</time>
      <span class="tag">{{ item.source }}</span>
      <div>
        <b>{{ item.title }}</b>
        <small>发生于 {{ utc(item.occurred_at) }} UTC</small>
      </div>
      <strong class="nums" :class="item.score > 0 ? 'pos' : item.score < 0 ? 'neg' : ''">
        {{ number(item.score) }}
      </strong>
    </div>
    <button v-if="visible.length > count" class="link spaced" @click="count += 50">显示更多</button>
  </section>
</template>
