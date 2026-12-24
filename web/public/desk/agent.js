'use strict'

// Shared by the terminal and research screens. No model, prompts or
// credentials are embedded in the web client.
;(() => {
    const open = document.getElementById('qx-agent-open')
    const dialog = document.createElement('dialog')
    dialog.id = 'qx-agent'
    dialog.setAttribute('aria-labelledby', 'qx-agent-title')
    dialog.innerHTML = `
    <div class="ai-head">
      <div class="ai-mark" aria-hidden="true"><svg width="23" height="23" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
        <path d="M8 3v5m8-5v5M6 8h12v3a6 6 0 0 1-12 0zm-2 0h16m-8 9v4"/>
      </svg></div>
      <h2 id="qx-agent-title">外部 AI</h2>
      <span class="ai-chip" id="ai-status">正在读取</span>
      <form method="dialog"><button class="icon-button" aria-label="关闭外部 AI">×</button></form>
    </div>
    <div class="ai-tabs">
      <button type="button" aria-pressed="true" aria-controls="ai-remote">插件绑定</button>
      <button type="button" aria-pressed="false" aria-controls="ai-activity">最近操作</button>
    </div>
    <div class="ai-scroll">
      <section id="ai-remote"></section>
      <section id="ai-activity" hidden>
        <div class="ai-subhead"><span>最近 15 条记录</span><button type="button" id="ai-reload">刷新</button></div>
        <div id="ai-records"></div>
      </section>
    </div>
    <p id="ai-feedback" role="status" aria-live="polite" hidden></p>
    `
    document.body.append(dialog)
    const by = (selector) => dialog.querySelector(selector)
    const tabs = [...dialog.querySelectorAll('.ai-tabs button')]
    const actions = {
        binding_copy: '生成绑定信息',
        binding_cancel: '取消待绑定',
        live_binding: '签发实盘绑定信息',
        remote_connect: '绑定插件',
        remote_switch: '切换插件权限',
        remote_revoke: '移除插件',
        connect: '授权连接',
        revoke: '断开连接',
        workspace_status: '查询连接',
        strategy_list: '查询策略库',
        strategy_get: '读取策略',
        strategy_versions: '查询策略版本',
        strategy_check: '校验参数',
        strategy_save: '保存策略',
        market_archives: '查看行情归档',
        market_candles: '读取收盘行情',
        indicator_list: '查询指标',
        indicator_save: '保存指标',
        backtest_submit: '提交回测',
        backtest_results: '比较回测',
        backtest_detail: '查看报告明细',
        backtest_cancel: '取消回测',
        follow_list: '查看自动回测',
        follow_control: '管理自动回测',
        execution_status: '查看账户与任务',
        paper_account_create: '新建本地模拟账户',
        paper_start: '启动本地模拟',
        paper_stop: '停止本地模拟',
        demo_start: '启动交易所模拟',
        demo_stop: '停止交易所模拟',
        live_start: '启动主网实盘',
        live_stop: '停止主网实盘',
    }
    const status = {
        ok: '已完成',
        started: '已请求',
        prompt: '签名请求',
        failed: '未完成',
        denied: '权限不足',
    }
    const date = new Intl.DateTimeFormat('zh-CN', {
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
        hour12: false,
    })
    let owner,sequence=0

    function feedback(text, error = false) {
        const note = by('#ai-feedback')
        note.hidden = !text
        note.textContent = text
        note.classList.toggle('problem', error)
    }

    function connectionStatus(snapshot) {
        const paired = snapshot.links.some((d) => d.editable)
        open.classList.toggle('paired', paired)
        if (by('#ai-remote').hidden) return
        dialog.classList.toggle('paired', paired)
        by('#ai-status').textContent = paired ? '已绑定' : snapshot.endpoint ? '可绑定' : '未开启'
    }
    const remote = QuantRemote.mount(by('#ai-remote'), feedback, connectionStatus)

    function records(rows) {
        const list = by('#ai-records')
        list.replaceChildren()
        if (!rows.length) {
            const empty = document.createElement('p')
            empty.textContent = '暂无记录。连接后，AI 的操作会显示在这里。'
            list.append(empty)
        }
        for (const row of rows) {
            const line = document.createElement('div')
            const action = document.createElement('b'),
                detail = document.createElement('small')
            const time = document.createElement('time'),
                result = document.createElement('span')
            action.textContent = actions[row.action] || row.action
            detail.textContent = row.subject
            time.textContent = date.format(row.created * 1000)
            result.textContent = status[row.status] || row.status
            result.dataset.status = row.status
            if (row.subject) action.append(detail)
            line.append(action, time, result)
            list.append(line)
        }
    }

    async function load(){
        const id=++sequence
        by('#ai-reload').disabled=true
        try{
            const snapshot=await QuantDesk.read('agent')
            if(id===sequence)records(snapshot.recent)
        }catch(e){if(id===sequence)feedback(e.message,true)}
        finally{if(id===sequence)by('#ai-reload').disabled=false}
    }

    function show(tab) {
        feedback('')
        for (const t of tabs) {
            t.setAttribute('aria-pressed', String(t === tab))
            by('#' + t.getAttribute('aria-controls')).hidden = t !== tab
        }
        by('.ai-scroll').scrollTop = 0
        if(tab===tabs[0]){
            by('#ai-status').textContent='正在读取'
            remote.load()
        }else{
            by('#ai-status').textContent='操作记录'
            load()
        }
    }
    document.addEventListener('qx:session', ({ detail }) => {
        open.hidden = detail.role !== 'editor' || detail.home !== detail.workspace
        if (open.hidden || owner === detail.workspace) return
        owner = detail.workspace
        const url = new URL(location.href)
        const to = url.searchParams.get('connect')
        if (to === 'ai' || to === 'mcp') {
            // This link opens the settings only. It can never select or grant a scope.
            url.searchParams.delete('connect')
            history.replaceState(history.state, '', url)
            showDialog()
        }
    })
    function showDialog() {
        const drawer = document.getElementById('nav-drawer')
        if (drawer?.open) drawer.close()
        show(tabs[0])
        dialog.showModal()
    }
    open.onclick = showDialog
    tabs.forEach((tab) => { tab.onclick = () => show(tab) })
    by('#ai-reload').onclick = load
})()
