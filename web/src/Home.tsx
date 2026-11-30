import { useEffect, useState } from 'react'
import { api, type Alert, type Overview } from './api'
import { go, useApp, useData } from './App'
import { dur, hms, LEVEL_RANK, signClass, wan, money } from './fmt'
import { AiButton } from './Assistant'

export function StatusBar({ ov }: { ov: Overview }) {
  const { now } = useApp()
  return (
    <div className="statusbar">
      <span className="lab">运行状态 · <span className="num">{hms(new Date(now).toISOString())}</span></span>
      {ov.agents.length === 0 && <span className="muted small">还没有 C 端：在「设置 → C 端」新建</span>}
      {ov.agents.map(a => {
        const down = !a.online
        const age = a.last_hb ? (now - Date.parse(a.last_hb)) / 1000 : null
        return (
          <button key={a.code} className={'sb' + (down ? ' bad' : '')} onClick={() => go('a', a.code)} title={a.name}>
            <span className={'dot' + (down ? ' bad' : a.stale ? ' warn' : '')} />
            <b className="num">{a.code}</b>
            {down ? (a.last_hb ? `断线 ${dur(age!)}` : '从未连接') : !a.bridge_ok ? '接口桥不可用' : a.stale ? '心跳延迟' : `${a.accounts} 户`}
          </button>
        )
      })}
      <span className="sb" title={ov.feed.last_error ?? ''}>
        <span className={'dot' + (!ov.feed.enabled ? ' off' : ov.feed.ok ? '' : ' bad')} />
        行情 · {!ov.feed.enabled ? '未配置扶摇' : ov.feed.ok ? `扶摇 ${ov.feed.last_ok ? Math.round((now - Date.parse(ov.feed.last_ok)) / 1000) + ' 秒前' : ''}` : ov.feed.fallback ? '通达信兜底' : `扶摇失败 ${ov.feed.fails} 次`}
      </span>
      <span className="sb" title={ov.custody.products ? `应到 ${ov.custody.due} 的估值表` : '还没有导入托管估值表：净值按系统自算'}>
        <span className={'dot' + (!ov.custody.products ? ' off' : ov.custody.behind ? ' warn' : '')} />
        托管 · {!ov.custody.products ? '自算' : `${ov.custody.latest?.slice(5) ?? '—'}${ov.custody.behind ? `（${ov.custody.behind} 只待到）` : ''}`}
      </span>

    </div>
  )
}

function Escalation({ a }: { a: Alert }) {
  const { now } = useApp()
  if (a.claimer) return <span>处理人：{a.claimer}</span>
  if (!a.escalate_due) return a.escalation > 0 ? <span className="esc">已升级（第 {a.escalation} 级）</span> : null
  const left = (Date.parse(a.escalate_due.at) - now) / 1000
  return <span className="esc">{left > 0 ? `${dur(left)}后升级给${a.escalate_due.to}` : `已到升级时间：${a.escalate_due.to}`}</span>
}

function objectRoute(a: Alert): [string, () => void] | null {
  if (a.object_kind === 'agent') return [a.object_ref, () => go('a', a.object_ref)]
  if (a.object_kind === 'product') return [a.object_ref, () => go('p', a.object_ref)]
  if (a.object_kind === 'client') return [a.object_ref, () => go('c', a.object_ref)]
  if (a.object_kind === 'security') return [a.object_ref, () => go('s', a.object_ref)]
  if (a.object_kind === 'decision') return [a.object_ref, () => go('d', a.object_ref)]
  return null
}

/** 预警里的预案卖出建议 → 交易预览请求（只有卖出，走降风险快道） */
export function planReq(a: Alert) {
  if (a.object_kind !== 'product' || !a.detail.suggestion?.some(x => x.qty > 0)) return null
  return { kind: '预案', instruction: `执行预案：${a.title}`, items: [{ product: a.object_ref, target: { kind: 'explicit' as const, orders: a.detail.suggestion.filter(x => x.qty > 0).map(x => ({ code: x.code, side: '卖出' as const, qty: x.qty })) } }] }
}

