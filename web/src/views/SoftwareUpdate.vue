<script setup lang="ts">
import { onMounted, ref, computed } from 'vue'
import { ArrowUpRight, CircleAlert, CircleCheck, Download, RefreshCw } from '@lucide/vue'
import { api } from '../api'
import { engineVersion, writable } from '../workspace'
import { dirty } from '../studio'
interface Status {
  version: string
  engine: string
  platform: string
  installable: boolean
  busy?: boolean
  latest?: { version: string; notes: string; checked: number; restart: boolean }
  available: boolean
}
const emit = defineEmits<{ state: [status: Status] }>()
const software = ref<Status>()
const pending = ref('')
const issue = ref('')
const latest = computed(() => software.value?.latest)
const available = computed(() => !!software.value?.available)
const checked = computed(() =>
  latest.value
    ? new Date(latest.value.checked * 1000).toLocaleString('zh-CN', { hour12: false })
    : '尚未检查',
)
const title = computed(
  () =>
    pending.value ||
    (issue.value
      ? '未完成更新检查或安装'
      : available.value
        ? '有新版本可用'
        : latest.value
          ? '已是最新版本'
          : '检查可用版本'),
)
async function check(refresh = false) {
  if (pending.value) return
  pending.value = refresh ? '正在连接 GitHub' : '正在读取版本'
  issue.value = ''
  try {
    const status = await api<Status>(
      '/software',
      refresh ? 'POST' : 'GET',
      refresh ? { action: 'check' } : undefined,
    )
    software.value = status
    emit('state', status)
    if (status.busy) issue.value = '另一次检查或安装正在进行，请稍后再试。'
  } catch (e) {
    issue.value = e instanceof Error ? e.message : '读取版本失败'
  } finally {
    pending.value = ''
  }
}
async function install() {
  const target = latest.value
  if (!target || !available.value || pending.value || !software.value?.installable) return
  if (dirty.value) {
    issue.value = '请先保存工作台中未提交的修改。'
    return
  }
  const hint = target.restart ? '服务将短暂重启。' : '网页将自动刷新。'
  if (
    !window.confirm(
      '安装 QuantXZeMo v' + target.version + '？更新前会校验文件、检查空闲状态并备份数据。' + hint,
    )
  )
    return
  pending.value = '正在下载、校验并备份'
  issue.value = ''
  try {
    const result = await api<{ version: string; restart: boolean }>('/software', 'POST', {
      action: 'install',
      version: target.version,
    })
    if (result.restart) {
      pending.value = '服务重启中'
      let ready = false
      for (let attempt = 0; attempt < 65; attempt++) {
        await new Promise((resolve) => setTimeout(resolve, 1000))
        try {
          const now = await api<Status>('/software')
          if (now.version === result.version) {
            ready = true
            break
          }
        } catch {
          /* Server is switching the listener. */
        }
      }
      if (!ready) throw new Error('尚未确认新版本启动，请检查本机服务状态后刷新。')
    }
    location.reload()
  } catch (e) {
    issue.value = e instanceof Error ? e.message : '安装失败'
  } finally {
    pending.value = ''
  }
}
onMounted(() => check())
</script>
<template>
  <div class="pref-main">
    <section class="pref-block">
      <div class="pref-heading">
        <div>
          <h2>软件更新</h2>
          <p>从 GitHub 获取稳定版本。</p>
        </div>
        <a
          class="pref-github"
          href="https://github.com/ShyXZeMo/Quant/releases"
          target="_blank"
          rel="noopener noreferrer"
        >
          发行记录
          <ArrowUpRight :size="14" />
        </a>
      </div>
      <div class="pref-product">
        <img src="/quantxzemo.png" width="46" height="46" alt="" />
        <div>
          <b>QuantXZeMo</b>
          <small>当前版本 v{{ software?.version || engineVersion }}</small>
        </div>
        <button class="secondary" v-if="writable" @click="check(true)" :disabled="!!pending">
          <RefreshCw :size="15" :class="{ spinning: !!pending }" />
          检查更新
        </button>
      </div>
      <div class="pref-result" aria-live="polite" :class="{ warn: issue }">
        <CircleAlert v-if="issue" :size="19" />
        <RefreshCw v-else-if="pending" :size="18" class="spinning" />
        <Download v-else-if="available" :size="18" />
        <CircleCheck v-else-if="latest" :size="19" />
        <div>
          <b>{{ title }}</b>
          <p v-if="issue">{{ issue }}</p>
          <small v-else-if="!pending">{{ checked }}</small>
        </div>
      </div>
      <div class="pref-release" v-if="latest && available">
        <h3>v{{ latest.version }} · {{ latest.restart ? '程序与网页更新' : '网页更新' }}</h3>
        <p>{{ latest.notes }}</p>
        <button
          class="primary"
          @click="install"
          :disabled="!!pending"
          v-if="writable && software?.installable"
        >
          <Download :size="16" />
          {{ latest.restart ? '备份并重启更新' : '备份并更新网页' }}
        </button>
      </div>
    </section>
    <section class="pref-block">
      <h2>安装信息</h2>
      <dl class="pref-info">
        <div>
          <dt>运行平台</dt>
          <dd>
            {{
              software?.platform === 'windows'
                ? 'Windows'
                : software?.platform === 'linux'
                  ? 'Linux'
                  : software?.platform || '—'
            }}
          </dd>
        </div>
        <div>
          <dt>服务程序</dt>
          <dd>v{{ software?.engine || engineVersion }}</dd>
        </div>
        <div>
          <dt>更新来源</dt>
          <dd>ShyXZeMo / Quant</dd>
        </div>
      </dl>
      <p v-if="software?.installable && writable">
        安装前自动检查运行、对账和回测任务。工作台空闲后才会备份并切换。
      </p>
      <p v-else-if="software">仅本机便携版的首个账号可在个人工作区安装更新。托管部署请由管理员更新。</p>
    </section>
  </div>
</template>
