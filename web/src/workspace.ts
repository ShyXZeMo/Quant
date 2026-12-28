import { computed, ref } from 'vue'
import { api, error, workspaceId } from './api'
import type { Access } from './types'

export const user = ref<Access | null>(null)
export const writable = computed(() => user.value?.role === 'editor')
export const engineVersion = ref('')

export async function preparePanel(workspace: string) {
  if (!workspace) throw new Error('工作区已切换，请刷新页面。')
  error.value = ''
  workspaceId.value = workspace
  if (user.value?.workspace !== workspace) {
    const me = await api<Access>('/me')
    if (me.workspace !== workspace) throw new Error('工作区已切换，请刷新页面。')
    user.value = me
  }
}
declare const QuantSession: { announce(): void; refresh(): void }
window.addEventListener('qx:leaving-session', () => {
  workspaceId.value = ''
  user.value = null
})
window.addEventListener('session-expired', QuantSession.refresh)
export function hasDeskEdits() {
  return !document.dispatchEvent(new Event('qx:unsaved', { cancelable: true }))
}
export async function endSession(path: 'logout' | 'spaces' | 'password', body?: object) {
  await api('/auth/' + path, 'POST', body)
  QuantSession.announce()
  QuantSession.refresh()
}
