import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react'
import { api, ApiError, type Alert, type Me, type Overview } from './api'
import Home, { planReq } from './Home'
import { AgentPage, AlertPage, ProductPage, SecurityPage } from './Pages'
import { ClientPage } from './Contract'
import { DecisionPage, TradeModal, type TradeReq } from './Trade'
import { ReportDrawer, ReportsPage } from './Reports'
import { QueryPage } from './Query'
import Settings from './Settings'
import SearchBox from './SearchBox'
import { AiHeaderButton, AssistantPanel } from './Assistant'

// 路由用 location.hash：#p/P01、#a/TRD-01、#s/600519.SH、#c/C001、#alert/12、#settings/products
export type Route = { kind: 'p' | 'a' | 's' | 'c' | 'd' | 'r' | 'rp' | 'q' | 'plan' | 'alert' | 'settings' | 'ai' | ''; ref: string }
function parse(): Route {
  const h = decodeURIComponent(location.hash.replace(/^#/, ''))
  const i = h.indexOf('/')
  if (i < 0) return { kind: (h as Route['kind']) || '', ref: '' }
  return { kind: h.slice(0, i) as Route['kind'], ref: h.slice(i + 1) }
}
export function go(kind: Route['kind'], ref = '') {
  location.hash = kind ? `${kind}/${encodeURIComponent(ref)}` : ''
}

interface Ctx { me: Me; version: number; now: number; toast: (s: string) => void; refresh: () => void; openTrade: (r: TradeReq) => void }
export const AppCtx = createContext<Ctx>(null!)
export const useApp = () => useContext(AppCtx)

export function useData<T>(path: string | null): [T | null, string | null, () => void] {
  const { version } = useApp()
  const [data, setData] = useState<T | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [n, setN] = useState(0)
  useEffect(() => {
    if (!path) return
    let live = true
    api.get<T>(path).then(d => { if (live) { setData(d); setErr(null) } }).catch(e => live && setErr(e.message))
    return () => { live = false }
  }, [path, version, n])
  return [data, err, () => setN(x => x + 1)]
}

function Login({ onDone }: { onDone: () => void }) {
  const [u, setU] = useState('')
  const [p, setP] = useState('')
  const [err, setErr] = useState('')
  const [about, setAbout] = useState<{ license: string; source: string; version: string } | null>(null)
  useEffect(() => { api.get<{ license: string; source: string; version: string }>('/about').then(setAbout).catch(() => {}) }, [])
  return (
    <div className="login">
      <form className="card" onSubmit={async e => {
        e.preventDefault()
        try { await api.post('/login', { username: u, password: p }); onDone() } catch (x) { setErr((x as Error).message) }
      }}>
        <div className="brand login-brand"><Logo />私募多产品投资管理系统</div>
        <div className="brand-sub">看得见 · 守得住 · 做得到 · 算得准 · 说得清</div>
        <div className="form">
          <label className="wide">用户名<input id="login-user" value={u} onChange={e => setU(e.target.value)} autoComplete="username" autoFocus /></label>
          <label className="wide">密码<input id="login-pass" type="password" value={p} onChange={e => setP(e.target.value)} autoComplete="current-password" /></label>
        </div>
        {err && <div className="note-err small">{err}</div>}
        <button className="btn primary" type="submit">登录</button>
      </form>
      {about && <div className="login-foot muted small">以 {about.license} 协议开源 · <a href={about.source} target="_blank" rel="noreferrer">源代码</a> · v{about.version}</div>}
    </div>
  )
}

export default function App() {
  const [me, setMe] = useState<Me | null | undefined>(undefined)
  const [ov, setOv] = useState<Overview | null>(null)
  const [version, setVersion] = useState(0)
  const [now, setNow] = useState(Date.now())
  const [route, setRoute] = useState<Route>(parse())
  const [msg, setMsg] = useState<string | null>(null)
  const [trade, setTrade] = useState<TradeReq | null>(null)
  const timer = useRef<number>()

  const loadMe = () => api.get<Me>('/me').then(setMe).catch(() => setMe(null))
  useEffect(() => { loadMe() }, [])
  useEffect(() => {
    const f = () => setRoute(parse())
    window.addEventListener('hashchange', f)
    return () => window.removeEventListener('hashchange', f)
  }, [])
  useEffect(() => { const t = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(t) }, [])

  const refresh = useCallback(() => setVersion(v => v + 1), [])
  // 服务端推送「有变化」后合并刷新（800ms 内多次变化只刷新一次）；另每 5 秒兜底刷新
  useEffect(() => {
    if (!me) return
    const es = new EventSource('/api/events')
    es.addEventListener('changed', () => {
      window.clearTimeout(timer.current)
      timer.current = window.setTimeout(refresh, 800)
    })
    const t = setInterval(refresh, 5000)
    return () => { es.close(); clearInterval(t) }
  }, [me, refresh])
  useEffect(() => {
    if (!me) return
    api.get<Overview>('/overview').then(setOv).catch(e => { if (e instanceof ApiError && e.status === 401) setMe(null) })
  }, [me, version])

  const toast = useCallback((s: string) => { setMsg(s); window.setTimeout(() => setMsg(null), 2800) }, [])

  // 钉钉里的「一次批准预案」链接：#plan/预警号 → 打开这个预案的交易预览（只有经理能确认）
  useEffect(() => {
    if (!me || route.kind !== 'plan') return
    const id = route.ref
    api.get<Alert>(`/alerts/${id}`).then(a => {
      const r = planReq(a)
      go('alert', id)
      if (!r) { toast('这条预警没有预案的卖出建议'); return }
      if (a.status === '已关闭') { toast('这条预警已经关闭，问题已消失'); return }
      if (me.role !== '经理') { toast('只有经理可以批准交易，已打开预警记录'); return }
      setTrade(r)
    }).catch(e => toast((e as Error).message))
  }, [me, route, toast])

  if (me === undefined) return null
  if (me === null) return <Login onDone={loadMe} />

  const drawer = route.kind === 'p' ? <ProductPage code={route.ref} />
    : route.kind === 'a' ? <AgentPage code={route.ref} />
    : route.kind === 's' ? <SecurityPage code={route.ref} />
    : route.kind === 'c' ? <ClientPage code={route.ref} />
    : route.kind === 'd' ? <DecisionPage code={route.ref} />
    : route.kind === 'rp' ? <ReportDrawer id={route.ref} />
    : route.kind === 'alert' ? <AlertPage id={route.ref} />
    : route.kind === 'ai' ? <AssistantPanel /> : null

  return (
    <AppCtx.Provider value={{ me, version, now, toast, refresh, openTrade: setTrade }}>
      <header className="top">
        <a className="brand" onClick={() => go('')} title="私募多产品投资管理系统 · 看得见 守得住 做得到 算得准 说得清"><Logo /><span className="brand-cn">私募多产品投资管理系统</span></a>
        <SearchBox />
        <div className="user">
          <span>{me.display_name} · {me.role}</span>
          <AiHeaderButton />
          <button className="btn sm" onClick={() => go('r')}>报告</button>
          <button className="btn sm" onClick={() => go('settings', 'products')}>设置</button>
          <button className="btn sm" onClick={async () => { await api.post('/logout'); setMe(null) }}>退出</button>
        </div>
      </header>
      <div className={'shell' + (drawer ? ' split' : '')}>
        <main>{route.kind === 'settings' ? <Settings tab={route.ref || 'products'} /> : route.kind === 'r' || route.kind === 'rp' ? <ReportsPage selected={route.kind === 'rp' ? route.ref : ''} /> : route.kind === 'q' ? <QueryPage q={route.ref} /> : ov ? <Home ov={ov} selected={route.kind === 'p' ? route.ref : ''} /> : <div className="empty">加载中…</div>}</main>
        {drawer && <aside className="drawer">{drawer}</aside>}
      </div>
      {trade && <TradeModal req={trade} onClose={() => setTrade(null)} />}
      {msg && <div className="toast" role="status">{msg}</div>}
    </AppCtx.Provider>
  )
}

/** 标识：长短不同、向上倾斜的产品，在一条约定线之上（颜色随主题） */
function Logo() {
  return (
    <svg className="logo" viewBox="0 0 64 64" aria-hidden="true" fill="none" strokeLinecap="round">
      <path d="M23.52 24 L20.53 36 M37.01 14 L30.03 42 M45.02 26 L43.02 34" stroke="currentColor" strokeWidth={6} />
      <path d="M10 50 H54" stroke="var(--accent)" strokeWidth={3} />
    </svg>
  )
}
