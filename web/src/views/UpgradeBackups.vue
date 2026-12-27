<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Archive, ChevronDown, Download, RefreshCw } from '@lucide/vue'
import { api, request, saveFile } from '../api'

interface Backup {
  id: string
  target: string
  created: number
  bytes: number
}
const emit = defineEmits<{ downloading: [active: boolean] }>()
const files = ref<Backup[]>([])
const expanded = ref(false)
const visible = computed(() => (expanded.value ? files.value : files.value.slice(0, 1)))
const loading = ref(false)
const saving = ref('')
const issue = ref('')
const date = (created: number) => new Date(created * 1000).toLocaleString('zh-CN', { hour12: false })
function size(n: number) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024
    i++
  }
  return Number(n.toFixed(1)) + ' ' + units[i]
}

async function load() {
  if (loading.value || saving.value) return
  loading.value = true
  issue.value = ''
  try {
    files.value = await api<Backup[]>('/software/backups')
  } catch (e) {
    files.value = []
    issue.value = e instanceof Error ? e.message : '暂时无法读取备份'
  } finally {
    loading.value = false
  }
}
onMounted(load)

// Use the browser download shelf for small snapshots. On supported desktop
// browsers, a large snapshot can stream straight into the selected file.
type SavePicker = (opts: { suggestedName: string }) => Promise<FileSystemFileHandle>
async function download(b: Backup) {
  if (loading.value || saving.value) return
  saving.value = b.id
  emit('downloading', true)
  issue.value = ''
  try {
    const name = 'QuantXZeMo-before-' + b.id + '.zip'
    const browser = window as Window & { showSaveFilePicker?: SavePicker }
    const file =
      b.bytes >= 128 * 1024 * 1024
        ? await browser.showSaveFilePicker?.({ suggestedName: name })
        : undefined
    const res = await request('/software/backups/' + encodeURIComponent(b.id), 'POST')
    if (!res.body || res.headers.get('Content-Type') !== 'application/zip') throw Error('未收到备份文件')
    if (file) await res.body.pipeTo(await file.createWritable())
    else saveFile(name, await res.blob())
  } catch (e) {
    if (!(e instanceof DOMException && e.name === 'AbortError'))
      issue.value = e instanceof Error ? e.message : '下载中断，请重新下载'
  } finally {
    saving.value = ''
    emit('downloading', false)
  }
}
</script>

<template>
  <section class="pref-block backup-section" aria-label="升级备份">
    <div class="pref-heading">
      <h2>升级备份</h2>
      <button
        type="button"
        class="backup-refresh"
        aria-label="刷新升级备份"
        :disabled="loading || !!saving"
        @click="load"
      >
        <RefreshCw :size="15" :class="{ spinning: loading }" />
      </button>
    </div>
    <div class="pref-rows" v-if="files.length">
      <div class="pref-line" v-for="b in visible" :key="b.id">
        <span class="pref-symbol"><Archive :size="17" /></span>
        <div>
          <b>升级至 v{{ b.target }} 前</b>
          <small>{{ date(b.created) }} · {{ size(b.bytes) }}</small>
        </div>
        <button type="button" class="secondary" :disabled="loading || !!saving" @click="download(b)">
          <RefreshCw v-if="saving === b.id" class="spinning" :size="15" />
          <Download v-else :size="15" />
          {{ saving === b.id ? '校验并下载中' : '下载到本地' }}
        </button>
      </div>
    </div>
    <button
      type="button"
      class="backup-toggle"
      v-if="files.length > 1"
      :aria-expanded="expanded"
      @click="expanded = !expanded"
    >
      {{ expanded ? '收起历史备份' : '查看历史备份（' + (files.length - 1) + '）' }}
      <ChevronDown :size="14" />
    </button>
    <p v-if="issue" class="backup-error" role="alert">{{ issue }}</p>
    <p v-else-if="!files.length">{{ loading ? '正在读取备份' : '下次升级前会自动生成全站备份。' }}</p>
    <p v-if="files.length">含全站账号密码校验值、策略和交易记录。请保存在受保护的位置。</p>
  </section>
</template>

<style scoped>
.backup-section .pref-heading {
  margin-bottom: 12px;
}
.backup-section .pref-rows {
  max-height: 318px;
  overflow-y: auto;
}
.backup-section .pref-line {
  font-size: 14px;
}
.backup-section .pref-line small {
  line-height: 1.55;
}
.backup-refresh,
.backup-toggle {
  color: var(--second);
  border: 0;
  background: transparent;
  font-size: 12px;
  padding: 7px;
}
.backup-toggle {
  margin: 6px auto 0;
}
.backup-toggle[aria-expanded='true'] svg {
  transform: rotate(180deg);
}
.backup-section p {
  font-size: 12px;
  margin-top: 10px;
}
.backup-section .backup-error {
  color: var(--red);
}
@media (max-width: 540px) {
  .backup-section .pref-line {
    flex-wrap: wrap;
  }
  .backup-section .secondary {
    width: 100%;
  }
}
</style>
