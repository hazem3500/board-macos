// The menu-bar popover (a local page with the app's IPC; the Board page itself never gets IPC). Reads everything fresh
// when it opens (menu_load), answers and snoozes in place, and the top field searches the Board or adds to its Inbox.
// Every piece of Board text goes in through textContent, never as HTML.
(() => {
  const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args)
  const $ = id => document.getElementById(id)
  const body = $('body'), q = $('q'), toastEl = $('toast')
  const SHOW_NEEDS = 6, SHOW_NOW = 5

  let data = null, loading = false, again = false
  let results = null, searching = 0, searchTimer = 0
  let sel = -1
  const drafts = new Map(), open = new Set(), busy = new Set(), errors = new Map()
  let snoozing = null, leaving = new Set()

  // ---------- small helpers ----------
  function el(tag, cls, text) {
    const e = document.createElement(tag)
    if (cls) e.className = cls
    if (text != null) e.textContent = text
    return e
  }
  function svg(paths, cls = '') {
    const ns = 'http://www.w3.org/2000/svg'
    const s = document.createElementNS(ns, 'svg')
    s.setAttribute('viewBox', '0 0 16 16')
    s.setAttribute('aria-hidden', 'true')
    if (cls) s.setAttribute('class', cls)
    for (const d of paths) { const p = document.createElementNS(ns, 'path'); p.setAttribute('d', d); s.append(p) }
    return s
  }
  const ICON = {
    clock: ['M8 2.25a5.75 5.75 0 1 0 0 11.5 5.75 5.75 0 0 0 0-11.5Z', 'M8 5v3.25l2 1.25'],
    open: ['M6 3.5H3.75v8.75h8.75V10', 'M9 2.75h4.25V7', 'M13 3 7.5 8.5'],
    check: ['M3.5 8.5 6.5 11.5 12.5 4.75'],
    card: ['M3 3.75h10v8.5H3z', 'M5.5 6.5h5', 'M5.5 9h3'],
    plus: ['M8 3.5v9', 'M3.5 8h9'],
    thread: ['M3 4.25h10v6.5H8.5L5.5 13v-2.25H3z'],
  }
  function ago(iso) {
    const t = Date.parse(iso || '')
    if (!t) return ''
    const s = Math.max(0, (Date.now() - t) / 1000)
    if (s < 60) return 'now'
    if (s < 3600) return `${Math.floor(s / 60)}m`
    if (s < 86400) return `${Math.floor(s / 3600)}h`
    return `${Math.floor(s / 86400)}d`
  }
  function initials(name) {
    const words = String(name || '').replace(/([a-z])([A-Z])/g, '$1 $2').split(/[\s\-_.]+/).filter(w => /^[\p{L}\p{N}]/u.test(w))
    if (!words.length) return 'B'
    return (words.length === 1 ? words[0].slice(0, 2) : words[0][0] + words[1][0]).toUpperCase()
  }
  function avatar(name, status = '') {
    const a = el('span', `avatar ${status}`, initials(name))
    a.setAttribute('aria-hidden', 'true')
    return a
  }
  function button(text, cls, onClick) {
    const b = el('button', `btn ${cls || ''}`.trim(), text)
    b.type = 'button'
    b.title = text
    b.addEventListener('click', e => { e.stopPropagation(); onClick(e) })
    return b
  }
  function tool(icon, label, onClick) {
    const b = el('button', 'tool')
    b.type = 'button'
    b.title = label
    b.setAttribute('aria-label', label)
    b.append(svg(icon))
    b.addEventListener('click', e => { e.stopPropagation(); onClick(e, b) })
    return b
  }
  let toastTimer = 0
  function toast(text, kind = '') {
    toastEl.textContent = text
    toastEl.className = `toast on ${kind}`
    clearTimeout(toastTimer)
    toastTimer = setTimeout(() => { toastEl.className = `toast ${kind}` }, kind === 'error' ? 3200 : 1600)
  }
  const clock = d => d.toLocaleTimeString([], { hour: 'numeric', minute: d.getMinutes() ? '2-digit' : undefined })
  function snoozeChoices() {
    const now = new Date(), out = [{ label: '1 hour', at: new Date(now.getTime() + 3600e3) }]
    const evening = new Date(now); evening.setHours(18, 0, 0, 0)
    if (now.getHours() < 16) out.push({ label: 'This evening', at: evening })
    const tomorrow = new Date(now); tomorrow.setDate(now.getDate() + 1); tomorrow.setHours(9, 0, 0, 0)
    out.push({ label: 'Tomorrow', at: tomorrow })
    const monday = new Date(now); monday.setDate(now.getDate() + ((8 - now.getDay()) % 7 || 7)); monday.setHours(9, 0, 0, 0)
    if (monday.getTime() - tomorrow.getTime() > 86400e3) out.push({ label: 'Next week', at: monday })
    return out
  }
  const until = d => (d.toDateString() === new Date().toDateString() ? clock(d) : d.toLocaleDateString([], { weekday: 'short' }) + ' ' + clock(d))

  // ---------- reading ----------
  async function load() {
    if (loading) { again = true; return }
    loading = true
    try {
      data = await invoke('menu_load')
      window.__menuOk = true
    } catch (e) {
      data = data || { paired: true, error: String(e) }
    }
    loading = false
    render()
    if (again) { again = false; load() }
  }
  const typing = () => { const a = document.activeElement; return a && a.tagName === 'TEXTAREA' && a.value.trim() }

  function waitingCards() {
    const snoozed = data?.snoozed || {}
    return (data?.desk?.needs || []).filter(c => !snoozed[c.id] && !leaving.has(c.id))
  }
  function waitingThreads() {
    return (data?.desk?.now || []).filter(t => !leaving.has(t.id))
  }

  // ---------- render ----------
  function render() {
    const keep = document.activeElement?.dataset?.key
    body.replaceChildren()
    paintFooter()
    $('top').hidden = data && !data.paired
    if (!data) { body.append(el('div', 'skeleton'), el('div', 'skeleton')); return fit() }
    if (!data.paired) { body.append(connectPanel()); return fit() }
    if (q.value.trim()) body.append(searchView())
    else body.append(deskView())
    if (keep) body.querySelector(`[data-key="${CSS.escape(keep)}"]`)?.focus()
    paintSel()
    fit()
  }

  function connectPanel() {
    const box = el('div', 'empty')
    const ns = 'http://www.w3.org/2000/svg'
    const mark = document.createElementNS(ns, 'svg')
    mark.setAttribute('viewBox', '236 268 552 488'); mark.setAttribute('class', 'mark'); mark.setAttribute('aria-hidden', 'true')
    for (const [x, y, h] of [[268, 300, 424], [448, 300, 176], [628, 300, 300]]) {
      const r = document.createElementNS(ns, 'rect'); r.setAttribute('x', x); r.setAttribute('y', y); r.setAttribute('width', 128); r.setAttribute('height', h); r.setAttribute('rx', 4); mark.append(r)
    }
    box.append(mark, el('h2', '', 'Connect this Mac'),
      el('p', '', 'See what needs you, answer it and add tasks right from the menu bar. You sign in once in the Board window.'),
      button('Connect…', 'primary', () => invoke('menu_do', { action: 'pair' })))
    return box
  }

  function notices(frag) {
    if (data.reconnect) {
      const n = el('div', 'notice')
      n.append(el('span', 'grow', 'Reconnect this Mac to see threads and search from here.'), button('Reconnect', '', () => invoke('menu_do', { action: 'pair' })))
      frag.append(n)
    } else if (data.error || data.offline) {
      const n = el('div', 'notice')
      n.append(el('span', 'grow', data.desk ? `${data.error || 'Can’t reach the Board'}. Showing the last read.` : (data.error || 'Can’t reach the Board')), button('Try again', '', load))
      frag.append(n)
    }
  }

  function deskView() {
    const frag = document.createDocumentFragment()
    notices(frag)
    const cards = waitingCards(), threads = waitingThreads()
    const snoozedCount = Object.keys(data.snoozed || {}).length
    const total = Math.max(0, (data.desk?.count ?? cards.length) - Object.keys(data.snoozed || {}).filter(id => (data.desk?.needs || []).some(c => c.id === id)).length - [...leaving].filter(id => (data.desk?.needs || []).some(c => c.id === id)).length)

    const needs = el('section', 'section')
    needs.setAttribute('aria-label', 'Needs you')
    if (cards.length || threads.length) {
      const head = el('h2', 'head', 'Needs you')
      if (total) head.append(el('span', 'n', String(total)))
      if (total > Math.min(cards.length, SHOW_NEEDS)) {
        const more = el('button', 'more', 'See all'); more.type = 'button'
        more.addEventListener('click', () => invoke('menu_open', { view: 'needs' }))
        head.append(more)
      }
      needs.append(head)
      for (const c of cards.slice(0, SHOW_NEEDS)) needs.append(needCard(c))
      for (const t of threads) needs.append(threadCard(t))
    } else if (data.desk) {
      const box = el('div', 'empty')
      const ok = el('span', 'ok-mark'); ok.append(svg(ICON.check))
      box.append(ok, el('h2', '', 'Nothing needs you'), el('p', '', 'New questions from your bots show up here and as notifications.'))
      needs.append(box)
    }
    if (snoozedCount) {
      const n = el('div', 'notice')
      n.append(el('span', 'grow', `${snoozedCount} snoozed on this Mac`), button('Show now', 'quiet', () => {
        for (const id of Object.keys(data.snoozed)) invoke('menu_snooze', { card: id, until: 0 })
        data.snoozed = {}
        render()
      }))
      needs.append(n)
    }
    frag.append(needs)

    const moving = (data.now?.items || []).filter(i => i.status === 'doing' || i.status === 'review')
    if (moving.length) {
      const now = el('section', 'section')
      now.setAttribute('aria-label', 'Now')
      const head = el('h2', 'head', 'Now')
      if (moving.length > SHOW_NOW) {
        const more = el('button', 'more', `${moving.length - SHOW_NOW} more`); more.type = 'button'
        more.addEventListener('click', () => invoke('menu_open', {}))
        head.append(more)
      }
      now.append(head)
      for (const i of moving.slice(0, SHOW_NOW)) now.append(nowRow(i))
      frag.append(now)
    }
    return frag
  }

  function cardShell(key, face, titleText, by) {
    const card = el('article', 'card')
    card.dataset.sel = key
    if (open.has(key)) card.classList.add('open')
    const main = el('div', 'main')
    const row = el('div', 'title-row')
    const title = el('h3', 'title', titleText)
    title.title = titleText
    const tools = el('div', 'tools')
    row.append(title, tools)
    const byline = el('p', 'by')
    byline.append(document.createTextNode(by.filter(Boolean).join(' · ')))
    main.append(row, byline)
    card.append(face, main)
    return { card, main, tools }
  }

  function textBlock(main, key, text, title) {
    if (!text || text === title) return
    const p = el('p', 'text', text)
    main.append(p)
    requestAnimationFrame(() => {
      if (open.has(key) || p.scrollHeight <= p.clientHeight + 1) return
      const more = el('button', 'text-more', 'Show more'); more.type = 'button'
      more.addEventListener('click', e => { e.stopPropagation(); open.add(key); render() })
      p.after(more)
      fit()
    })
  }

  function snoozeRow(main, key, onPick) {
    if (snoozing !== key) return
    const row = el('div', 'snooze')
    row.append(el('span', 'label', 'Snooze until'))
    for (const c of snoozeChoices()) row.append(button(c.label, '', () => onPick(c.at)))
    main.append(row)
  }

  function errorLine(main, key) {
    if (errors.has(key)) main.append(el('p', 'note', errors.get(key)))
  }

  function replyBox(main, key, placeholder, send) {
    const box = el('div', 'reply')
    const ta = el('textarea')
    ta.rows = 1
    ta.placeholder = placeholder
    ta.maxLength = 2000
    ta.dataset.key = `reply:${key}`
    ta.value = drafts.get(key) || ''
    ta.setAttribute('aria-label', placeholder)
    const go = button('Send', 'primary', () => submit())
    go.disabled = busy.has(key) || !ta.value.trim()
    const submit = () => { const text = ta.value.trim(); if (text && !busy.has(key)) send(text) }
    ta.addEventListener('input', () => { drafts.set(key, ta.value); go.disabled = busy.has(key) || !ta.value.trim(); fit() })
    ta.addEventListener('keydown', e => {
      if (e.key === 'Enter' && (e.metaKey || !e.shiftKey) && !e.isComposing) { e.preventDefault(); submit() }
    })
    ta.addEventListener('click', e => e.stopPropagation())
    box.append(ta, go)
    main.append(box)
  }

  function finish(key, message) {
    leaving.add(key)
    const node = body.querySelector(`[data-sel="${CSS.escape(key)}"]`)
    node?.classList.add('leaving')
    toast(message)
    setTimeout(() => { render() }, 220)
  }

  function needCard(c) {
    const key = c.id
    const { card, main, tools } = cardShell(key, avatar(c.asker || 'Board'), c.title, [c.asker, c.project, ago(c.at)])
    textBlock(main, key, c.text, c.title)
    tools.append(
      tool(ICON.clock, 'Snooze', () => { snoozing = snoozing === key ? null : key; render() }),
      tool(ICON.open, 'Open in Board', () => invoke('menu_open', { card: c.id })))
    if (snoozing === key) tools.classList.add('on')
    tools.firstChild.setAttribute('aria-expanded', String(snoozing === key))
    const answer = async args => {
      busy.add(key); errors.delete(key); render()
      try {
        await invoke('menu_answer', { card: c.id, option: null, text: null, ...args })
        drafts.delete(key)
        finish(key, 'Sent')
      } catch (e) {
        errors.set(key, String(e))
      }
      busy.delete(key)
      render()
    }
    if (c.kind === 'choice' && (c.options || []).length >= 2) {
      const opts = [...c.options]
      if (c.recommend && opts.includes(c.recommend)) { opts.splice(opts.indexOf(c.recommend), 1); opts.unshift(c.recommend) }
      const row = el('div', 'answers')
      for (const o of opts) {
        const b = button(o, o === c.recommend ? 'primary' : '', () => answer({ option: o }))
        b.disabled = busy.has(key)
        if (o === c.recommend) b.title = `${o} (recommended)`
        row.append(b)
      }
      main.append(row)
    } else if (c.kind === 'multi' && c.recommend) {
      const row = el('div', 'answers')
      const b = button(c.recommend, 'primary', () => answer({ option: c.recommend })); b.disabled = busy.has(key)
      row.append(b, button('Pick on the Board', 'quiet', () => invoke('menu_open', { card: c.id })))
      main.append(row)
    } else if (c.kind === 'text') {
      replyBox(main, key, 'Your answer', text => answer({ text }))
    } else {
      const row = el('div', 'answers')
      row.append(button(c.kind === 'plan' ? 'Review the plan' : 'Open in Board', 'primary', () => invoke('menu_open', { card: c.id })))
      main.append(row)
    }
    snoozeRow(main, key, async at => {
      snoozing = null
      await invoke('menu_snooze', { card: c.id, until: at.getTime() })
      data.snoozed = { ...(data.snoozed || {}), [c.id]: at.getTime() }
      finish(key, `Snoozed until ${until(at)}`)
    })
    errorLine(main, key)
    card.addEventListener('click', () => { sel = indexOf(key); paintSel() })
    card.addEventListener('dblclick', () => invoke('menu_open', { card: c.id }))
    return card
  }

  function threadCard(t) {
    const key = t.id
    const face = el('span', 'avatar'); face.setAttribute('aria-hidden', 'true'); face.append(svg(ICON.thread, 'glyph-in'))
    const { card, main, tools } = cardShell(key, face, t.title, [t.label || 'Waiting on you', t.project, ago(t.since || t.active)])
    textBlock(main, key, t.brief, t.title)
    tools.append(tool(ICON.clock, 'Snooze', () => { snoozing = snoozing === key ? null : key; render() }))
    if (snoozing === key) tools.classList.add('on')
    tools.firstChild.setAttribute('aria-expanded', String(snoozing === key))
    const act = async (args, message) => {
      busy.add(key); errors.delete(key); render()
      try {
        await invoke('menu_act', { id: t.id, text: null, until: null, ...args })
        drafts.delete(key)
        finish(key, message)
      } catch (e) {
        errors.set(key, String(e))
      }
      busy.delete(key)
      render()
    }
    if (t.canReply) replyBox(main, key, 'Reply in the thread', text => act({ kind: 'reply', text }, 'Sent'))
    const row = el('div', 'answers')
    const done = button('Mark done', 'quiet', () => act({ kind: 'done' }, 'Marked done'))
    done.disabled = busy.has(key)
    row.append(done)
    main.append(row)
    snoozeRow(main, key, at => { snoozing = null; act({ kind: 'snooze', until: at.toISOString() }, `Snoozed until ${until(at)}`) })
    errorLine(main, key)
    card.addEventListener('click', () => { sel = indexOf(key); paintSel() })
    return card
  }

  function nowRow(i) {
    const b = el('button', 'row')
    b.type = 'button'
    b.dataset.sel = `now:${i.id}`
    const who = i.who || 'You'
    const mid = el('span', 'main')
    const line = el('span', 'who')
    line.textContent = [who, i.project].filter(Boolean).join(' · ')
    const what = el('span', 'what', i.title)
    b.title = `${i.title}\n${who}${i.status === 'review' ? ', in review' : ', working on it'}`
    mid.append(what, line)
    const side = i.status === 'review' ? el('span', 'tag', 'Review') : el('span', 't', ago(i.at))
    b.append(avatar(who, i.status === 'review' ? 'review' : 'doing'), mid, side)
    b.addEventListener('click', () => invoke('menu_open', { card: i.id }))
    return b
  }

  // ---------- search and add ----------
  function searchView() {
    const frag = document.createDocumentFragment()
    const text = q.value.trim()
    const section = el('section', 'section')
    section.setAttribute('aria-label', 'Search')
    const hits = results?.q === text ? results.cards : null
    if (hits && hits.length) {
      section.append(el('h2', 'head', 'On the Board'))
      for (const h of hits.slice(0, 8)) {
        const b = el('button', 'row hit')
        b.type = 'button'
        b.dataset.sel = `hit:${h.id}`
        const g = el('span', 'glyph'); g.append(svg(ICON.card))
        const mid = el('span', 'main')
        mid.append(el('span', 'what', h.title), el('span', 'who', [h.project, h.finished ? 'Done' : label(h.status)].filter(Boolean).join(' · ')))
        b.title = h.title
        b.append(g, mid, el('span', 't', ''))
        b.addEventListener('click', () => invoke('menu_open', { card: h.id }))
        section.append(b)
      }
    } else if (hits) {
      section.append(el('p', 'head', 'No cards match'))
    } else if (data.reconnect) {
      section.append(el('p', 'head', 'Reconnect this Mac to search from here'))
    } else {
      section.append(el('p', 'head', 'Searching…'))
    }
    const add = el('button', 'row add')
    add.type = 'button'
    add.dataset.sel = 'add'
    const g = el('span', 'glyph'); g.append(svg(ICON.plus))
    const mid = el('span', 'main')
    mid.append(el('span', 'what', `Add “${text}”`), el('span', 'who', 'To the Board’s Inbox'))
    const k = el('kbd', '', '⌘↩')
    add.append(g, mid, k)
    add.classList.add('hit')
    add.addEventListener('click', addTask)
    section.append(add)
    frag.append(section)
    return frag
  }
  const label = s => ({ doing: 'Doing', 'in-review': 'In review', review: 'In review', todo: 'To do', inbox: 'Inbox', 'needs-you': 'Needs you', done: 'Done', blocked: 'Blocked' })[s] || ''

  function runSearch() {
    clearTimeout(searchTimer)
    const text = q.value.trim()
    if (!text) { results = null; return }
    if (data?.reconnect) return
    searchTimer = setTimeout(async () => {
      const id = ++searching
      try {
        const r = await invoke('menu_search', { q: text })
        if (id === searching) results = { q: text, cards: r?.cards || [] }
      } catch (e) {
        if (id === searching) results = { q: text, cards: [] }
      }
      if (id === searching && q.value.trim() === text) { sel = 0; render() }
    }, 160)
  }

  let adding = false
  async function addTask() {
    const text = q.value.trim()
    if (!text || adding) return
    adding = true
    try {
      await invoke('menu_add', { title: text })
      q.value = ''
      results = null
      sel = -1
      toast('Added to Inbox')
      render()
    } catch (e) {
      toast(String(e), 'error')
    }
    adding = false
  }

  // ---------- selection and keys ----------
  const selectable = () => [...body.querySelectorAll('[data-sel]')]
  function indexOf(key) { return selectable().findIndex(n => n.dataset.sel === key) }
  function paintSel() {
    const all = selectable()
    all.forEach((n, i) => n.classList.toggle('sel', i === sel))
    all[sel]?.scrollIntoView({ block: 'nearest' })
  }
  function move(d) {
    const n = selectable().length
    if (!n) return
    sel = sel < 0 ? (d > 0 ? 0 : n - 1) : (sel + d + n) % n
    paintSel()
  }
  function activate() {
    const node = selectable()[sel]
    if (!node) return false
    const key = node.dataset.sel
    if (key === 'add') addTask()
    else if (key.startsWith('hit:') || key.startsWith('now:')) node.click()
    else node.querySelector('textarea')?.focus() || node.querySelector('.btn.primary')?.focus()
    return true
  }

  q.addEventListener('input', () => { sel = q.value.trim() ? 0 : -1; runSearch(); render() })
  q.addEventListener('keydown', e => {
    if (e.isComposing) return
    if (e.key === 'Enter') {
      e.preventDefault()
      if (e.metaKey || !q.value.trim()) return addTask()
      if (!activate()) addTask()
    } else if (e.key === 'ArrowDown') { e.preventDefault(); move(1) }
    else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1) }
  })
  document.addEventListener('keydown', e => {
    const inField = e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLInputElement
    if (e.key === 'Escape') {
      e.preventDefault()
      if (snoozing) { snoozing = null; return render() }
      if (inField && e.target !== q) return e.target.blur()
      if (q.value) { q.value = ''; results = null; sel = -1; return render() }
      return invoke('menu_do', { action: 'hide' })
    }
    if (inField) return
    if (e.key === '/' || (e.key === 'f' && e.metaKey)) { e.preventDefault(); q.focus() }
    else if (e.key === 'ArrowDown') { e.preventDefault(); move(1) }
    else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1) }
    else if (e.key === 'Enter') { if (activate()) e.preventDefault() }
    else if (e.key === 'q' && e.metaKey) { e.preventDefault(); invoke('menu_do', { action: 'quit' }) }
    else if (e.key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey) { q.focus() }
  })

  // ---------- footer ----------
  function paintFooter() {
    const work = $('work')
    work.hidden = !(data?.paired && data.work)
    if (data?.work) {
      work.setAttribute('role', 'menuitemcheckbox')
      work.setAttribute('aria-checked', String(Boolean(data.work.on)))
      $('work-label').textContent = data.work.label || ''
    }
    const login = $('login')
    login.setAttribute('aria-checked', String(Boolean(data?.login)))
    const update = $('update')
    // Downloaded: restart into it. Found but not downloaded (auto-update off): download, then restart. Else check.
    const [label, act] = data?.update ? [`Restart to Update to ${data.update}`, 'restart']
      : data?.checking ? ['Checking for Updates…', 'none']
      : data?.latest ? [`Update to ${data.latest} and Restart`, 'install']
      : ['Check for Updates…', 'check']
    update.textContent = label
    update.dataset.do = act
    update.disabled = act === 'none'
  }
  $('foot').addEventListener('click', e => {
    const b = e.target.closest('[data-do]')
    if (!b) return
    const action = b.dataset.do
    if (action === 'open') return invoke('menu_open', {})
    if (action === 'login') { data.login = !data.login; paintFooter() }
    if (action === 'work' && data.work) { data.work.on = !data.work.on; paintFooter() }
    if (action === 'none') return
    if (action === 'check') { data.checking = true; paintFooter() }
    if (action === 'install') { data.checking = true; paintFooter(); toast('Downloading the update, Board restarts when it’s ready') }
    invoke('menu_do', { action })
  })

  // ---------- size ----------
  const fade = () => body.classList.toggle('more-below', body.scrollTop + body.clientHeight < body.scrollHeight - 2)
  body.addEventListener('scroll', fade, { passive: true })
  new ResizeObserver(fade).observe(body)
  let fitFrame = 0
  function fit() {
    cancelAnimationFrame(fitFrame)
    fitFrame = requestAnimationFrame(() => {
      const h = $('top').offsetHeight + body.scrollHeight + $('foot').offsetHeight
      invoke('menu_resize', { height: h }).catch(() => {})
      fade()
    })
  }

  window.boardMenu = {
    opened() { snoozing = null; errors.clear(); leaving = new Set(); if (q.value.trim()) runSearch(); load(); if (data?.paired !== false) q.focus() },
    changed() { if (!typing()) load() },
  }
  load()
})()
