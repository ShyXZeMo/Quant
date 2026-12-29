import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api, HttpError } from '../api'
import { hasDeskEdits, writable } from '../workspace'
import { prepareTransfer } from './backupTransfer'

const phases = {
  idle: '',
  verify: '正在核验发行版本',
  download: '正在下载和校验文件',
  backup: '正在备份和验证数据',
  restart: '正在重启并检查服务',
  healthy: '服务运行正常',
  blocked: '站点有任务或写入操作，已取消升级。请在空闲时重试。',
  changed: '发行版本已变化，请重新检查更新。',
  failed: '本次升级未完成，请检查当前版本和服务器日志。',
  restored: '新版本未通过启动检查，已恢复上一版程序。',
}
export interface Progress {
  id: string
  version: string
  phase: keyof typeof phases
}
export interface Software {
  version: string
  engine: string
  platform: string
  installable: boolean
  busy?: boolean
  latest?: { version: string; notes: string; checked: number; restart: boolean }
  available: boolean
  managed?: boolean
  administrator?: boolean
  backup_download?: boolean
  backup_transfer?: boolean
  progress?: Progress
  unreachable?: boolean
}
const steps = ['verify', 'download', 'backup', 'restart'] as const
const activeStep = (p?: Progress) => steps.findIndex((s) => s === p?.phase)
const pause = () => new Promise((resolve) => setTimeout(resolve, 1500))

