// 第 3 阶段「做得到」：交易预览浮层（预览 → 改数量 / 排除 → 理由 → 确认码 → 确认）、决策页、委托页的订单。
import { useEffect, useState } from 'react'
import { api } from './api'
import { go, useApp, useData } from './App'
import { Head, Loading } from './Pages'
import { dt, hms, money } from './fmt'

export type Target =
  | { kind: 'reduce'; pct: string }
  | { kind: 'sell_code'; code: string }
  | { kind: 'weights'; weights: Record<string, string> }
  | { kind: 'explicit'; orders: { code: string; side: '买入' | '卖出'; qty: number }[] }
export interface TradeReq { kind: string; instruction: string; items: { product: string; target: Target }[] }

interface PvOrder { code: string; name: string | null; side: string; qty: number; price: string; amount: string; result: string; checks: { rule: string; result: string; text: string }[]; notes: string[] }
interface PvPlan { product: string; name: string | null; agent: { code: string; online: boolean } | null; warning: string | null; cash: string; cash_after: string; orders: PvOrder[]; skipped: { code: string; name: string | null; reason: string }[] }
interface Preview { preview_id: string; confirm_code: string; kind: string; instruction: string; reduces_risk: boolean; needs_release: boolean; orders: number; amount: string; approval: string; plans: PvPlan[] }

/** 价格去掉末尾的 0：101.6400 → 101.64 */
export const px = (p: string) => (p.includes('.') ? p.replace(/0+$/, '').replace(/\.$/, '') : p)

const resultPill = (r: string) => 'pill ' + (r === '禁止' ? '紧急' : r === '需放行' || r === '资料不全' ? '需处理' : r === '提示' ? '关注' : 'ok')
export const statusPill = (s: string) => 'pill ' + (s === '全部成交' ? 'ok' : ['被拒', '暂存'].includes(s) ? '紧急' : ['已撤', '部成已撤', '已作废', '已过期'].includes(s) ? '知会' : s === '待审批' ? '需处理' : '关注')

