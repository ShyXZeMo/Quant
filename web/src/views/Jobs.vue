<script setup lang="ts">
import { computed, ref } from 'vue'
import { FileUp, FlaskConical, Play } from '@lucide/vue'
import {
  examples,
  jobs,
  launch,
  writable,
  selectedBatch,
  moreJobs,
  loadingHistory,
  loadHistory,
} from '../workspace'
import { importText } from '../studio'
import JobTable from '../components/JobTable.vue'
const tab = ref('全部')
const batches = computed(() => [...new Set(jobs.value.flatMap((j) => (j.batch ? [j.batch] : [])))])
const rows = computed(() => {
  const visible = selectedBatch.value
    ? jobs.value
        .filter((j) => j.batch === selectedBatch.value)
        .sort((a, b) => (b.summary?.return_pct ?? -Infinity) - (a.summary?.return_pct ?? -Infinity))
    : jobs.value
  return visible.filter(
    (j) =>
      tab.value === '全部' ||
      (tab.value === '进行中' && ['queued', 'running'].includes(j.status)) ||
      (tab.value === '已完成' && j.status === 'completed') ||
      (tab.value === '其他' && ['failed', 'cancelled'].includes(j.status)),
  )
})
const choice = ref(0)
const input = ref<HTMLInputElement>()
const working = ref(false)
async function start() {
  if (working.value) return
  working.value = true
  try {
    await launch(examples.value[choice.value])
  } finally {
    working.value = false
  }
}
async function upload() {
  const file = input.value?.files?.[0]
  if (!file) return
  input.value!.value = ''
  await importText(await file.text())
}
</script>
<template>
  <div class="page-heading">
    <div>
      <p>服务器接收后独立运行。当前按工作区轮转，每次处理一项任务。</p>
    </div>
    <input type="file" hidden accept=".json" ref="input" @change="upload" />
    <button class="secondary" @click="input?.click()">
      <FileUp :size="16" />
      导入任务快照
    </button>
  </div>
  <div class="panel row wrap" v-if="writable">
    <div>
      <h3>快速运行</h3>
      <p>使用模板自带的离线行情和成本参数。</p>
    </div>
    <div class="actions wrap">
      <select v-model="choice" aria-label="回测模板">
        <option v-for="(e, i) in examples" :value="i" :key="e.strategy.id">{{ e.strategy.name }}</option>
      </select>
      <button class="primary" :disabled="working" @click="start">
        <Play :size="15" />
        提交回测
      </button>
    </div>
  </div>
  <section class="panel spaced">
    <div class="row wrap">
      <div class="segments">
        <button
          v-for="item in ['全部', '进行中', '已完成', '其他']"
          :key="item"
          :class="{ on: tab === item }"
          @click="tab = item"
        >
          {{ item }}
        </button>
      </div>
      <select v-if="batches.length || selectedBatch" v-model="selectedBatch" aria-label="扫描批次">
        <option value="">最近 {{ jobs.length }} 条任务</option>
        <option v-for="id in batches" :value="id" :key="id">
          扫描 {{ id.slice(0, 8) }} · 按收益率排序
        </option>
      </select>
      <span v-else class="caption">最近 {{ jobs.length }} 条任务</span>
    </div>
    <JobTable v-if="rows.length" :rows="rows" />
    <div class="empty" v-else>
      <FlaskConical :size="28" />
      <p>已加载的任务中没有符合条件的记录</p>
    </div>
    <button v-if="moreJobs" class="secondary spaced" @click="loadHistory" :disabled="loadingHistory">
      {{ loadingHistory ? '加载中…' : '加载更早的任务' }}
    </button>
  </section>
</template>
