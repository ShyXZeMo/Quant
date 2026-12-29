import { sha256 } from '@noble/hashes/sha2.js'
import { bytesToHex } from '@noble/hashes/utils.js'
import { api, request, saveFile, workspaceId } from '../api'

export interface Backup {
  id: string
  target: string
  created: number
  bytes: number
  compact?: boolean
  summary_only?: boolean
  stored_bytes?: number
  groups?: Record<string, number>
}

type DirectoryPicker = (options: { id: string; mode: 'readwrite' }) => Promise<FileSystemDirectoryHandle>
const browser = window as Window & { showDirectoryPicker?: DirectoryPicker }
export const canChooseFolder = typeof browser.showDirectoryPicker === 'function'
export const chooseFolder = () => browser.showDirectoryPicker?.({ id: 'qx-upgrades', mode: 'readwrite' })
export const listBackups = () => api<Backup[]>('/software/backups')
export const backupName = (b: Backup) => 'QuantXZeMo-before-' + b.id + '.zip'
const path = (b: Backup) => '/software/backups/' + encodeURIComponent(b.id)
type Progress = (message: string) => void
function checkWorkspace(owner: string) {
  if (!owner || owner !== workspaceId.value) throw Error('工作区已变化，已中止备份迁移。')
}

export async function backupResponse(item: Backup) {
  const res = await request(path(item), 'POST')
  if (!res.body || res.headers.get('Content-Type') !== 'application/zip') throw Error('未收到备份文件')
  return res
}

// Hash a new read from disk, not the stream sent by the server. The
// acknowledgement contains no account data or local file paths.
export async function confirmSaved(item: Backup, file: File, progress: Progress, owner: string) {
  checkWorkspace(owner)
  if (!file.size) throw Error('本机文件为空，请重试。')
  const hash = sha256.create()
  const reader = file.stream().getReader()
  let read = 0
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      hash.update(value)
      read += value.byteLength
      progress('正在回读本机文件 · ' + Math.floor((100 * read) / file.size) + '%')
    }
  } finally {
    reader.releaseLock()
  }
  if (read !== file.size) throw Error('未能读完整份本机备份。')
  checkWorkspace(owner)
  progress('正在比对 SHA-256 并清理服务器副本…')
  await api<void>(path(item) + '/confirm', 'POST', { bytes: read, sha256: bytesToHex(hash.digest()) })
}

export async function moveBackup(
  item: Backup,
  folder: FileSystemDirectoryHandle,
  progress: Progress,
  owner: string,
) {
  checkWorkspace(owner)
  const file = await folder.getFileHandle(backupName(item), { create: true })
  const existing = await file.getFile()
  // Never overwrite an existing non-empty file, even after a failed receipt.
  if (existing.size === 0) {
    progress('正在下载升级备份…')
    const response = await backupResponse(item)
    await response.body!.pipeTo(await file.createWritable())
  }
  await confirmSaved(item, await file.getFile(), progress, owner)
}

// The legacy page reloads after a healthy upgrade. No file-picker gesture
// survives that reload. Start the ordinary download and keep the server
// copy until the operator picks the saved ZIP for an independent read.
export async function browserDownload(item: Backup, owner: string) {
  checkWorkspace(owner)
  const response = await backupResponse(item)
  const blob = await response.blob()
  if (!blob.size) throw Error('备份传输中断。')
  checkWorkspace(owner)
  saveFile(backupName(item), blob)
}

export async function prepareTransfer(version: string) {
  const owner = workspaceId.value
  const folder = await chooseFolder()
  checkWorkspace(owner)
  const before = new Set((await listBackups()).map((b) => b.id))
  return async (progress: Progress) => {
    checkWorkspace(owner)
    progress('正在定位本次升级备份…')
    const matches = (await listBackups()).filter((b) => b.target === version && !before.has(b.id))
    if (matches.length !== 1) throw Error('无法唯一识别本次备份，请在下方核对。')
    if (folder) {
      await moveBackup(matches[0], folder, progress, owner)
      return '升级成功，备份已保存并校验，服务器副本已清理。'
    }
    progress('正在下载升级备份…')
    await browserDownload(matches[0], owner)
    return '已请求下载，待文件保存后请点「核验本机 ZIP」清理服务器副本。'
  }
}