export function useSoftwareUpdate(active: () => boolean, publish: (s: Software) => void) {
  const software = ref<Software>()
  const pending = ref('')
  const issue = ref('')
  const progress = ref<Progress>()
  const currentStep = computed(() => activeStep(progress.value))
  const latest = computed(() => software.value?.latest)
  const available = computed(() => !!software.value?.available)
  let disposed = false
  function display(status: Software) {
    software.value = status
    publish(status)
    if (status.progress) progress.value = status.progress
  }

  // Only poll after a handoff. Never repeat an installation request if
  // the service switches listeners or the browser loses its connection.
  async function follow(job: Progress, transfer?: Awaited<ReturnType<typeof prepareTransfer>>) {
    const deadline = Date.now() + 12 * 60_000
    progress.value = job
    pending.value = phases[job.phase]
    while (!disposed && Date.now() < deadline) {
      await pause()
      if (disposed) return
      let status: Software
      try {
        status = await api<Software>('/software')
      } catch (e) {
        if (e instanceof HttpError && [401, 403].includes(e.status)) throw e
        pending.value = '正在等待服务器恢复连接'
        continue
      }
      if (disposed) return
      display(status)
      const p = status.progress
      if (status.unreachable) {
        pending.value = '正在重连升级管理器'
        continue
      }
      if (!p || p.id !== job.id || p.version !== job.version)
        throw new Error('升级状态已变化，请检查当前站点版本。')
      if (p.phase === 'healthy' && status.version === job.version) {
        // Only the tab that submitted this exact installation has a
        // transfer. A second administrator watching progress never exports.
        let receipt = ''
        if (transfer) {
          try {
            if (!status.administrator || !status.backup_transfer)
              throw Error('请在管理员个人工作区核对备份。')
            receipt = await transfer((text) => (pending.value = text))
          } catch (e) {
            throw Error(
              '升级已完成，备份迁移未确认。' + (e instanceof Error ? e.message : '请刷新备份列表。'),
            )
          }
        }
        if (active() && !hasDeskEdits()) {
          try {
            sessionStorage.setItem('qx:updated', 'done:' + job.version)
            if (receipt) sessionStorage.setItem('qx:backup-notice', receipt)
          } catch {
            /* unavailable */
          }
          location.reload()
        }
        return
      }
      if (activeStep(p) < 0)
        throw new Error(p.phase === 'healthy' ? '服务版本与目标不一致，请刷新核对。' : phases[p.phase])
      pending.value = phases[p.phase]
    }
    if (!disposed) throw new Error('尚未确认新版本启动，请稍后刷新查看进度。')
  }

  async function check(refresh = false) {
    if (pending.value || disposed) return
    pending.value = refresh ? '正在连接 GitHub' : '正在读取版本'
    issue.value = ''
    try {
      let status = await api<Software>(
        '/software',
        refresh ? 'POST' : 'GET',
        refresh ? { action: 'check' } : undefined,
      )
      if (disposed) return
      display(status)
      if (
        !refresh &&
        active() &&
        writable.value &&
        status.managed &&
        status.administrator &&
        !status.unreachable &&
        !status.busy &&
        activeStep(status.progress) < 0 &&
        (!status.latest || Date.now() / 1000 - status.latest.checked >= 30)
      ) {
        pending.value = '正在连接 GitHub'
        status = await api<Software>('/software', 'POST', { action: 'check' })
        if (disposed) return
        display(status)
      }
      const job = status.progress
      if (status.unreachable) issue.value = '升级管理器未连接，请稍后重试。'
      else if (job && activeStep(job) >= 0) await follow(job)
      else if (status.busy) issue.value = '另一次检查或安装正在进行，请稍后再试。'
      else if (
        job &&
        job.phase !== 'healthy' &&
        job.phase !== 'idle' &&
        job.version === status.latest?.version
      )
        issue.value = phases[job.phase]
    } catch (e) {
      issue.value = e instanceof Error ? e.message : '读取版本失败'
    } finally {
      pending.value = ''
    }
  }

  async function install() {
    const target = latest.value
    const info = software.value
    if (!target || !available.value || pending.value || !info?.installable || !writable.value) return
    if (hasDeskEdits()) {
      issue.value = '请先保存工作台中未提交的修改。'
      return
    }
    if (!info.managed) {
      const hint = target.restart ? '服务将短暂重启。' : '网页将自动刷新。'
      if (
        !window.confirm(
          '安装 QuantXZeMo v' + target.version + '？更新前会校验文件、检查空闲状态并备份数据。' + hint,
        )
      )
        return
    }
    pending.value = info.managed ? '正在核对站点任务' : '正在下载、校验并备份'
    issue.value = ''
    try {
      // Directory access needs the original click, before the service
      // restarts. Canceling the picker sends no installation request.
      const transfer =
        info.managed && info.administrator && info.backup_transfer
          ? await prepareTransfer(target.version)
          : undefined
      if (disposed || !active() || !writable.value || hasDeskEdits()) return
      const result = await api<{ version: string; restart: boolean; progress?: Progress }>(
        '/software',
        'POST',
        { action: 'install', version: target.version },
      )
      if (info.managed) {
        if (!result.progress || result.progress.version !== target.version)
          throw new Error('未收到升级进度，请刷新核对。')
        await follow(result.progress, transfer)
        return
      }
      if (result.restart) {
        pending.value = '服务重启中'
        let ready = false
        for (let attempt = 0; attempt < 65 && !disposed; attempt++) {
          await new Promise((resolve) => setTimeout(resolve, 1000))
          try {
            const now = await api<Software>('/software')
            if (now.version === result.version) {
              ready = true
              break
            }
          } catch {
            /* The local listener is restarting. */
          }
        }
        if (!ready) throw new Error('尚未确认新版本启动，请检查本机服务状态后刷新。')
      }
      if (!disposed && !hasDeskEdits()) location.reload()
    } catch (e) {
      issue.value =
        e instanceof DOMException && e.name === 'AbortError'
          ? '已取消选择备份目录，未开始升级。'
          : e instanceof Error
            ? e.message
            : '安装失败'
    } finally {
      pending.value = ''
    }
  }
  onMounted(() => check())
  watch(active, (shown) => {
    if (shown && software.value?.managed) void check()
  })
  onBeforeUnmount(() => {
    disposed = true
  })
  return { software, pending, issue, progress, currentStep, latest, available, check, install }
}
