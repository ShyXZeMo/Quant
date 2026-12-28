<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { CircleAlert, CircleCheck, X } from '@lucide/vue'
import { error, fail, message } from './api'
import { preparePanel, user } from './workspace'
import Preferences from './views/Preferences.vue'
const props = defineProps<{ workspace: string }>()
const ready = ref(false)
const pending = ref(false)
let sequence = 0
async function load() {
  const attempt = ++sequence
  pending.value = true
  ready.value = false
  try {
    await preparePanel(props.workspace)
    if (attempt === sequence) ready.value = true
  } catch (reason) {
    if (attempt === sequence) fail(reason)
  } finally {
    if (attempt === sequence) pending.value = false
  }
}
onMounted(() => {
  message.value = ''
  void load()
})
onUnmounted(() => {
  sequence++
})
</script>
<template>
  <div class="panel-stack content">
    <div v-if="error" class="error-bar" role="alert">
      <CircleAlert :size="16" />
      <span>{{ error }}</span>
      <button v-if="!ready" class="secondary small" @click="load">重试</button>
      <button v-else class="icon" aria-label="关闭提示" @click="error = ''"><X :size="14" /></button>
    </div>
    <div v-if="message" class="toast" role="status">
      <CircleCheck :size="16" />
      {{ message }}
    </div>
    <p v-if="pending" role="status">正在加载…</p>
    <Preferences v-else-if="ready && user" />
  </div>
</template>
<style src="./styles/base.css"></style>
<style src="./styles/mobile.css"></style>
<style>
:host {
  display: block;
  max-width: 100%;
  min-width: 0;
  background: transparent;
}
.panel-stack {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--gap);
}
.error-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px;
  border: 1px solid #9b5948;
  background: #391f18;
  color: #ffc9be;
  border-radius: 10px;
  overflow-wrap: anywhere;
}
.error-bar span {
  flex: 1;
}
</style>
