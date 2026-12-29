<script setup lang="ts">
import { computed, ref } from 'vue'
import UpgradeBackups from './UpgradeBackups.vue'
import {
  ArrowUpRight,
  CircleAlert,
  CircleCheck,
  Download,
  RefreshCw,
  Server,
  ShieldCheck,
} from '@lucide/vue'
import { engineVersion, writable } from '../workspace'
import { useSoftwareUpdate, type Software } from './useSoftwareUpdate'
const props = defineProps<{ active: boolean; legacyUpgrade: string; backupNotice: string }>()
const emit = defineEmits<{ state: [status: Software]; consumed: [] }>()
const { software, pending, issue, progress, currentStep, latest, available, check, install } =
  useSoftwareUpdate(
    () => props.active,
    (s) => emit('state', s),
  )
const downloading = ref(false)
const labels = ['核验版本', '下载校验', '备份数据', '重启检查']
const checked = computed(() =>
  latest.value
    ? new Date(latest.value.checked * 1000).toLocaleString('zh-CN', { hour12: false })
    : '尚未检查',
)
const title = computed(
  () =>
    pending.value ||
    (issue.value
      ? '更新提示'
      : available.value
        ? '有新版本可用'
        : latest.value
          ? '已是最新版本'
          : '检查可用版本'),
)
</script>
<template>
  <div class="pref-main">
    <section class="pref-block">
      <div class="pref-heading">
        <div>
          <h2>软件更新</h2>
          <p>{{ software?.managed ? '管理本站的稳定版本。' : '从 GitHub 获取稳定版本。' }}</p>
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
          <span v-if="software?.managed" class="pref-site">
            <Server :size="12" />
            服务器
          </span>
          <small>当前版本 v{{ software?.version || engineVersion }}</small>
        </div>
        <button
          class="secondary"
          v-if="writable"
          @click="check(true)"
          :disabled="!!pending || downloading"
        >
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
          <small v-else-if="currentStep >= 0">
            正在升级至 v{{ progress?.version }} ·
            {{ software?.backup_transfer ? '请保持页面打开，升级后自动下载备份' : '关闭网页后仍会继续' }}
          </small>
          <small v-else-if="!pending">{{ checked }}</small>
        </div>
      </div>
      <ol v-if="currentStep >= 0" class="pref-phases" aria-label="服务器升级进度">
        <li
          v-for="(label, i) of labels"
          :key="label"
          :class="{ done: i < currentStep }"
          :aria-current="i === currentStep ? 'step' : undefined"
        >
          {{ label }}
        </li>
      </ol>
      <div class="pref-release" v-if="latest && available && currentStep < 0">
        <h3>v{{ latest.version }} · {{ latest.restart ? '程序与网页更新' : '网页更新' }}</h3>
        <p>{{ latest.notes }}</p>
        <div class="pref-install" v-if="writable && software?.installable">
          <div v-if="software.managed" class="pref-notice">
            <ShieldCheck :size="18" />
            <div>
              <b>
                {{
                  software.backup_transfer ? '自动备份到本机，短暂重启全站' : '自动备份，短暂重启全站'
                }}
              </b>
              <small v-if="software.backup_transfer">
                请保持页面打开。有目录选择提示时，选择受保护的本机目录。核验通过后自动移除对应服务器副本。
              </small>
              <small>有未完成的任务时会取消升级。</small>
            </div>
          </div>
          <button class="primary" @click="install" :disabled="!!pending || downloading">
            <Download :size="16" />
            {{
              software.managed ? '一键升级服务器' : latest.restart ? '备份并重启更新' : '备份并更新网页'
            }}
          </button>
        </div>
      </div>
    </section>
    <UpgradeBackups
      v-if="
        active &&
        writable &&
        software?.managed &&
        software.administrator &&
        software.backup_download &&
        currentStep < 0 &&
        !pending
      "
      :transfer="!!software.backup_transfer"
      :notice="backupNotice"
      :legacy-upgrade="
        software.progress?.phase === 'healthy' &&
        software.version === software.progress.version &&
        software.version === legacyUpgrade
          ? legacyUpgrade
          : ''
      "
      @consumed="emit('consumed')"
      @downloading="downloading = $event"
    />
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
      <p v-if="software?.managed">
        {{
          software.administrator
            ? '升级前会校验发行签名和站点任务，切换后自动检查服务是否正常。'
            : '只有管理员可以在自己的工作区升级本站。'
        }}
      </p>
      <p v-else-if="software?.installable && writable">
        安装前自动检查运行、对账和回测任务。工作台空闲后才会备份并切换。
      </p>
      <p v-else-if="software">仅本机便携版的首个账号可在个人工作区安装更新。托管部署请由管理员更新。</p>
    </section>
  </div>
</template>