export function AlertItem({ a, kb }: { a: Alert; kb?: boolean }) {
  const { toast, refresh, me, openTrade } = useApp()
  const [open, setOpen] = useState(false)
  const obj = objectRoute(a)
  const d = a.detail.diag
  return (
    <li className={'item' + (kb ? ' kb' : '')} data-l={a.level}>
      <span className="stripe" />
      <div style={{ minWidth: 0 }}>
        <div className="t"><span className={'pill ' + a.level}>{a.level}</span><span className="cat">{a.category}</span>{a.title}</div>
        <div className="why">{a.detail.trigger}{a.detail.accounts ? `。下挂：${a.detail.accounts}` : ''}</div>
        <div className="meta"><span>触发 {hms(a.opened_at)}</span><Escalation a={a} /></div>
        {open && a.detail.suggestion && a.detail.suggestion.length > 0 && (
          <div className="diag"><div className="row"><b>预案建议</b><span>{a.detail.suggestion.map(x => `卖出 ${x.code} ${x.qty.toLocaleString()} 股（约 ${x.amount} 元）${x.short ? '，可用不足' : ''}`).join('；')}<div className="muted small">只是预览，不会自动下单；第 3 阶段可一次批准生成订单</div></span></div></div>
        )}
        {open && d && (
          <div className="diag">
            <div className="row"><b>发生了什么</b><span>{d.what}</span></div>
            <div className="row"><b>原因</b><span>{d.cause}</span></div>
            <div className="row"><b>建议</b><ol>{d.steps.map((s, i) => <li key={i}>{s}</li>)}</ol></div>
            <div className="muted small">规则：{d.rule}</div>
          </div>
        )}
      </div>
      <div className="acts">
        {d && <button className="btn sm" onClick={() => setOpen(!open)}>{open ? '收起诊断' : '诊断'}</button>}
        <AiButton feature="解释" body={{ alert_id: a.id }} label="解释" />
        {!a.claimed && me.role !== '只读' && (a.level === '紧急' || a.level === '需处理') && (
          <button className="btn sm" onClick={async () => { try { await api.post(`/alerts/${a.id}/claim`); toast('已认领，升级计时停止'); refresh() } catch (e) { toast((e as Error).message) } }}>认领</button>
        )}
        {(a.level === '关注' || a.level === '知会') && me.role !== '只读' && <button className="btn ghost sm" onClick={async () => {
          const reason = window.prompt?.('静默原因（必填）：静默 24 小时，到期后重新出现') ?? null
          if (!reason) { toast('请写明静默原因'); return }
          try { await api.post(`/alerts/${a.id}/mute`, { hours: 24, reason }); toast('已静默 24 小时'); refresh() } catch (e) { toast((e as Error).message) }
        }}>静默</button>}
        {me.role === '经理' && planReq(a) && <button className="btn sm danger" onClick={() => openTrade(planReq(a)!)}>执行预案</button>}
        <button className="btn ghost sm" onClick={() => go('alert', String(a.id))}>记录</button>
        {obj && <button className={'btn sm ' + (a.level === '紧急' ? 'danger' : 'primary')} onClick={obj[1]}>查看 {obj[0]}</button>}
      </div>
    </li>
  )
}

function Decisions() {
  const [ds] = useData<{ code: string; kind: string; instruction: string; status: string; created_at: string; by: string | null; reduces_risk: boolean; products: number; progress: { pct: string; open: number; filled: number; qty: number } }[]>('/decisions')
  const today = new Date().toLocaleDateString('zh-CN', { timeZone: 'Asia/Shanghai' })
  const list = (ds ?? []).filter(d => d.progress.open > 0 || new Date(d.created_at).toLocaleDateString('zh-CN', { timeZone: 'Asia/Shanghai' }) === today)
  if (!list.length) return null
  return (
    <section className="card">
      <div className="sec-h"><h2>今日决策与执行</h2><span className="sub">一行一个决策 · 完成率按成交股数</span></div>
      <div className="tw"><table>
        <thead><tr><th>决策</th><th>指令</th><th>委托</th><th className="r">完成率</th><th>状态</th></tr></thead>
        <tbody>{list.map(d => <tr key={d.code} className="click" onClick={() => go('d', d.code)}>
          <td className="num nw">{d.code}<div className="muted small">{hms(d.created_at)} · {d.by}</div></td>
          <td>{d.instruction}{d.reduces_risk && <span className="pill 关注" style={{ marginLeft: 6 }}>降风险</span>}</td>
          <td className="num">{d.products}</td>
          <td className="r num">{d.progress.pct}%<div className="muted small">{d.progress.open ? `${d.progress.open} 笔未完成` : '已完成'}</div></td>
          <td><span className={'pill ' + (d.status === '已批准' ? 'ok' : d.status === '待放行' ? '需处理' : '知会')}>{d.status}</span></td>
        </tr>)}</tbody></table></div>
    </section>
  )
}

