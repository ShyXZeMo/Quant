<script setup lang="ts">
import { ref, watch } from 'vue'
import { Eye, EyeOff, LockKeyhole } from '@lucide/vue'
import { allowUpgrade, authenticate, bootstrap, busy, online } from '../workspace'
import { error } from '../api'
import Brand from '../components/Brand.vue'

const mode = ref<'login' | 'register'>(allowUpgrade.value ? 'register' : 'login')
const username = ref('')
const password = ref('')
const visible = ref(false)
const migrate = ref(false)
watch(mode, () => {
  visible.value = false
  error.value = ''
  password.value = ''
})
async function submit() {
  if (!username.value.trim()) {
    error.value = '请填写用户名'
    return
  }
  await authenticate(
    mode.value,
    username.value.trim(),
    password.value,
    mode.value === 'register' && migrate.value,
  )
}
</script>

<template>
  <main class="login">
    <div class="account-entry">
      <Brand />
      <form class="login-form" @submit.prevent="submit">
        <div class="row">
          <h1>工作台账号</h1>
          <LockKeyhole :size="18" class="muted" aria-hidden="true" />
        </div>
        <div class="segments" role="group" aria-label="账号操作">
          <button
            type="button"
            :class="{ on: mode === 'login' }"
            :aria-pressed="mode === 'login'"
            :disabled="busy"
            @click="mode = 'login'"
          >
            登录
          </button>
          <button
            type="button"
            :class="{ on: mode === 'register' }"
            :aria-pressed="mode === 'register'"
            :disabled="busy"
            @click="mode = 'register'"
          >
            注册
          </button>
        </div>
        <label>
          用户名
          <input
            v-model="username"
            name="username"
            autocomplete="username"
            autocapitalize="none"
            spellcheck="false"
            maxlength="48"
            required
            autofocus
          />
        </label>
        <label for="password">密码</label>
        <div class="password-box">
          <input
            id="password"
            name="password"
            :type="visible ? 'text' : 'password'"
            v-model="password"
            :autocomplete="mode === 'login' ? 'current-password' : 'new-password'"
            minlength="8"
            maxlength="128"
            required
          />
          <button
            class="icon"
            :aria-label="visible ? '隐藏密码' : '显示密码'"
            type="button"
            @click="visible = !visible"
          >
            <EyeOff v-if="visible" :size="16" />
            <Eye v-else :size="16" />
          </button>
        </div>
        <template v-if="mode === 'register'">
          <p>密码至少 8 个字符。注册后自动登录，账号保存在当前服务中。</p>
          <label class="checkbox upgrade-check" v-if="allowUpgrade">
            <input type="checkbox" v-model="migrate" />
            关联本机旧版工作区，保留已有策略、任务和模拟记录
          </label>
        </template>
        <p v-if="error" role="alert" class="neg">{{ error }}</p>
        <div class="actions">
          <button class="primary" type="submit" :disabled="busy">
            {{ busy ? '请稍候…' : mode === 'login' ? '登录工作台' : '注册并登录' }}
          </button>
          <button v-if="!online" type="button" class="link" @click="bootstrap">重新连接</button>
        </div>
      </form>
    </div>
  </main>
</template>
