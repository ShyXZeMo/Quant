// Load the panel only when it is opened in the authenticated desk.
const host = document.getElementById('utility-panel')!
let generation = 0
async function mountPanel() {
  const request = ++generation
  const workspace = host.dataset.workspace
  if (!workspace) {
    host.replaceChildren()
    return
  }
  if (host.querySelector('qx-utilities')) return
  host.textContent = '正在加载…'
  try {
    const { registerPanel } = await import('./panel')
    if (request !== generation) return
    registerPanel()
    const pane = document.createElement('qx-utilities')
    pane.setAttribute('workspace', workspace)
    host.replaceChildren(pane)
  } catch {
    if (request === generation) host.textContent = '加载未完成，请刷新页面重试。'
  }
}
document.addEventListener('qx:panel', mountPanel)
void mountPanel()
