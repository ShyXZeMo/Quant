<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Copy, Download, History, Trash2, Plus, PanelLeft } from '@lucide/vue'
import { api, asset, saveFile, utc, period, notify } from '../api'
import { createStrategy, openEntry, importText, template, current, draftRevision } from '../studio'
import { examples, loadAssets, strategies, writable } from '../workspace'
import type { Entry, Strategy, Job } from '../types'
import Editor from './studio/Editor.vue'

const input = ref<HTMLInputElement>()
const search = ref('')
const tab = ref('全部模板')
const collapsed = ref(false)
const mobileOpen = ref(false)
const versions = ref<Entry[]>([])
const list = computed(() =>
  strategies.value.filter((row) => {
    if ((tab.value === '草稿' && !row.draft) || (tab.value === '已发布' && row.draft)) return false
    return (row.name + ' ' + row.asset).toLowerCase().includes(search.value.trim().toLowerCase())
  }),
)
const templates = computed(() =>
  examples.value.filter((job) =>
    job.strategy.name.toLowerCase().includes(search.value.trim().toLowerCase()),
  ),
)
const active = computed(() => current.value?.strategy)
function make(item?: Job) {
  if (item) template(item)
  else createStrategy()
  closePicker()
}
function closePicker() {
  mobileOpen.value = false
  versions.value = []
}
async function select(row: Entry, duplicate = false) {
  await openEntry(row, duplicate)
  closePicker()
}
async function upload() {
  const file = input.value?.files?.[0]
  if (!file) return
  input.value!.value = ''
  await importText(await file.text())
  closePicker()
}
async function history(row: Entry) {
  versions.value =
    versions.value[0]?.asset === row.asset
      ? []
      : await api<Entry[]>('/assets/strategy/' + row.asset + '/versions')
}
async function discard(row: Entry) {
  if (!window.confirm('确认删除草稿「' + row.name + '」？已发布版本将保留。')) return
  await api('/assets/strategy/' + row.asset + '?draft=true&revision=' + row.revision, 'DELETE')
  if (active.value?.id === row.asset) draftRevision.value = 0
  await loadAssets()
  notify('草稿已删除')
}
async function exportEntry(row: Entry) {
  const { content } = await asset<Strategy | Job>(row)
  saveFile(row.asset + '-' + (row.draft ? 'draft-' : 'v') + row.revision + '.json', content)
}
onMounted(async () => {
  if (current.value) return
  const row = strategies.value[0]
  if (row) await openEntry(row)
  else template(examples.value[0])
})
</script>
<template>
  <div class="catalog-layout" :class="{ collapsed }">
    <button class="secondary catalog-toggle" @click="mobileOpen = !mobileOpen">
      <PanelLeft :size="16" />
      {{ mobileOpen ? '收起列表' : '切换模板' }}
    </button>
    <aside class="panel catalog-sidebar" :class="{ opened: mobileOpen }">
      <div class="row">
        <h3>
          模板列表
          <small>{{ strategies.length }}</small>
        </h3>
        <button class="link shrink-list" @click="collapsed = true">收起列表</button>
      </div>
      <div class="catalog-actions">
        <button class="secondary" @click="make()">
          <Plus :size="13" />
          新建模板
        </button>
        <button class="secondary" @click="input?.click()">导入任务</button>
        <input type="file" ref="input" accept=".json" hidden @change="upload" />
      </div>
      <select v-model="tab" aria-label="筛选策略">
        <option v-for="v in ['全部模板', '已发布', '草稿', '内置模板']" :key="v">{{ v }}</option>
      </select>
      <input
        v-if="strategies.length || search"
        v-model="search"
        type="search"
        placeholder="查找名称或 ID"
        aria-label="查找模板"
      />
      <div class="profile-list" v-if="tab !== '内置模板'">
        <div
          class="profile"
          v-for="row in list"
          :key="row.asset + row.draft"
          :class="{ selected: active?.id === row.asset }"
        >
          <button class="profile-name" @click="select(row)">
            <strong>{{ row.name }}</strong>
            <small>
              {{ row.draft ? '草稿 #' : '已发布 v' }}{{ row.revision }} · {{ utc(row.created).slice(5) }}
            </small>
          </button>
          <div class="actions">
            <button class="icon" aria-label="复制模板" title="复制模板" @click="select(row, true)">
              <Copy :size="14" />
            </button>
            <button class="icon" aria-label="导出" title="导出" @click="exportEntry(row)">
              <Download :size="14" />
            </button>
            <button
              class="icon"
              v-if="!row.draft"
              aria-label="版本历史"
              title="版本历史"
              @click="history(row)"
            >
              <History :size="14" />
            </button>
            <button
              class="icon danger"
              v-else-if="writable"
              aria-label="删除草稿"
              title="删除草稿"
              @click="discard(row)"
            >
              <Trash2 :size="14" />
            </button>
          </div>
          <div v-if="!row.draft && versions[0]?.asset === row.asset" class="versions">
            <b>历史版本</b>
            <div v-for="v in versions" :key="v.revision">
              <small>v{{ v.revision }} · {{ utc(v.created) }}</small>
              <button class="link" @click="select(v, true)">从此版创建副本</button>
              <button class="icon" @click="exportEntry(v)" aria-label="导出版本">
                <Download :size="14" />
              </button>
            </div>
          </div>
        </div>
        <p v-if="!list.length && !['全部模板', '内置模板'].includes(tab)">没有符合条件的模板</p>
      </div>
      <div class="profile-list" v-if="['全部模板', '内置模板'].includes(tab)">
        <h4>内置模板</h4>
        <button
          class="profile profile-name"
          v-for="item in templates"
          :key="item.strategy.id"
          :class="{
            selected:
              item.strategy.name === active?.name && !strategies.some((s) => s.asset === active?.id),
          }"
          @click="make(item)"
        >
          <strong>{{ item.strategy.name }}</strong>
          <small>
            {{ period(item.strategy.period_secs) }} · {{ item.strategy.indicators.length }} 个指标
          </small>
        </button>
        <p v-if="!templates.length && !list.length">未找到匹配模板</p>
      </div>
    </aside>
    <div class="catalog-detail">
      <button v-if="collapsed" class="link expand-list" @click="collapsed = false">展开模板列表</button>
      <Editor v-if="current" />
      <button v-else class="secondary" @click="createStrategy">新建模板</button>
    </div>
  </div>
</template>