export function TradeModal({ req, onClose }: { req: TradeReq; onClose: () => void }) {
  const { toast, refresh } = useApp()
  const [pv, setPv] = useState<Preview | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [qty, setQty] = useState<Record<string, number>>({})
  const [exclude, setExclude] = useState<string[]>([])
  const [reason, setReason] = useState('')
  const [exit, setExit] = useState('')
  const [code, setCode] = useState('')
  const [busy, setBusy] = useState(false)
  const key = (p: string, o: PvOrder) => `${p}|${o.code}|${o.side}`
  useEffect(() => {
    api.post<Preview>('/trade/preview', req).then(p => { setPv(p); setReason(`${req.instruction}${p.reduces_risk ? '：降低风险' : ''}`) }).catch(e => setErr((e as Error).message))
  }, [req])
  const confirm = async () => {
    if (!pv) return
    const edits: Record<string, { code: string; side: string; qty: number }[]> = {}
    for (const p of pv.plans) {
      if (p.orders.some(o => qty[key(p.product, o)] !== undefined && qty[key(p.product, o)] !== o.qty)) {
        edits[p.product] = p.orders.map(o => ({ code: o.code, side: o.side, qty: qty[key(p.product, o)] ?? o.qty }))
      }
    }
    setBusy(true)
    try {
      const r = await api.post<{ decision: string; status: string }>('/trade/confirm', { preview_id: pv.preview_id, confirm_code: code, reason, exit_condition: exit, exclude, edits })
      toast(r.status === '已批准' ? `决策 ${r.decision} 已确认，订单下发中` : `决策 ${r.decision} 等风控放行`)
      refresh(); onClose(); go('d', r.decision)
    } catch (e) { toast((e as Error).message) } finally { setBusy(false) }
  }
  return (
    <div className="modal" role="dialog" aria-modal="true">
      <div className="modal-box">
        <div className="dh"><div style={{ minWidth: 0 }}><div className="k">交易预览 · {req.kind}</div><h3>{req.instruction}</h3>
          {pv && <div className="muted small">{pv.plans.length} 份委托 · {pv.orders} 笔订单 · 约 {money(pv.amount)} 元 · {pv.approval}</div>}</div>
          <button className="btn x" onClick={onClose} aria-label="关闭">✕</button></div>
        {!pv ? <div className="empty">{err ?? '编译中…'}</div> : <>
          <div className="modal-body">
            {pv.plans.map(p => {
              const off = exclude.includes(p.product)
              return (
                <div key={p.product} className={'dsec' + (off ? ' struck' : '')}>
                  <h4><label style={{ display: 'inline-flex', gap: 6, alignItems: 'center' }}><input type="checkbox" checked={!off} onChange={e => setExclude(e.target.checked ? exclude.filter(x => x !== p.product) : [...exclude, p.product])} />
                    <b style={{ color: 'var(--ink)' }}>{p.name} {p.product}</b></label>
                    <span className="muted">{p.agent?.code ?? '未绑定 C 端'} · 现金 {money(p.cash)} → {money(p.cash_after)}</span>
                    {p.warning && <span className="note-err">{p.warning}</span>}</h4>
                  {p.orders.length ? <div className="tw"><table className="fit">
                    <thead><tr><th>方向</th><th>证券</th><th className="r">数量</th><th className="r">限价</th><th className="r">金额</th><th>检查</th></tr></thead>
                    <tbody>{p.orders.map(o => (
                      <tr key={key(p.product, o)}>
                        <td className={o.side === '买入' ? 'up' : 'down'}>{o.side}</td>
                        <td className="nw">{o.name ?? o.code} <span className="muted num">{o.code}</span>{o.notes.map((n, i) => <div key={i} className="muted small">{n}</div>)}</td>
                        <td className="r"><input className="qty" value={qty[key(p.product, o)] ?? o.qty} inputMode="numeric" onChange={e => setQty({ ...qty, [key(p.product, o)]: Number(e.target.value.replace(/\D/g, '')) })} /></td>
                        <td className="r num">{o.price}</td><td className="r num">{money(o.amount)}</td>
                        <td><span className={resultPill(o.result)} title={o.checks.map(c => `${c.rule}：${c.result} ${c.text}`).join('\n')}>{o.result}</span></td>
                      </tr>))}</tbody></table></div> : <div className="muted">没有订单。</div>}
                  {p.skipped.length > 0 && <div className="small muted" style={{ marginTop: 4 }}>未下单：{p.skipped.map(s => `${s.name ?? s.code}（${s.reason}）`).join('；')}</div>}
                </div>
              )
            })}
          </div>
          <div className="modal-foot">
            <div className="form">
              <label className="wide">决策理由（写入投资决策）<input id="tr-reason" value={reason} onChange={e => setReason(e.target.value)} /></label>
              <label>退出条件（可空）<input value={exit} onChange={e => setExit(e.target.value)} placeholder="如 跌破 20 日线止损" /></label>
              <label>确认码：输入 <b className="num" style={{ color: 'var(--ink)' }}>{pv.confirm_code}</b><input id="tr-code" value={code} onChange={e => setCode(e.target.value)} inputMode="numeric" autoComplete="off" /></label>
              <div className="wide row-acts">
                <button className={'btn ' + (pv.reduces_risk ? 'danger' : 'primary')} disabled={busy || code !== pv.confirm_code || !reason.trim() || pv.orders === 0} onClick={confirm}>确认{pv.reduces_risk ? '（降风险，立即下发）' : ''}</button>
                <button className="btn" onClick={onClose}>取消</button>
                <span className="muted small">改了数量会重新检查；下单后还要交易员在通达信里逐笔确认</span>
              </div>
            </div>
          </div>
        </>}
      </div>
    </div>
  )
}

// ---------- 决策页 ----------

