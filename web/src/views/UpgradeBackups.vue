<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Archive, ChevronDown, Download, RefreshCw } from '@lucide/vue'
import { saveFile, workspaceId } from '../api'
import {
  type Backup,
  backupName,
  backupResponse,
  browserDownload,
  canChooseFolder,
  chooseFolder,
  confirmSaved,
  listBackups,
  moveBackup,
} from './backupTransfer'

const props = defineProps<{ transfer: boolean; legacyUpgrade: string; notice: string }>()
const emit = defineEmits<{ downloading: [active: boolean]; consumed: [] }>()
const files = ref<Backup[]>([])
const expanded = ref(false)
const visible = computed(() => (expanded.value ? files.value : files.value.slice(0, 1)))
const loading = ref(false)
const saving = ref('')
const issue = ref('')
const note = ref(props.notice)
const total = computed(() => files.value.reduce((sum, b) => sum + (b.stored_bytes ?? b.bytes), 0))
const names: Record<string, string> = {
  market: '行情数据库',
  bars: '行情归档',
  jobs: '回测输入快照',
  reports: '回测报告',
  signals: '信号归档',
  models: '策略模型',
  ledgers: '交易账本',
  system: '账号和工作区数据库',
}
function groups(b: Backup) {
  return Object.entries(b.groups || {}).sort((a, b) => b[1] - a[1])
}
const setNote = (value: string) => {
  note.value = value
}
const busy = computed(() => loading.value || !!saving.value)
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
    files.value = await listBackups()
  } catch (e) {
    files.value = []
    issue.value = e instanceof Error ? e.message : '暂时无法读取备份'
  } finally {
    loading.value = false
  }
}
onMounted(async () => {
  const version = props.legacyUpgrade
  const owner = workspaceId.value
  if (version || props.notice) emit('consumed')
  await load()
  if (!version || !props.transfer || issue.value) return
  const candidates = files.value.filter((b) => b.target === version)
  if (candidates.length !== 1) {
    issue.value = '无法唯一识别刚才的升级备份，请核对下方记录。'
    return
  }
  const b = candidates[0]
  await run(b, async () => {
    setNote('升级完成，正在自动下载 v' + b.target + ' 前的备份…')
    await browserDownload(b, owner)
    setNote('已请求浏览器下载。保存后点「核验本机 ZIP」清理该副本，或将全部历史迁移到同一目录。')
  })
})

// Older servers may support only download, without a local receipt.
type SavePicker = (opts: { suggestedName: string }) => Promise<FileSystemFileHandle>
async function run(b: Backup, operation: () => Promise<void>) {
  if (busy.value) return
  saving.value = b.id
  emit('downloading', true)
  issue.value = ''
  note.value = ''
  try {
    await operation()
  } catch (e) {
    note.value = ''
    if (!(e instanceof DOMException && e.name === 'AbortError'))
      issue.value = e instanceof Error ? e.message : '下载中断，请重新下载'
  } finally {
    saving.value = ''
    emit('downloading', false)
  }
}

function remove(item: Backup) {
  files.value = files.value.filter((b) => b.id !== item.id)
}

function migrate(items: Backup[]) {
  const owner = workspaceId.value
  if (!items.length) return
  return run(items[0], async () => {
    const folder = await chooseFolder()
    if (!folder) throw Error('浏览器未提供目录写入权限，请逐份下载并核验。')
    let done = 0
    for (const b of items) {
      saving.value = b.id
      await moveBackup(
        b,
        folder,
        (msg) => setNote(done + 1 + ' / ' + items.length + ' · v' + b.target + ' · ' + msg),
        owner,
      )
      remove(b)
      done++
    }
    setNote('已在本机核验 ' + done + ' 份备份，对应服务器副本已清理。')
  })
}

function selectFile(b: Backup) {
  const owner = workspaceId.value
  const input = document.createElement('input')
  input.type = 'file'
  input.accept = '.zip'
  input.onchange = () => {
    const file = input.files?.[0]
    if (!file) return
    void run(b, async () => {
      await confirmSaved(b, file, setNote, owner)
      remove(b)
      setNote('本机文件校验通过，已清理 v' + b.target + ' 对应的服务器副本。')
    })
  }
  input.click()
}

