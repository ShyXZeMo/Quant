'use strict'

// This page never handles access or refresh tokens. The authorization code
// goes only to the return URL pinned by the server during registration.
;(() => {
    const by = (id) => document.getElementById(id)
    const request = location.search
    const target = new URLSearchParams(request).get('redirect_uri')
    const login = by('login')
    const consent = by('permission')
    const paste = by('paste')
    const input = by('binding')
    const switchMode = by('use-binding')
    const submit = by('bind')
    const summary = by('preview')
    const shortcut = document.createElement('kbd')
    shortcut.textContent = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘ V' : 'Ctrl V'
    shortcut.setAttribute('aria-hidden', 'true')
    switchMode.append(shortcut)
    login.before(switchMode)
    const selector = by('workspace')
    const choices = [...document.querySelectorAll('input[name="scope"]')]
    let actor = null
    let pending = false
    by('domain').textContent = location.host
    by('destination').textContent = '回调至 ' + new URL(target).origin

    function message(text = '') {
        by('error').hidden = !text
        by('error').textContent = text
    }
    function choose() {
        const shared = selector.value !== actor.home
        by('research').hidden = shared
        choices[1].disabled = shared
        choices[0].checked = true
        by('read-hint').textContent = shared
            ? '仅查看共享的策略、指标、行情与报告'
            : '查看策略、指标、行情、回测报告和运行状态'
    }
    function screen(authenticated) {
        paste.hidden = true
        switchMode.hidden = false
        consent.hidden = !authenticated
        login.hidden = authenticated
        by('back').hidden = !actor
        by('hint').textContent = authenticated
            ? '可直接粘贴本站的绑定信息，或在下方选择权限。'
            : '可直接粘贴本站的绑定信息，或登录后授权。'
        if (!authenticated) by('username').focus()
        message()
    }
    async function api(path, body) {
        const headers = { 'X-QuantXZeMo': '1' }
        if (body) headers['Content-Type'] = 'application/json'
        if (actor && path === 'mcp/consent') headers['X-Quant-Workspace'] = actor.workspace
        const res = await fetch('/api/' + path, {
            method: body ? 'POST' : 'GET',
            credentials: 'same-origin',
            cache: 'no-store',
            headers,
            body: body ? JSON.stringify(body) : undefined,
        })
        if (res.status === 401 && path === 'me') return null
        const data = await res.json().catch(() => ({}))
        if (!res.ok) throw new Error(data.error || '连接失败，请返回插件设置重试。')
        return data
    }
    async function run(action) {
        if (pending) return
        pending = true
        message()
        const buttons = [...document.querySelectorAll('button')]
        buttons.forEach((b) => (b.disabled = true))
        try {
            await action()
        } catch (e) {
            message(e.message)
        } finally {
            buttons.forEach((b) => (b.disabled = false))
            submit.disabled = !input.value || summary.dataset.valid !== 'true'
            pending = false
        }
    }
    async function load() {
        actor = await api('me')
        if (!actor) return screen(false)
        const spaces = await api('auth/spaces')
        by('actor').textContent = actor.username
        by('initial').textContent = Array.from(actor.username)[0]
        selector.replaceChildren()
        for (const s of spaces) {
            const role = s.workspace === actor.home ? '个人工作区' : '共享只读'
            selector.add(new Option(s.username + ' · ' + role, s.workspace))
        }
        selector.value = actor.workspace
        choose()
        screen(true)
    }
    function decision(allow) {
        return run(async () => {
            const data = await api('mcp/consent', {
                request,
                home: actor.home,
                workspace: selector.value,
                scope: choices.find((item) => item.checked).value,
                allow,
            })
            complete(data, allow)
        })
    }
    function complete(data, allow) {
        const redirect = new URL(data.redirect)
        if (redirect.origin + redirect.pathname !== target)
            throw new Error('回调地址已变更，请重新连接。')
        by('hint').textContent = allow ? '请返回插件完成连接。' : '已取消绑定。'
        consent.hidden = login.hidden = paste.hidden = switchMode.hidden = true
        location.replace(redirect.href)
    }
    function preview() {
        const raw = input.value.trim()
        if (!/^QX1\.[A-Za-z0-9_-]+$/.test(raw)) throw new Error('请粘贴完整的绑定信息。')
        const data = atob(raw.slice(4).replace(/-/g, '+').replace(/_/g, '/'))
        const info = JSON.parse(new TextDecoder().decode(Uint8Array.from(data, (c) => c.charCodeAt(0))))
        const name = (value) => typeof value === 'string' && /^[\p{L}\p{M}\p{N}_.-]{1,48}$/u.test(value)
        if (!name(info.account) || !name(info.workspace) || typeof info.shared !== 'boolean')
            throw new Error('账号信息无效。')
        if (info.endpoint !== location.origin + '/mcp') throw new Error('绑定信息属于另一站点。')
        if (!Number.isInteger(info.expires) || !/^[a-f0-9]{64}$/.test(info.ticket))
            throw new Error('绑定信息无效，请重新复制。')
        if (info.scope === 'confirm') throw new Error('实盘权限仅可通过插件绑定授予。')
        if (!['read', 'research'].includes(info.scope) || (info.shared && info.scope !== 'read'))
            throw new Error('权限无效，请重新复制。')
        return info
    }
    function showPaste() {
        consent.hidden = login.hidden = switchMode.hidden = true
        by('password').value = ''
        by('hint').textContent = '粘贴来自本站的绑定信息，核对账号与授权范围。'
        paste.hidden = false
        input.oninput()
        input.focus()
        message()
    }
    switchMode.onclick = showPaste
    // Accept an explicit paste from the native client's OAuth screen without
    // reading the clipboard on arrival or submitting anything automatically.
    document.addEventListener('paste', (event) => {
        const value = event.clipboardData?.getData('text/plain').trim()
        if (!value?.startsWith('QX1.')) return
        event.preventDefault()
        if (pending || (switchMode.hidden && paste.hidden)) return
        showPaste()
        input.value = value.length <= input.maxLength ? value : ''
        input.oninput()
        if (!input.value) message('绑定信息过长，请在本站重新复制。')
    })
    by('go-back').onclick = () => {
        input.value = ''
        input.oninput()
        screen(Boolean(actor))
    }
    input.oninput = () => {
        message()
        submit.disabled = true
        summary.dataset.valid = 'false'
        try {
            const info = preview()
            const label = document.createElement('strong')
            label.textContent = info.account + (info.shared ? ' → ' + info.workspace : ' · 个人工作区')
            const scope = document.createElement('span')
            scope.textContent = info.shared
                ? '共享只读'
                : info.scope === 'research'
                  ? '策略研究'
                  : '只读查询'
            summary.replaceChildren(label, scope)
            summary.dataset.valid = 'true'
            submit.disabled = pending
        } catch {
            summary.textContent = input.value
                ? '请检查绑定信息是否完整且来自本站。'
                : '仅使用你刚才从本站复制的信息，请勿粘贴密码或 API 密钥。'
        }
    }
    paste.onsubmit = (event) => {
        event.preventDefault()
        run(async () => {
            try {
                preview()
            } catch {
                throw new Error('请检查绑定信息是否完整且来自本站。')
            }
            const binding = input.value.trim()
            input.value = ''
            input.oninput()
            const res = await fetch('/oauth/bind', {
                method: 'POST',
                credentials: 'omit',
                cache: 'no-store',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ binding, request }),
            })
            if (!res.ok) throw new Error('绑定失败，请重新从本站复制一次性信息。')
            complete(await res.json(), true)
        })
    }
    login.onsubmit = (event) => {
        event.preventDefault()
        run(async () => {
            const password = by('password').value
            by('password').value = ''
            await api('auth/login', { username: by('username').value.trim(), password })
            await load()
        })
    }
    selector.onchange = choose
    by('other').onclick = () => screen(false)
    by('back').onclick = () => screen(true)
    by('cancel').onclick = () => decision(false)
    consent.onsubmit = (event) => {
        event.preventDefault()
        decision(true)
    }
    run(load)
})()
