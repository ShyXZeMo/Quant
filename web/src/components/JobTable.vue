<script setup lang="ts">
import { ArrowUpRight, Copy, Square } from '@lucide/vue'
import type { JobRow } from '../types'
import { editSnapshot } from '../studio'
import { cancel, report, writable } from '../workspace'
import { percent, utc } from '../api'
defineProps<{ rows: JobRow[] }>()
const labels = {
  queued: '排队中',
  running: '运行中',
  completed: '已完成',
  cancelled: '已取消',
  failed: '失败',
}
</script>

<template>
  <div class="table-wrap">
    <table class="jobs-table">
      <thead>
        <tr>
          <th>策略 / 快照</th>
          <th>状态</th>
          <th>提交时间 · UTC</th>
          <th>行情进度</th>
          <th>收益率</th>
          <th>最大回撤</th>
          <th>操作</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="row in rows" :key="row.id">
          <td>
            <strong>{{ row.name }}</strong>
            <small>
              {{ row.source_revision ? '版本 v' + row.source_revision : '独立快照' }} ·
              {{ row.id.slice(0, 8) }}
            </small>
            <small v-if="row.batch" class="params" :title="JSON.stringify(row.parameters)">
              扫描 {{ row.batch.slice(0, 6) }} ·
              {{
                Object.entries(row.parameters || {})
                  .map(([k, v]) => k.split('/').pop() + ' = ' + v)
                  .join(' · ')
              }}
            </small>
            <div v-if="row.error" class="inline-error">{{ row.error }}</div>
          </td>
          <td>
            <span class="tag" :class="row.status">{{ labels[row.status] }}</span>
          </td>
          <td>{{ utc(row.created) }}</td>
          <td class="nums">{{ row.done.toLocaleString() }} / {{ row.total.toLocaleString() }}</td>
          <td class="nums" :class="row.summary ? (row.summary.return_pct >= 0 ? 'pos' : 'neg') : ''">
            {{ row.summary ? percent(row.summary.return_pct) : '—' }}
          </td>
          <td class="nums">{{ row.summary ? row.summary.max_drawdown_pct.toFixed(2) + '%' : '—' }}</td>
          <td>
            <div class="actions end">
              <button v-if="row.summary" class="link" @click="report(row)">
                报告
                <ArrowUpRight :size="14" />
              </button>
              <button
                v-if="writable && ['queued', 'running'].includes(row.status)"
                class="danger link"
                @click="cancel(row)"
              >
                <Square :size="13" />
                取消
              </button>
              <button
                class="icon"
                title="复制运行快照"
                aria-label="复制运行快照"
                @click="editSnapshot(row)"
              >
                <Copy :size="15" />
              </button>
            </div>
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
<style scoped>
.params {
  white-space: normal;
  overflow-wrap: anywhere;
  max-width: 270px;
}
</style>
