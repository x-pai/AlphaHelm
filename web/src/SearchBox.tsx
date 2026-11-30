import { useEffect, useRef, useState } from 'react'
import { api } from './api'
import { go, useApp } from './App'
import { parseCommand } from './Trade'
import { api as api2 } from './api'
import { useAi } from './Assistant'
import { isQuery, QUERIES } from './Query'

// 输入框「找」：委托、C 端、证券；「谁持有 X」打开证券页。确定性搜索，不经过 AI。
interface Hit { kind: 'product' | 'agent' | 'security' | 'client'; ref: string; label: string; sub: string }

export default function SearchBox() {
  const { openTrade, toast, me } = useApp()
  const ai = useAi()
  const [q, setQ] = useState('')
  const [hits, setHits] = useState<Hit[]>([])
  const [open, setOpen] = useState(false)
  const [sel, setSel] = useState(0)
  const input = useRef<HTMLInputElement>(null)

  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); input.current?.focus() }
      else if (e.key === '/' && !/INPUT|TEXTAREA|SELECT/.test((e.target as HTMLElement).tagName)) { e.preventDefault(); input.current?.focus() }
      else if (e.key === 'Escape' && document.activeElement !== input.current && location.hash) go('')
    }
    window.addEventListener('keydown', f)
    return () => window.removeEventListener('keydown', f)
  }, [])

  useEffect(() => {
    const k = q.replace(/^谁持有\s*/, '').trim()
    if (!k) { setHits([]); return }
    const t = setTimeout(() => {
      api.get<Hit[]>(`/search?q=${encodeURIComponent(k)}`).then(h => {
        setHits(q.startsWith('谁持有') ? h.filter(x => x.kind === 'security') : h)
        setSel(0)
      }).catch(() => setHits([]))
    }, 150)
    return () => clearTimeout(t)
  }, [q])

  const pick = (h: Hit | undefined) => {
    if (!h) return
    go(h.kind === 'product' ? 'p' : h.kind === 'agent' ? 'a' : h.kind === 'client' ? 'c' : 's', h.ref)
    setQ(''); setOpen(false); input.current?.blur()
  }

  return (
    <div className="ask">
      <input ref={input} id="search" value={q} placeholder="找委托、客户、证券（代码、名称、拼音首字母）；查「越界」「执行不到位」「谁持有 证券」；做「减仓 P05 30%」" autoComplete="off"
        onChange={e => { setQ(e.target.value); setOpen(true) }} onFocus={() => setOpen(true)} onBlur={() => setTimeout(() => setOpen(false), 150)}
        onKeyDown={e => {
          if (e.key === 'Tab' && ai?.enabled && me.role === '经理' && q.trim() && !/^(调仓|减仓|卖出) /.test(q.trim())) {
            e.preventDefault()
            toast('助理翻译中…')
            api2.post<{ command: string | null; error?: string }>('/ai/command', { text: q }).then(r => { if (r.command) { setQ(r.command); toast(`助理翻译为「${r.command}」：检查无误后按 Enter 生成预览`) } else toast(r.error ?? '助理没能翻译') }).catch(x => toast((x as Error).message))
            return
          }
          if (e.key === 'ArrowDown') { e.preventDefault(); setSel(s => Math.min(s + 1, hits.length - 1)) }
          if (e.key === 'ArrowUp') { e.preventDefault(); setSel(s => Math.max(s - 1, 0)) }
          if (e.key === 'Enter') {
            e.preventDefault()
            if (/^(调仓|减仓|卖出) /.test(q.trim())) {
              if (me.role !== '经理') { toast('只有经理可以发起交易'); return }
              parseCommand(q).then(r => { if (typeof r === 'string') toast(r); else if (r) { openTrade(r); setQ(''); input.current?.blur() } else toast('指令格式：调仓 模型；减仓 委托或全部 比例；卖出 证券代码 委托或全部') }).catch(x => toast((x as Error).message))
              return
            }
            if (isQuery(q)) { go('q', q.trim()); setQ(''); input.current?.blur(); return }
            pick(hits[sel])
          }
          if (e.key === 'Escape') input.current?.blur()
        }} aria-label="搜索" />
      <kbd>⌘K</kbd>
      {open && q.trim() && (
        <div className="sug">
          {hits.map((h, i) => (
            <button key={h.kind + h.ref} className={i === sel ? 'sel' : ''} onMouseDown={e => { e.preventDefault(); pick(h) }}>
              <span>{h.label}</span><span className="kind">{h.sub}</span>
            </button>
          ))}
          {isQuery(q) && <button className="sel" onMouseDown={e => { e.preventDefault(); go('q', q.trim()); setQ('') }}><span>查：{q.trim()}</span><span className="kind">按 Enter</span></button>}
          {/^(调仓|减仓|卖出) /.test(q.trim()) && <div className="muted small" style={{ padding: 8 }}>按 Enter 生成预览（不会直接下单）。格式：调仓 模型；减仓 委托或全部 比例；卖出 证券代码 委托或全部</div>}
          {ai?.enabled && me.role === '经理' && !/^(调仓|减仓|卖出) /.test(q.trim()) && <div className="muted small" style={{ padding: '4px 8px' }}>按 Tab 把这句话交给助理翻译成指令（翻译后仍需你确认）</div>}
          {hits.length === 0 && !/^(调仓|减仓|卖出) /.test(q.trim()) && <div className="muted small" style={{ padding: 8 }}>没有匹配。可以按代码、名称或拼音首字母（如 zgyh）查找委托、客户、C 端和证券；也可以查：{QUERIES.join('、')}、「TRD-01 的账户」、「S1 的委托」。</div>}
        </div>
      )}
    </div>
  )
}