function download(b: Backup) {
  if (props.transfer && canChooseFolder) return migrate([b])
  return run(b, async () => {
    const name = backupName(b)
    const browser = window as Window & { showSaveFilePicker?: SavePicker }
    const file =
      b.bytes >= 128 * 1024 * 1024
        ? await browser.showSaveFilePicker?.({ suggestedName: name })
        : undefined
    const res = await backupResponse(b)
    if (file) await res.body!.pipeTo(await file.createWritable())
    else saveFile(name, await res.blob())
    if (props.transfer) setNote('保存后点「核验本机 ZIP」，校验通过后将清理服务器副本。')
  })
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
        :disabled="busy"
        @click="load"
      >
        <RefreshCw :size="15" :class="{ spinning: loading }" />
      </button>
    </div>
    <div v-if="files.length && transfer" class="backup-summary">
      <div>
        <b>待迁移 {{ files.length }} 份 · {{ size(total) }}</b>
        <small>服务器原始大小，下载为压缩 ZIP。核验后仅在本机保留。</small>
      </div>
      <button
        v-if="canChooseFolder && files.length > 1"
        type="button"
        class="secondary"
        :disabled="busy"
        @click="migrate([...files])"
      >
        迁移全部到本机
      </button>
    </div>
    <p v-if="note" role="status" class="backup-note">{{ note }}</p>
    <div class="pref-rows" v-if="files.length">
      <div class="pref-line" v-for="b in visible" :key="b.id">
        <span class="pref-symbol"><Archive :size="17" /></span>
        <div>
          <b>升级至 v{{ b.target }} 前</b>
          <small>
            {{ date(b.created) }} ·
            {{ b.summary_only ? '回测汇总备份' : b.compact ? '精简备份' : '完整备份' }} · 压缩前约
            {{ size(b.bytes) }}
          </small>
          <small v-if="b.summary_only">
            保留账户、策略、因子库、系统设置、交易账本和回测汇总。恢复后重新回测可生成明细与图表。
          </small>
          <small v-else-if="b.compact">保留账号、策略、账本和回测结果。逐根回放需补回原始行情。</small>
          <small v-if="b.stored_bytes && b.stored_bytes > b.bytes">
            服务器暂存 {{ size(b.stored_bytes) }}，下载前已精简 {{ size(b.stored_bytes - b.bytes) }}。
          </small>
          <details v-if="b.groups" class="backup-groups">
            <summary>查看空间占用</summary>
            <div v-for="[key, amount] in groups(b)" :key="key">
              <span>{{ names[key] || key }}</span>
              <span>{{ size(amount) }} · {{ Math.round((100 * amount) / Math.max(1, b.bytes)) }}%</span>
            </div>
          </details>
        </div>
        <div class="backup-actions">
          <button type="button" class="secondary" :disabled="busy" @click="download(b)">
            <RefreshCw v-if="saving === b.id" class="spinning" :size="15" />
            <Download v-else :size="15" />
            {{ saving === b.id ? '处理中' : transfer && canChooseFolder ? '迁移到本机' : '下载到本地' }}
          </button>
          <button
            v-if="transfer"
            type="button"
            class="backup-verify"
            :disabled="busy"
            @click="selectFile(b)"
          >
            核验本机 ZIP
          </button>
        </div>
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
    <p v-else-if="!files.length">{{ loading ? '正在读取备份' : '服务器当前没有待迁移的升级备份。' }}</p>
    <p v-if="files.length">
      含全站账号密码校验值、策略和交易记录。请保存在受保护的本机目录。
      <template v-if="transfer">
        已下载的文件可直接核验，不上传文件内容。校验成功即移除对应服务器副本。
      </template>
    </p>
  </section>
</template>

<style scoped>
.backup-section .pref-heading {
  margin-bottom: 12px;
}
.backup-summary,
.backup-groups div {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 6px 14px;
}
.backup-summary {
  margin-bottom: 12px;
  font-size: 14px;
}
.backup-summary small {
  display: block;
  margin-top: 4px;
  color: var(--second);
  line-height: 1.5;
}
.backup-summary button,
.backup-actions button {
  white-space: nowrap;
}
.backup-section .pref-line .backup-actions {
  display: grid;
  flex: 0 0 auto;
  gap: 5px;
}
.backup-verify {
  color: var(--second);
  font-size: 12px;
  background: transparent;
  border: 0;
  padding: 4px;
}
.backup-groups {
  margin-top: 6px;
  font-size: 12px;
  color: var(--second);
  max-width: 320px;
}
.backup-groups summary {
  cursor: pointer;
}
.backup-groups div {
  margin-top: 5px;
  font-variant-numeric: tabular-nums;
}
.backup-note {
  margin-bottom: 10px;
  color: var(--text);
  overflow-wrap: anywhere;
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
  .backup-section .pref-line .backup-actions {
    width: 100%;
    grid-template-columns: repeat(auto-fit, minmax(110px, 1fr));
  }
  .backup-section .pref-line {
    flex-wrap: wrap;
  }
  .backup-section .secondary {
    width: 100%;
  }
}
</style>
