'use strict'

// Only the user-triggered copy operation receives the one-use credential.
// Keep it out of the DOM, saved workspaces, page URLs and connection history.
const QuantRemote = (() => {
    function mount(panel, feedback, status) {
        panel.innerHTML = `
          <div id="ai-remote-off" class="ai-wait" hidden>
            <strong>本站尚未开启插件绑定</strong>
            <p>请联系站点管理员确认服务地址。已有授权仍可在下方移除。</p>
          </div>
          <section class="qx-binding" id="ai-binding" hidden>
            <div class="qx-binding-head">
              <img src="/quantxzemo.png" alt="" width="33" height="33">
              <div><strong id="ai-site"></strong><small id="ai-actor"></small></div>
              <span class="qx-badge" id="ai-transport-kind"></span>
              <button type="button" id="ai-copy-site" aria-label="复制 MCP 地址" title="复制 MCP 地址">
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M9 15l6-6m-3-3 2-2a5 5 0 0 1 7 7l-3 3M12 18l-2 2a5 5 0 0 1-7-7l3-3"/></svg>
              </button>
            </div>
            <label class="qx-space">工作区<select id="ai-space" aria-label="要授权的工作区"></select></label>
            <div class="qx-choices" role="group" aria-label="授权范围">
              <button id="ai-read" type="button" aria-pressed="true">
                <b>只读查询</b><small>查看策略、行情与报告</small>
              </button>
              <button id="ai-research" type="button" aria-pressed="false">
                <b>策略研究</b><small>可保存策略、回测和本地模拟</small>
              </button>
              <button id="ai-live" type="button" aria-pressed="false">
                <b>直接启停实盘<span>仅本人</span></b>
                <small>包含策略研究。已授权的插件可直接启停实盘。</small>
              </button>
            </div>
            <label class="qx-live-note" id="ai-live-note" hidden>
              <input type="checkbox" id="ai-live-ack">
              <span>我授权此插件直接启停实盘，不再二次确认。策略会使用真实资金自动下单。</span>
            </label>
            <button id="ai-copy-binding" type="button" class="button primary">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><rect x="8" y="8" width="12" height="13" rx="2"/><path d="M15 5V4a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v10c0 1 1 2 2 2"/></svg>
              <span>复制绑定信息</span>
            </button>
            <small class="qx-warning">5 分钟内限用一次。仅粘贴到插件绑定页，切勿发送至聊天。</small>
            <div class="qx-pending" id="ai-pending" hidden>
              <div><strong id="ai-pending-label"></strong><small id="ai-countdown"></small></div>
              <button type="button" id="ai-cancel-binding">作废</button>
            </div>
          </section>
          <div class="qx-links-title">
            <strong>已绑定 <span id="ai-link-count">0</span></strong>
            <button type="button" id="ai-refresh-links">刷新</button>
          </div>
          <div id="ai-connections"></div>
          <small id="ai-link-note" hidden>退出网页后绑定仍有效。移除会阻止后续访问，已提交的任务继续运行。</small>`
        const by = (id) => panel.querySelector('#' + id)
        const space = by('ai-space')
        const copy = by('ai-copy-binding')
        const read = by('ai-read')
        const research = by('ai-research')
        const live = by('ai-live')
        const ack = by('ai-live-ack')
        const permissions = { read: '只读查询', research: '策略研究', confirm: '直接启停实盘' }
        const dialog = panel.closest('dialog')
        let state = null
        let scope = 'read'
        let sequence = 0
        let timer = 0

        function element(tag, value, className) {
            const el = document.createElement(tag)
            if (value) el.textContent = value
            if (className) el.className = className
            return el
        }
        function choose(next) {
            const shared = space.value !== state.home
            scope = shared ? 'read' : next
            read.setAttribute('aria-pressed', String(scope === 'read'))
            research.setAttribute('aria-pressed', String(scope === 'research'))
            live.hidden = shared
            live.setAttribute('aria-pressed', String(scope === 'confirm'))
            ack.checked = false
            by('ai-live-note').hidden = scope !== 'confirm'
            copy.disabled = scope === 'confirm'
            research.disabled = shared
            research.querySelector('small').textContent = shared
                ? '共享工作区仅允许只读'
                : '可保存策略、回测和本地模拟'
        }
        function setup() {
            if (!state.endpoint) return
            const site = new URL(state.endpoint)
            const selected = space.value
            by('ai-site').textContent = site.host
            by('ai-copy-site').title = '复制 MCP 地址 ' + state.endpoint
            by('ai-transport-kind').textContent = site.protocol === 'https:' ? 'HTTPS' : '仅本机'
            space.replaceChildren()
            for (const s of state.spaces) {
                if (s.workspace === state.home) by('ai-actor').textContent = s.username
                space.add(
                    new Option(
                        s.username + (s.workspace === state.home ? ' · 个人' : ' · 共享只读'),
                        s.workspace,
                    ),
                )
            }
            if (state.spaces.some((s) => s.workspace === selected)) space.value = selected
            else space.value = state.home
            choose(selected === space.value ? scope : 'read')
            pending(state.pending)
        }
        function pending(ticket) {
            clearInterval(timer)
            state.pending = ticket
            by('ai-pending').hidden = !ticket
            copy.querySelector('span').textContent = ticket ? '重新复制并作废旧信息' : '复制绑定信息'
            if (!ticket) return
            const label = state.spaces.find((s) => s.workspace === ticket.workspace)?.username
            by('ai-pending-label').textContent =
                '待绑定 · ' + (label || '') + (' · ' + permissions[ticket.scope])
            let ticks = 0
            function update() {
                const left = Math.max(0, Math.ceil(ticket.expires - Date.now() / 1000))
                by('ai-countdown').textContent =
                    '剩余 ' + Math.floor(left / 60) + ':' + String(left % 60).padStart(2, '0')
                if (!left) {
                    pending(null)
                    feedback('绑定信息已过期。需要绑定时请重新复制。')
                } else if (++ticks % 5 === 0 && !document.hidden && !panel.hidden && !panel.inert) {
                    refreshPending(ticket.id)
                }
            }
            timer = setInterval(update, 1000)
            update()
        }
        async function refreshPending(id) {
            const initial = sequence
            try {
                const fresh = await QuantDesk.read('remote')
                if (
                    initial !== sequence ||
                    state.pending?.id !== id ||
                    fresh.home !== QuantDesk.workspace()
                )
                    return
                if (fresh.pending?.id === id || panel.inert) return
                const linked = fresh.links.some(
                    (link) => link.mine && !state.links.some((old) => old.id === link.id),
                )
                if (!linked && !fresh.pending && ++misses < 3) return
                render(fresh)
                feedback(linked ? '插件已绑定，可在客户端使用。' : '绑定信息已更新。')
            } catch {
                // Losing focus or network access must not generate a new credential.
            }
        }
        let misses = 0
        function cancel(id) {
            return QuantDesk.read('binding', { action: 'cancel', id })
        }
        async function issue() {
            if (!state || panel.inert || (scope === 'confirm' && !ack.checked)) return
            panel.inert = true
            const id = ++sequence
            feedback('')
            const request = QuantDesk.read('binding', {
                action: 'create',
                workspace: space.value,
                scope,
                ...(scope === 'confirm' ? { acknowledge_live: ack.checked } : {}),
            })
            let issued
            let awaiting = state.pending
            try {
                // Start the clipboard operation during the click for browsers
                // that require a user gesture even while the request is pending.
                const payload = request.then((data) => {
                    issued = data.pending
                    if (id !== sequence || state.home !== QuantDesk.workspace())
                        throw Error('工作区已变化')
                    return data.binding
                })
                if (navigator.clipboard?.write && typeof ClipboardItem !== 'undefined') {
                    const content = payload.then((text) => new Blob([text], { type: 'text/plain' }))
                    // A denied clipboard can reject before it starts consuming the blob.
                    // Observe both failures, without swallowing an issuance error.
                    const write = async () =>
                        navigator.clipboard.write([new ClipboardItem({ 'text/plain': content })])
                    await Promise.all([content, write()])
                } else {
                    const text = await payload
                    await navigator.clipboard.writeText(text)
                }
                if (sequence !== id) return
                misses = 0
                pending(issued)
                feedback('已复制。请在插件绑定页粘贴并点击「绑定」。')
                if (scope === 'confirm') {
                    ack.checked = false
                    copy.disabled = true
                }
            } catch {
                let message = '剪贴板不可用，请允许本站复制后重试。'
                try {
                    const data = await request
                    awaiting = data.pending
                    await cancel(data.pending.id)
                    awaiting = null
                } catch (err) {
                    message = err.message
                }
                if (sequence === id) {
                    pending(awaiting)
                    feedback(message, true)
                }
            } finally {
                if (sequence === id) panel.inert = false
            }
        }
        dialog.addEventListener('close', () => {
            clearInterval(timer)
            if (state?.endpoint) choose('read')
        })
        space.onchange = () => choose('read')
        read.onclick = () => choose('read')
        research.onclick = () => choose('research')
        live.onclick = () => choose('confirm')
        ack.onchange = () => {
            copy.disabled = scope === 'confirm' && !ack.checked
        }
        by('ai-copy-site').onclick = async () => {
            try {
                await navigator.clipboard.writeText(state.endpoint)
                feedback('已复制 MCP 地址，适用于只接受网址的客户端。')
            } catch {
                feedback(state.endpoint, true)
            }
        }
        copy.onclick = issue
        by('ai-cancel-binding').onclick = async () => {
            if (!state.pending || panel.inert) return
            panel.inert = true
            try {
                await cancel(state.pending.id)
                await load()
                feedback('待绑定信息已作废。')
            } catch (err) {
                feedback(err.message, true)
            } finally {
                panel.inert = false
            }
        }
        function card(link) {
            const item = element('div', '', 'qx-link')
            const head = element('div', '', 'qx-link-head')
            const title = element('div')
            title.append(element('strong', link.client + ' · ' + link.actor))
            const tag = element('span', permissions[link.scope], 'qx-rights')
            tag.classList.toggle('qx-trading', link.scope === 'confirm')
            const target =
                link.mine && link.workspace === state.home ? '个人工作区' : link.owner + ' · 共享只读'
            const when = new Date((link.used || link.created) * 1000).toLocaleString('zh-CN', {
                hour12: false,
            })
            const stamp = link.used ? '上次使用 ' : '绑定于 '
            title.append(element('small', target))
            head.append(title, tag)
            item.append(head)
            if (!link.editable && link.mine) item.append(element('small', link.origin))
            item.append(
                element('small', stamp + when + ' · ' + link.id.slice(0, 8).toUpperCase(), 'qx-used'),
            )

            const controls = element('div', '', 'qx-link-actions')
            const remove = element('button', '移除', 'qx-remove')
            remove.type = 'button'
            const edit = element('button', '切换工作区 / 权限', 'qx-edit')
            edit.type = 'button'
            if (link.editable) controls.append(edit)
            controls.append(remove)
            item.append(controls)
            const form = element('div', '', 'qx-link-form')
            form.hidden = true
            item.append(form)

            function submit(change) {
                return load({ id: link.id, revision: link.revision, ...change })
            }
            function confirm(note, name, send) {
                const ask = element('small', note)
                const row = element('div', '', 'qx-confirm-row')
                const cancel = element('button', '取消')
                const save = element('button', name, 'button primary')
                cancel.type = save.type = 'button'
                cancel.onclick = () => {
                    form.hidden = true
                    controls.hidden = false
                }
                save.onclick = send
                row.append(cancel, save)
                form.append(ask, row)
                form.hidden = false
                controls.hidden = true
            }
            edit.onclick = () => {
                const spaces = element('select')
                const scope = element('select')
                spaces.setAttribute('aria-label', '绑定工作区')
                scope.setAttribute('aria-label', '插件权限')
                for (const s of state.spaces)
                    spaces.add(
                        new Option(
                            s.username + (s.workspace === state.home ? ' · 本人' : ' · 共享'),
                            s.workspace,
                        ),
                    )
                spaces.value = link.workspace
                scope.add(new Option('只读查询', 'read'))
                scope.add(new Option('策略研究', 'research'))
                function choose() {
                    const shared = spaces.value !== state.home
                    scope.options[1].disabled = scope.disabled = shared
                    scope.value =
                        shared || spaces.value !== link.workspace
                            ? 'read'
                            : link.scope === 'confirm'
                              ? 'research'
                              : link.scope
                }
                spaces.onchange = choose
                choose()
                const selects = element('div', '', 'qx-selects')
                selects.append(spaces, scope)
                form.replaceChildren(selects)
                confirm(
                    link.scope === 'confirm'
                        ? '保存后将取消实盘授权。再次开通必须重新复制绑定。'
                        : '共享工作区仅可查看。开通实盘须重新复制绑定。',
                    '保存切换',
                    () => submit({ workspace: spaces.value, scope: scope.value, revoke: false }),
                )
            }
            remove.onclick = () => {
                form.replaceChildren()
                confirm('移除后此连接立即失效。再次使用需要重新授权。', '确认移除', () =>
                    submit({ revoke: true }),
                )
            }
            return item
        }

        function render(data) {
            state = data
            by('ai-binding').hidden = !state.endpoint
            by('ai-remote-off').hidden = Boolean(state.endpoint)
            setup()
            const list = by('ai-connections')
            list.replaceChildren(...state.links.map(card))
            if (!state.links.length) list.append(element('p', '暂未绑定插件', 'qx-none'))
            by('ai-link-count').textContent = state.links.length
            by('ai-link-note').hidden = !state.links.length
            status(state)
        }
        async function load(body) {
            const current = ++sequence
            const user = QuantDesk.workspace()
            panel.inert = true
            feedback('')
            try {
                const data = await QuantDesk.read('remote', body)
                if (current !== sequence || user !== QuantDesk.workspace() || data.home !== user) return
                render(data)
                if (body)
                    feedback(
                        body.revoke ? '连接已移除。' : '切换已生效。若工具列表未更新，请在客户端刷新。',
                    )
            } catch (err) {
                if (current === sequence) feedback(err.message, true)
            } finally {
                if (current === sequence) panel.inert = false
            }
        }
        by('ai-refresh-links').onclick = () => load()
        return {
            load,
            get state() {
                return state
            },
        }
    }
    return { mount }
})()