export type OrderRowT = OrderRow
interface OrderRow { id: number; product: string; code: string; name: string | null; side: string; side_label: string; qty: number; price: string; filled: number; status: string; result: string; wtbh: string | null; ack_msg: string | null; dispatched_at: string | null; notes: string[]; decision?: string }
interface DecisionDetail {
  decision: { code: string; kind: string; instruction: string; reason: string; exit_condition: string; reduces_risk: boolean; needs_release: boolean; status: string; created_at: string; by: string | null; released_at: string | null; reviewed_at: string | null; review_note: string | null; closed_note?: string | null }
  progress: { qty: number; filled: number; pct: string; open: number }
  by_product: { product: string; progress: { qty: number; filled: number; pct: string; open: number } }[]
  blocks: { code: string; name: string | null; side: string; total: number; rule: string }[]
  orders: OrderRow[]
  events: { at: string; order_id: number | null; action: string; note: string; by: string | null }[]
}

export function OrderActions({ o, onDone }: { o: OrderRow; onDone: () => void }) {
  const { toast, me, refresh } = useApp()
  const can = me.role === '经理' || me.role === '交易员'
  if (!can) return null
  const act = async (path: string, body: object, ok: string) => { try { const r = await api.post<{ result?: string }>(path, body); toast(r.result ?? ok); onDone(); refresh() } catch (e) { toast((e as Error).message) } }
  return <span className="row-acts">
    {o.status === '暂存' && <button className="btn sm primary" onClick={() => act(`/orders/${o.id}/redispatch`, {}, '已重新下发')}>重新下发</button>}
    {['待审批', '待下发', '暂存', '已报', '部分成交'].includes(o.status) && <button className="btn sm" onClick={() => act(`/orders/${o.id}/cancel`, { note: '人工撤销' }, '已处理')}>{['已报', '部分成交'].includes(o.status) ? '撤单' : '作废'}</button>}
    {o.status === '被拒' && <button className="btn sm" onClick={() => act(`/orders/${o.id}/cancel`, { note: '确认被拒' }, '已作废')}>作废</button>}
  </span>
}

