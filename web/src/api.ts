import { ref } from 'vue'

// Only a public workspace id is held by the UI. The HttpOnly cookie stays in the browser.
export const workspaceId = ref('')
export class HttpError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message)
  }
}
export const message = ref('')
export const error = ref('')
let expiry: ReturnType<typeof setTimeout>
export function notify(text: string) {
  message.value = text
  clearTimeout(expiry)
  expiry = setTimeout(() => (message.value = ''), 3500)
}
export function fail(reason: unknown) {
  error.value = reason instanceof Error ? reason.message : String(reason)
}
export async function request(path: string, method = 'GET', payload?: unknown) {
  const response = await fetch('/api' + path, {
    method,
    credentials: 'same-origin',
    headers: {
      'X-QuantXZeMo': '1',
      ...(workspaceId.value ? { 'X-Quant-Workspace': workspaceId.value } : {}),
      ...(payload === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    body: payload === undefined ? undefined : JSON.stringify(payload),
  })
  if (!response.ok) {
    if (response.status === 401 && workspaceId.value) {
      window.dispatchEvent(new Event('session-expired'))
    }
    const body = await response.text()
    let detail = body
    try {
      detail = JSON.parse(body).error || body
    } catch {
      /* Axum also returns text for type errors. */
    }
    throw new HttpError(response.status, detail || '请求失败，请重试')
  }
  return response
}
export async function api<T>(path: string, method = 'GET', payload?: unknown): Promise<T> {
  const response = await request(path, method, payload)
  return response.status === 204 ? (undefined as T) : response.json()
}

export function saveFile(name: string, contents: Blob | object) {
  const blob =
    contents instanceof Blob
      ? contents
      : new Blob([JSON.stringify(contents, null, 2)], { type: 'application/json' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = name
  link.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}
