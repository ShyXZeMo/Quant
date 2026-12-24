<script setup lang="ts">
import { computed, ref, onMounted, onUnmounted } from 'vue'
import { ChartCandlestick, ChevronRight, LogOut, UserRound, X } from '@lucide/vue'
import { go, page, menu, user, endSession } from '../workspace'
import { dirty } from '../studio'
import type { Page } from '../types'
import Brand from './Brand.vue'

const links: { name: string; route: Page; pages?: Page[] }[] = [
  { name: '交易总览', route: 'overview' },
  { name: '交易运行', route: 'trading' },
  { name: '策略工作台', route: 'strategies', pages: ['editor', 'indicators'] },
  { name: '回测研究', route: 'jobs', pages: ['reports'] },
  { name: '事件情报', route: 'events' },
]
const dropdown = ref(false)
const holder = ref<HTMLElement>()
const active = computed(() => links.find((l) => l.route === page.value || l.pages?.includes(page.value)))
function navigate(route: Page) {
  dropdown.value = false
  go(route)
}
function outside(e: Event) {
  if (!holder.value?.contains(e.target as Node)) dropdown.value = false
}
function escape(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    dropdown.value = false
    menu.value = false
  }
}
function logout() {
  if (dirty.value && !window.confirm('有未保存的策略修改。仍要退出工作台吗？')) return
  return endSession('logout')
}
onMounted(() => {
  document.addEventListener('pointerdown', outside)
  document.addEventListener('keydown', escape)
})
onUnmounted(() => {
  document.removeEventListener('pointerdown', outside)
  document.removeEventListener('keydown', escape)
})
</script>
<template>
  <button v-if="menu" class="scrim" aria-label="收起菜单" @click="menu = false" />
  <header class="workspace-nav glass" :class="{ expanded: menu }">
    <div class="nav-head">
      <a href="/" aria-label="返回交易台">
        <Brand />
      </a>
      <button class="icon mobile-only" aria-label="关闭导航" @click="menu = false">
        <X :size="19" />
      </button>
    </div>
    <nav aria-label="工作区">
      <a href="/">返回交易台</a>
      <a
        v-for="link in links"
        :key="link.route"
        :href="'#' + link.route"
        @click.prevent="navigate(link.route)"
        :aria-current="active === link ? 'page' : undefined"
      >
        {{ link.name }}
      </a>
    </nav>
    <div class="nav-actions">
      <div class="account-pop" ref="holder">
        <button
          class="account-trigger"
          @click="dropdown = !dropdown"
          :aria-expanded="dropdown"
          aria-label="工作台账号"
        >
          <span>{{ user?.username }}</span>
          <span v-if="user?.role === 'viewer'" class="tag">只读</span>
          <ChevronRight :size="14" />
        </button>
        <div v-if="dropdown" class="account-menu">
          <button @click="navigate('settings')">
            <UserRound :size="15" />
            账号设置
          </button>
          <button @click="logout">
            <LogOut :size="15" />
            退出登录
          </button>
        </div>
      </div>
      <button class="connect" @click="navigate('market')">
        <ChartCandlestick :size="16" />
        行情中心
      </button>
    </div>
  </header>
</template>