export default function Home({ ov, selected }: { ov: Overview; selected: string }) {
  const [filter, setFilter] = useState('全部')
  const [kb, setKb] = useState(0)
  const alerts = ov.alerts
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement
      if (/INPUT|TEXTAREA|SELECT/.test(t.tagName)) return
      if (e.key === 'j') setKb(k => Math.min(k + 1, alerts.length - 1))
      if (e.key === 'k') setKb(k => Math.max(k - 1, 0))
      if (e.key === 'Enter' && alerts[kb]) { const o = objectRoute(alerts[kb]); o?.[1]() }
    }
    window.addEventListener('keydown', f)
    return () => window.removeEventListener('keydown', f)
  }, [alerts, kb])
  const n = { 紧急: alerts.filter(a => a.level === '紧急').length, 需处理: alerts.filter(a => a.level === '需处理').length }
  const chips = ['全部', '紧急', '需处理', ...ov.agents.map(a => a.code)]
  const rows = ov.products.filter(p => filter === '全部' || p.status === filter || p.agent?.code === filter)
  return (
    <>
      <StatusBar ov={ov} />
      <div className="digest">
        {ov.me.role}：<b>{alerts.length ? `${alerts.length} 件需要你看` : '没有需要你处理的事'}</b>
        {n.紧急 > 0 && <>，其中 <b className="up">{n.紧急} 件紧急</b></>}
        {n.需处理 > 0 && `、${n.需处理} 件今天要处理`}
        {alerts.length > 0 && `。${alerts.slice(0, 2).map(a => a.title).join('；')}`}
        {ov.all_open > alerts.length && <span className="muted">（全部打开的预警 {ov.all_open} 条，其余属于其他角色{ov.muted ? `或已静默 ${ov.muted} 条` : ''}）</span>}
      </div>
      <section className="card">
        <div className="sec-h"><h2>待办</h2><span className="sub">由规则产生，按严重程度排序 · <kbd>J</kbd> <kbd>K</kbd> 移动 <kbd>Enter</kbd> 打开</span></div>
        {alerts.length
          ? <ul className="feed">{[...alerts].sort((a, b) => LEVEL_RANK[a.level] - LEVEL_RANK[b.level]).map((a, i) => <AlertItem key={a.id} a={a} kb={i === kb} />)}</ul>
          : <div className="empty">没有需要你处理的事。所有 C 端、账户和行情的状态都在上面的运行状态条里。</div>}
      </section>
      <Decisions />
      <section className="card">
        <div className="sec-h"><h2>全部委托</h2><span className="sub">{ov.products.length} 份 · 资产合计 {wan(ov.total_asset)}（盘中估算）</span></div>
        <div className="filters">{chips.map(c => <button key={c} className={'chip' + (filter === c ? ' on' : '')} onClick={() => setFilter(c)}>{c}</button>)}</div>
        <div className="tw">
          <table>
            <thead><tr><th>委托</th><th>持有人</th><th>C 端</th><th className="r">资产（盘中）</th><th className="r">今日盈亏</th><th>守得怎么样</th><th>执行与连接</th><th>状态</th></tr></thead>
            <tbody>
              {rows.map(p => (
                <tr key={p.code} className={'click' + (selected === p.code ? ' sel' : '')} onClick={() => go('p', p.code)}>
                  <td className="nw"><b>{p.name}</b> <span className="muted num">{p.code}</span><div className="muted small">{p.kind} · {p.positions} 只持仓</div></td>
                  <td>{p.holder}</td>
                  <td className="nw">{p.agent ? <><span className={'dot' + (!p.agent.online ? ' bad' : p.agent.stale ? ' warn' : '')} /> <span className="num">{p.agent.code}</span></> : <span className="muted">未绑定</span>}
                    {p.data_state !== '实时' && <div><span className="pill stale">{p.data_state}</span></div>}</td>
                  <td className="r num nw">{money(p.asset)}{!p.priced && <div className="muted small">部分按成本价</div>}{p.custody && <div className="muted small">托管净值 {p.custody.nav}（{p.custody.date.slice(5)}）</div>}</td>
                  <td className={'r num nw ' + signClass(p.today_pnl)}>{Number(p.today_pnl) > 0 ? '+' : ''}{money(p.today_pnl)}</td>
                  <td className={p.keep.level === '正常' ? '' : 'nw'}>{p.keep.level !== '正常' && <span className={'pill ' + p.keep.level}>{p.keep.level}</span>} {p.keep.text}</td>
                  <td>{p.exec.text}</td>
                  <td><span className={'pill ' + p.status}>{p.status}</span></td>
                </tr>
              ))}
              {rows.length === 0 && <tr><td colSpan={8} className="empty">{ov.products.length ? '没有符合条件的委托' : '还没有产品：在「设置 → 产品」新建'}</td></tr>}
            </tbody>
          </table>
        </div>
      </section>
      <div className="foot"><span>盘中数字为估算；对外以托管估值为准</span><span>预警、诊断都由规则生成</span></div>
    </>
  )
}