export function DecisionPage({ code }: { code: string }) {
  const { me, toast, refresh } = useApp()
  const [d, err, reload] = useData<DecisionDetail>(`/decisions/${encodeURIComponent(code)}`)
  const [note, setNote] = useState('')
  if (!d) return <><Head kind="决策" title={code} /><Loading err={err} /></>
  const x = d.decision
  const post = async (path: string, ok: string) => { try { await api.post(path, { note }); toast(ok); setNote(''); reload(); refresh() } catch (e) { toast((e as Error).message) } }
  return (
    <>
      <Head kind={`投资决策 · ${x.kind}`} title={<>{x.instruction} <span className="muted num small">{x.code}</span></>} sub={<>{x.by} · {dt(x.created_at)} · <span className={'pill ' + (x.status === '已批准' ? 'ok' : x.status === '待放行' ? '需处理' : '知会')}>{x.status}</span>{x.status === '已结束' && x.closed_note && ` · ${x.closed_note}`}{x.reduces_risk && ' · 降风险快道'}</>} />
      <div className="verdict">
        <div><div className="lab">完成率</div><div className="val num">{d.progress.pct}%</div><div className="muted small">成交 {d.progress.filled.toLocaleString()} / {d.progress.qty.toLocaleString()} 股 · {d.progress.open} 笔未完成</div></div>
        <div><div className="lab">各委托</div><div className="val small">{d.by_product.map(p => <div key={p.product}><a onClick={() => go('p', p.product)}>{p.product}</a> {p.progress.pct}%</div>)}</div></div>
        <div><div className="lab">审批</div><div className="val small">{x.reduces_risk ? (x.reviewed_at ? `风控已复核：${x.review_note}` : '等风控事后复核') : x.needs_release ? (x.released_at ? `风控 ${hms(x.released_at)} 放行` : '等风控放行') : '经理确认'}</div></div>
      </div>
      <div className="dsec"><h4>理由</h4><div>{x.reason}</div>{x.exit_condition && <div className="muted small">退出条件：{x.exit_condition}</div>}
        {me.role === '风控' && ((x.status === '待放行') || (x.reduces_risk && !x.reviewed_at)) && <div className="form" style={{ marginTop: 8 }}>
          <label className="wide">{x.status === '待放行' ? '放行理由' : '复核意见'}<input id="dc-note" value={note} onChange={e => setNote(e.target.value)} /></label>
          <div className="wide row-acts">{x.status === '待放行' && <button className="btn primary" onClick={() => post(`/decisions/${code}/release`, '已放行，订单下发中')}>放行</button>}
            {x.reduces_risk && !x.reviewed_at && <button className="btn primary" onClick={() => post(`/decisions/${code}/review`, '已复核')}>复核</button>}</div>
        </div>}
      </div>
      <div className="dsec"><h4>订单 <span className="right row-acts">{(me.role === '经理' || me.role === '交易员') && d.progress.open > 0 && <button className="btn sm" onClick={() => post(`/decisions/${code}/cancel`, '已撤销未完成的订单')}>撤销未完成</button>}
        {me.role === '经理' && x.status === '已批准' && d.progress.filled < d.progress.qty && <button className="btn sm" onClick={() => { const n = window.prompt?.('结束这个决策：写明没执行部分的原因（如 涨停买不进，放弃）'); if (n) { setNote(n); void api.post(`/decisions/${code}/close`, { note: n }).then(() => { toast('已结束'); reload(); refresh() }).catch(e => toast((e as Error).message)) } }}>结束决策</button>}</span></h4>
        <div className="tw"><table className="fit">
          <thead><tr><th>委托</th><th>订单</th><th className="r">成交 / 数量</th><th>状态</th><th></th></tr></thead>
          <tbody>{d.orders.map(o => <tr key={o.id}>
            <td className="num"><a onClick={() => go('p', o.product)}>{o.product}</a></td>
            <td><span className={o.side === 'buy' ? 'up' : 'down'}>{o.side_label}</span> {o.name ?? o.code} @ {px(o.price)}{o.wtbh && <span className="muted small"> · 委托号 {o.wtbh}</span>}{o.ack_msg && o.status === '被拒' && <div className="note-err small">{o.ack_msg}</div>}</td>
            <td className="r num">{o.filled.toLocaleString()} / {o.qty.toLocaleString()}</td>
            <td><span className={statusPill(o.status)}>{o.status}</span></td>
            <td><OrderActions o={o} onDone={reload} /></td>
          </tr>)}</tbody></table></div>
      </div>
      <Retro code={code} />
      <div className="dsec"><h4>母单（分配规则下单前锁定）</h4>
        <ul className="tl">{d.blocks.map((b, i) => <li key={i}><span className="when">{b.side} {b.total.toLocaleString()} 股</span><span>{b.name ?? b.code} <span className="muted small">{b.rule}</span></span></li>)}</ul>
      </div>
      <div className="dsec"><h4>过程</h4>
        <ul className="tl">{d.events.map((e, i) => <li key={i}><span className="when num">{hms(e.at)}</span><span><b>{e.action}</b>{e.order_id ? <span className="muted"> #{e.order_id}</span> : ''} {e.note} <span className="muted">{e.by ?? ''}</span></span></li>)}</ul>
      </div>
    </>
  )
}

// ---------- 委托页：交易入口与订单 ----------

export function ProductTrade({ code, holdings, orders, reload }: { code: string; holdings: { code: string; name: string | null; can_use: number }[]; orders: OrderRow[]; reload: () => void }) {
  const { me, openTrade, toast } = useApp()
  const [pct, setPct] = useState('10')
  const [sell, setSell] = useState('')
  const [attr, setAttr] = useState({ code: '', qty: '', reason: '' })
  const [showAttr, setShowAttr] = useState(false)
  const pm = me.role === '经理'
  return (
    <div className="dsec"><h4>交易与订单
      {pm && <span className="right row-acts">
        <input className="qty" value={pct} onChange={e => setPct(e.target.value)} inputMode="decimal" style={{ width: 44 }} />%
        <button className="btn sm" onClick={() => openTrade({ kind: '减仓', instruction: `减仓 ${code} ${pct}%`, items: [{ product: code, target: { kind: 'reduce', pct } }] })}>减仓</button>
        <select value={sell} onChange={e => setSell(e.target.value)} style={{ maxWidth: 140 }}><option value="">卖出…</option>{holdings.filter(h => h.can_use > 0).map(h => <option key={h.code} value={h.code}>{h.name ?? h.code}</option>)}</select>
        <button className="btn sm" disabled={!sell} onClick={() => openTrade({ kind: '卖出', instruction: `卖出 ${sell} ${code}`, items: [{ product: code, target: { kind: 'sell_code', code: sell } }] })}>卖出</button>
        <button className="btn sm ghost" onClick={() => setShowAttr(!showAttr)}>补录手工交易</button>
      </span>}</h4>
      {showAttr && <div className="form" style={{ marginBottom: 8 }}>
        <label>证券<input value={attr.code} onChange={e => setAttr({ ...attr, code: e.target.value.trim().toUpperCase() })} placeholder="600519.SH" /></label>
        <label>数量（买入为正、卖出为负）<input value={attr.qty} onChange={e => setAttr({ ...attr, qty: e.target.value })} inputMode="numeric" /></label>
        <label className="wide">理由（谁、为什么没走系统）<input value={attr.reason} onChange={e => setAttr({ ...attr, reason: e.target.value })} /></label>
        <div className="wide"><button className="btn" onClick={async () => { try { await api.post(`/products/${code}/attribute`, { code: attr.code, qty: Number(attr.qty), reason: attr.reason }); toast('已补录'); setShowAttr(false); reload() } catch (e) { toast((e as Error).message) } }}>补录</button></div>
      </div>}
      {orders.length ? <div className="tw"><table className="fit">
        <thead><tr><th>决策</th><th>订单</th><th className="r">成交 / 数量</th><th>状态</th><th></th></tr></thead>
        <tbody>{orders.map(o => <tr key={o.id}>
          <td className="num"><a onClick={() => go('d', o.decision ?? '')}>{o.decision}</a></td>
          <td><span className={o.side === 'buy' ? 'up' : 'down'}>{o.side_label}</span> {o.name ?? o.code} @ {px(o.price)}</td>
          <td className="r num">{o.filled.toLocaleString()} / {o.qty.toLocaleString()}</td>
          <td><span className={statusPill(o.status)}>{o.status}</span></td>
          <td><OrderActions o={o} onDone={reload} /></td></tr>)}</tbody></table></div>
        : <div className="muted">最近没有系统订单。</div>}
    </div>
  )
}

/** 输入框指令：调仓 [模型]；减仓 [委托|全部] [比例]；卖出 [证券] [委托|全部]。确定性解析，不经过 AI。 */
export async function parseCommand(q: string): Promise<TradeReq | string | null> {
  const t = q.trim().replace(/\s+/g, ' ')
  const m0 = t.match(/^调仓 (\S+)$/)
  if (m0) {
    const ms = await api.get<{ code: string; weights: { code: string; weight: string }[]; followers: { product: string }[] }[]>('/models')
    const m = ms.find(x => x.code === m0[1].toUpperCase())
    if (!m) return `没有模型 ${m0[1]}`
    if (!m.followers.length) return `没有委托跟随模型 ${m.code}`
    const w = Object.fromEntries(m.weights.map(x => [x.code, x.weight]))
    return { kind: '模型调仓', instruction: t, items: m.followers.map(p => ({ product: p.product, target: { kind: 'weights', weights: w } })) }
  }
  const m1 = t.match(/^减仓 (\S+) (\d+(?:\.\d+)?)%?$/)
  const m2 = t.match(/^卖出 (\S+) (\S+)$/)
  if (!m1 && !m2) return null
  const ov = await api.get<{ products: { code: string; name: string; status_text: string }[] }>('/overview')
  const live = ov.products.filter(p => p.status_text === '存续')
  if (m1) {
    const [, who, pct] = m1
    const ps = who === '全部' ? live : live.filter(p => p.code === who.toUpperCase() || p.name.includes(who))
    if (!ps.length) return `没有找到委托「${who}」`
    return { kind: '减仓', instruction: t, items: ps.map(p => ({ product: p.code, target: { kind: 'reduce', pct } })) }
  }
  const [, sec, who] = m2!
  const code = sec.toUpperCase()
  if (!/^\d{6}\.(SH|SZ|BJ)$/.test(code)) return '证券请写完整代码，如 600519.SH'
  let ps = who === '全部' ? live : live.filter(p => p.code === who.toUpperCase() || p.name.includes(who))
  if (who === '全部') {
    const s = await api.get<{ holders: { product: string }[] }>(`/securities/${code}`)
    ps = ps.filter(p => s.holders.some(h => h.product === p.code))
  }
  if (!ps.length) return `没有委托持有 ${code}`
  return { kind: '卖出', instruction: t, items: ps.map(p => ({ product: p.code, target: { kind: 'sell_code', code } })) }
}

// ---------- 复盘：判断与落地分开看 ----------

interface RetroData {
  due: string | null
  judgement: { code: string; name: string | null; side: string; price_then: string | null; price_now: string | null; change_pct: string | null; right: boolean | null }[]
  execution: { qty: number; filled: number; pct: string; slippage: { code: string; filled_price: string; price_then: string; slippage_bp: string }[] }
  reviews: { verdict: string; lesson: string; by: string | null; at: string }[]
}

function Retro({ code }: { code: string }) {
  const { me, toast, refresh } = useApp()
  const [d, , reload] = useData<RetroData>(`/decisions/${encodeURIComponent(code)}/retro`)
  const [f, setF] = useState({ verdict: '待定', lesson: '' })
  if (!d) return null
  return (
    <div className="dsec"><h4>复盘 <span className="muted">{d.due ? `复盘日 ${d.due}` : ''}</span></h4>
      <div className="small muted" style={{ marginBottom: 4 }}>判断：决策时价格到现在的变化（买入的涨了、卖出的跌了算对）</div>
      <div className="tw"><table className="fit"><thead><tr><th>证券</th><th>方向</th><th className="r">决策时</th><th className="r">现在</th><th className="r">变化</th><th>判断</th></tr></thead>
        <tbody>{d.judgement.map(j => <tr key={j.code}><td>{j.name ?? j.code}</td><td>{j.side}</td><td className="r num">{j.price_then ? px(j.price_then) : '—'}</td><td className="r num">{j.price_now ? px(j.price_now) : '—'}</td>
          <td className={'r num ' + (Number(j.change_pct ?? 0) > 0 ? 'up' : Number(j.change_pct ?? 0) < 0 ? 'down' : '')}>{j.change_pct != null ? `${j.change_pct}%` : '—'}</td><td>{j.right == null ? '—' : j.right ? <span className="pill ok">对</span> : <span className="pill 需处理">错</span>}</td></tr>)}</tbody></table></div>
      <div className="small" style={{ marginTop: 6 }}>落地：完成 {d.execution.pct}%（{d.execution.filled.toLocaleString()} / {d.execution.qty.toLocaleString()} 股）{d.execution.slippage.length > 0 && ` · 滑点 ${d.execution.slippage.map(x => `${x.code} ${x.slippage_bp} bp`).join('、')}`}</div>
      {d.reviews.map((r, i) => <div key={i} className="small" style={{ marginTop: 6 }}><span className={'pill ' + (r.verdict === '对' ? 'ok' : r.verdict === '错' ? '需处理' : '关注')}>{r.verdict}</span> {r.lesson} <span className="muted">— {r.by} {hms(r.at)}</span></div>)}
      {me.role === '经理' && <div className="form" style={{ marginTop: 8 }}>
        <label>结论<select value={f.verdict} onChange={e => setF({ ...f, verdict: e.target.value })}><option>对</option><option>错</option><option>待定</option></select></label>
        <label className="wide">教训或说明（判断错了还是落地有问题）<input value={f.lesson} onChange={e => setF({ ...f, lesson: e.target.value })} /></label>
        <div className="wide"><button className="btn" onClick={async () => { try { await api.post(`/decisions/${code}/retro`, f); toast('已记录复盘'); setF({ verdict: '待定', lesson: '' }); reload(); refresh() } catch (e) { toast((e as Error).message) } }}>记录复盘</button></div>
      </div>}
    </div>
  )
}
