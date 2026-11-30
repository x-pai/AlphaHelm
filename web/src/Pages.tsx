import { useState, type ReactNode } from 'react'
import { api, type Alert } from './api'
import { go, useApp, useData } from './App'
import { AlertItem, planReq } from './Home'
import { ContractSection } from './Contract'
import { ProductTrade } from './Trade'
import { AccountSection } from './Account'
import { dt, dur, hms, money, pct, signClass } from './fmt'

export function Head({ kind, title, sub }: { kind: string; title: ReactNode; sub?: ReactNode }) {
  return (
    <div className="dh">
      <div style={{ minWidth: 0 }}><div className="k">{kind}</div><h3>{title}</h3>{sub && <div className="muted small">{sub}</div>}</div>
      <button className="btn x" onClick={() => go('')} aria-label="关闭">✕</button>
    </div>
  )
}

export const Loading = ({ err }: { err: string | null }) => <div className="empty">{err ?? '加载中…'}</div>

// ---------- 委托（产品） ----------

interface ProductDetail {
  summary: { code: string; name: string; data_state: string; asset: string; cash: string; market_value: string; today_pnl: string; nav_est: string | null; last_report: string | null; open_orders: number; status: string; priced: boolean }
  product: { code: string; name: string; kind: string; holder: string; custodian: string | null; account: string; units: string | null; status: string; risk_level: string | null }
  agent: { code: string; name: string } | null
  handle_ok: boolean | null; account_error: string | null
  holdings: { code: string; name: string | null; industry: string | null; is_st: boolean; qty: number; can_use: number; cost: string; price: string; change_pct: string | null; price_source: string; market_value: string; pnl: string; weight: string }[]
  orders: { wtbh: string; code: string; name: string | null; side: string; status: string; price: string; volume: number; filled_vol: number; filled_price: string; time: string; open: boolean }[]
  eod: { date: string; at: string; asset: string | null; cash: string | null; positions: number }[]
  snapshots_today: number
  trade_orders: import('./Trade').OrderRowT[]
  asset: { Asset: string; Balance: string; Cash: string } | null
  alerts: Alert[]
}

// 委托状态（文档：query_stock_orders 的 Status）
const ORDER_STATUS: Record<string, string> = { '0': '无效单', '1': '未成交', '2': '部分成交', '3': '全部成交', '4': '部成部撤', '5': '全部撤单' }

export function ProductPage({ code }: { code: string }) {
  const { me } = useApp()
  const [d, err, reload] = useData<ProductDetail>(`/products/${encodeURIComponent(code)}`)
  if (!d) return <><Head kind="委托" title={code} /><Loading err={err} /></>
  const s = d.summary
  const canEdit = me.role === '经理' || me.role === '运营'
  return (
    <>
      <Head kind={`委托 · ${d.product.kind}产品`} title={<>{d.product.name} <span className="muted num small">{d.product.code}</span></>}
        sub={<>{d.product.holder} · 资金账户 <span className="num">{d.product.account}</span> · {d.agent ? <a onClick={() => go('a', d.agent!.code)}>{d.agent.code} {d.agent.name}</a> : '未绑定 C 端'}</>} />
      <div className="verdict">
        <div><div className="lab">资产（盘中）</div><div className="val num">{money(s.asset)}</div><div className="muted small">现金 {money(s.cash)} + 市值 {money(s.market_value)}{s.nav_est && ` · 单位净值约 ${s.nav_est}`}</div></div>
        <div><div className="lab">今日盈亏（估算）</div><div className={'val num ' + signClass(s.today_pnl)}>{Number(s.today_pnl) > 0 ? '+' : ''}{money(s.today_pnl)}</div><div className="muted small">{s.priced ? '按最新行情' : '部分持仓没有行情，按成本价'}</div></div>
        <div><div className="lab">数据</div><div className="val"><span className={'pill ' + (s.data_state === '实时' ? 'ok' : 'stale')}>{s.data_state}</span></div><div className="muted small">最后上报 {hms(s.last_report)}{d.account_error && ` · ${d.account_error}`}</div></div>
        <div><div className="lab">券商资产</div><div className="val num">{d.asset ? money(d.asset.Asset) : '—'}</div><div className="muted small">券商口径（Asset），今日变化留痕 {d.snapshots_today} 次</div></div>
      </div>
      <AccountSection code={d.product.code} />
      <ContractSection code={d.product.code} />
      <div className="dsec"><h4>持仓 <span className="right">{d.holdings.length} 只 · 市值 {money(s.market_value)}</span></h4>
        <div className="tw"><table>
          <thead><tr><th>证券</th><th>行业</th><th className="r">持仓</th><th className="r">可用</th><th className="r">成本</th><th className="r">现价</th><th className="r">今日</th><th className="r">市值</th><th className="r">浮动盈亏</th><th className="r">权重</th></tr></thead>
          <tbody>{d.holdings.map(h => (
            <tr key={h.code} className="click" onClick={() => go('s', h.code)}>
              <td className="nw">{h.name ?? '—'} <span className="muted num">{h.code}</span>{h.is_st && <> <span className="pill 紧急">ST</span></>}</td>
              <td className="nw">{h.industry ?? '—'}</td>
              <td className="r num">{h.qty.toLocaleString()}</td><td className="r num">{h.can_use.toLocaleString()}</td>
              <td className="r num">{money(h.cost, 3)}</td><td className="r num" title={`来源：${h.price_source}`}>{money(h.price)}</td>
              <td className={'r num ' + signClass(h.change_pct)}>{pct(h.change_pct)}</td>
              <td className="r num nw">{money(h.market_value)}</td><td className={'r num nw ' + signClass(h.pnl)}>{money(h.pnl)}</td><td className="r num">{h.weight}%</td>
            </tr>))}
            {d.holdings.length === 0 && <tr><td colSpan={10} className="empty">没有持仓</td></tr>}
          </tbody></table></div>
        <div className="muted small" style={{ marginTop: 6 }}>持仓、成本、可用以券商（通达信）为准；市值 = 现价 × 持仓，浮动盈亏 = (现价 − 成本) × 持仓。</div>
      </div>
      <ProductTrade code={d.product.code} holdings={d.holdings} orders={d.trade_orders} reload={reload} />
      <div className="dsec"><h4>当日委托（券商） <span className="right">{s.open_orders} 笔未完成</span></h4>
        {d.orders.length ? <div className="tw"><table>
          <thead><tr><th>委托号</th><th>证券</th><th className="r">成交 / 委托</th><th className="r">委托价</th><th className="r">成交价</th><th>状态</th><th>时间</th></tr></thead>
          <tbody>{d.orders.map(o => <tr key={o.wtbh}><td className="num">{o.wtbh}</td><td className={'nw ' + (o.side === '买入' ? 'up' : 'down')}>{o.side} {o.name ?? o.code}</td><td className="r num">{o.filled_vol.toLocaleString()} / {o.volume.toLocaleString()}</td><td className="r num">{money(o.price, 3)}</td><td className="r num">{Number(o.filled_price) ? money(o.filled_price, 3) : '—'}</td><td><span className={'pill ' + (o.open ? '需处理' : 'ok')}>{ORDER_STATUS[o.status] ?? o.status}</span></td><td className="num">{o.time}</td></tr>)}</tbody>
        </table></div> : <div className="muted">今天没有委托。</div>}
        <div className="muted small" style={{ marginTop: 6 }}>委托状态按券商返回显示。实测委托的成交量可能滞后，成交以持仓和现金为准。</div>
      </div>
      <div className="dsec"><h4>日终快照 <span className="right muted small">每个交易日 15:10 后存一份</span></h4>
        {d.eod.length ? <div className="tw"><table>
          <thead><tr><th>日期</th><th className="r">券商资产</th><th className="r">现金</th><th className="r">持仓只数</th><th>数据时间</th></tr></thead>
          <tbody>{d.eod.map(e => <tr key={e.date}><td className="num">{e.date}</td><td className="r num">{money(e.asset)}</td><td className="r num">{money(e.cash)}</td><td className="r num">{e.positions}</td><td className="num">{dt(e.at)}</td></tr>)}</tbody>
        </table></div> : <div className="muted">还没有日终快照。</div>}
      </div>
      <div className="dsec"><h4>相关预警</h4>
        {d.alerts.length ? <ul className="tl">{d.alerts.map(a => <li key={a.id}><span className="when num">{dt(a.opened_at)}</span><span><span className={'pill ' + a.level}>{a.level}</span> <a onClick={() => go('alert', String(a.id))}>{a.title}</a> <span className="muted">{a.status === '已关闭' ? `· ${a.close_reason} ${hms(a.closed_at)}` : `· ${a.status}`}</span></span></li>)}</ul> : <div className="muted">没有预警。</div>}
      </div>
      <div className="dsec"><h4>产品资料</h4>
        <dl className="kv"><dt>代码</dt><dd className="num">{d.product.code}</dd><dt>类型</dt><dd>{d.product.kind}</dd><dt>持有人</dt><dd>{d.product.holder}</dd><dt>托管行</dt><dd>{d.product.custodian ?? '—'}</dd><dt>风险等级</dt><dd className="num">{d.product.risk_level ?? '未设置'}</dd>
          <dt>份额</dt><dd className="num">{d.product.units ? money(d.product.units) : '—（以 TA 为准，人工维护）'}</dd></dl>
        {canEdit && <div style={{ marginTop: 8 }}><button className="btn sm" onClick={() => go('settings', `products/${d.product.code}`)}>编辑</button></div>}
      </div>
    </>
  )
}

// ---------- C 端 ----------

interface AgentDetail {
  code: string; name: string; connected: boolean; online: boolean; last_hb: string | null; hb_age: number | null; bridge_ok: boolean; bridge_error: string | null; bridge_url: string | null; version: string | null
  caps: { method: string; ok: boolean; required: boolean; error: string | null }[]; unknown_accounts: string[]
  accounts: { code: string; name: string; account: string; ok: boolean | null; error: string | null; handle: number | null; last_report: string | null; open_orders: number }[]
  alerts: Alert[]; log: { at: string; time: string; action: string; note: string | null; title: string }[]
}

export function AgentPage({ code }: { code: string }) {
  const { now, toast, me } = useApp()
  const [d, err] = useData<AgentDetail>(`/agents/${encodeURIComponent(code)}`)
  const [token, setToken] = useState<string | null>(null)
  if (!d) return <><Head kind="C 端" title={code} /><Loading err={err} /></>
  const age = d.last_hb ? (now - Date.parse(d.last_hb)) / 1000 : null
  const open = d.alerts.filter(a => a.status !== '已关闭')
  return (
    <>
      <Head kind="C 端 · 桌面 Agent" title={<>{d.code} <span className="muted small">{d.name}</span></>} sub={<>接口桥 <span className="num">{d.bridge_url ?? '—'}</span> · 版本 {d.version ?? '—'}</>} />
      <div className="verdict">
        <div><div className="lab">连接</div><div className="val">{d.online ? <span className="pill ok">在线</span> : <span className="pill 紧急">{d.last_hb ? '断线' : '从未连接'}</span>}</div>
          <div className="muted small">{d.last_hb ? `最后心跳 ${hms(d.last_hb)}（${dur(age!)}前）` : '还没有收到心跳'}</div></div>
        <div><div className="lab">通达信接口桥</div><div className="val">{d.bridge_ok ? <span className="pill ok">可用</span> : <span className="pill 紧急">不可用</span>}</div><div className="muted small">{d.bridge_error ?? ''}</div></div>
        <div><div className="lab">账户</div><div className="val">{d.accounts.length} 个</div><div className="muted small">未完成委托 {d.accounts.reduce((s, a) => s + a.open_orders, 0)} 笔</div></div>
      </div>
      {open.length > 0 && <div className="dsec"><h4>打开的预警</h4><ul className="feed" style={{ padding: 0 }}>{open.map(a => <AlertItem key={a.id} a={a} />)}</ul></div>}
      <div className="dsec"><h4>下挂账户（资金账户 → 产品）</h4>
        <div className="tw"><table><thead><tr><th>产品</th><th>资金账户</th><th>句柄</th><th>数据时间</th><th className="r">未完成委托</th></tr></thead>
          <tbody>{d.accounts.map(a => (
            <tr key={a.code} className="click" onClick={() => go('p', a.code)}>
              <td className="nw">{a.name} <span className="muted num">{a.code}</span></td><td className="num">{a.account}</td>
              <td>{a.ok ? <span className="num">{a.handle}</span> : a.ok === false ? <span className="pill 需处理">{a.error ?? '不可用'}</span> : '—'}</td>
              <td className="num nw">{d.online && d.bridge_ok ? hms(a.last_report) : <><span className="pill stale">过期</span> {hms(a.last_report)}</>}</td>
              <td className="r num">{a.open_orders}</td>
            </tr>))}
            {d.accounts.length === 0 && <tr><td colSpan={5} className="empty">没有产品绑定到这台 C 端</td></tr>}
          </tbody></table></div>
        {d.unknown_accounts.length > 0 && <div className="small note-err" style={{ marginTop: 6 }}>C 端配置里有服务端找不到的资金账号：{d.unknown_accounts.join('、')}（请在产品设置里绑定）</div>}
      </div>
      <div className="dsec"><h4>能力自检（C 端启动时逐个试调）</h4>
        {d.caps.length ? <table><tbody>{d.caps.map(c => <tr key={c.method}><td className="num">{c.method}</td><td>{c.required ? '必需' : '可选'}</td><td>{c.ok ? <span className="pill ok">通过</span> : <span className="pill 需处理">未通过</span>} <span className="muted small">{c.error}</span></td></tr>)}
          <tr><td className="num">order_stock、cancel_order_stock</td><td>下单</td><td className="muted small">自检不试调（会产生真实委托）；收到服务端签名指令时才调用，每笔需交易员在通达信里确认</td></tr></tbody></table> : <div className="muted">还没有自检结果。</div>}
      </div>
      <div className="dsec"><h4>事件</h4>
        {d.log.length ? <ul className="tl">{d.log.map((l, i) => <li key={i}><span className="when num">{dt(l.at)}</span><span>{l.action}：{l.title}{l.note && <span className="muted"> · {l.note}</span>}</span></li>)}</ul> : <div className="muted">没有事件。</div>}
      </div>
      {(me.role === '经理' || me.role === '交易员') && (
        <div className="dsec"><h4>令牌</h4>
          {token ? <><div className="secret">{token}</div><div className="small muted" style={{ marginTop: 6 }}>只显示这一次。在交易机上设置环境变量 ALPHAHELM_AGENT_TOKEN 后重启 C 端；旧令牌已失效。</div></>
            : <button className="btn sm" onClick={async () => { try { const r = await api.post<{ token: string }>(`/agents/${d.code}/token`); setToken(r.token) } catch (e) { toast((e as Error).message) } }}>更换令牌</button>}
        </div>
      )}
    </>
  )
}

// ---------- 证券 ----------

interface SecurityDetail { code: string; name: string | null; industry: string | null; is_st: boolean; price: string | null; prev_close: string | null; source: string | null; at: string | null; holders: { product: string; name: string; qty: number; market_value: string }[]; total_value: string; held_qty: number; held_pct: string | null; total_shares: number | null; suspended: boolean | null; limits: { zt: string; dt: string } | null; min_price: string | null }

export function SecurityPage({ code }: { code: string }) {
  const [d, err] = useData<SecurityDetail>(`/securities/${encodeURIComponent(code)}`)
  if (!d) return <><Head kind="证券" title={code} /><Loading err={err} /></>
  const chg = d.price && d.prev_close && Number(d.prev_close) ? ((Number(d.price) / Number(d.prev_close) - 1) * 100).toFixed(2) : null
  return (
    <>
      <Head kind="证券" title={<>{d.name ?? '—'} <span className="muted num small">{d.code}</span>{d.is_st && <> <span className="pill 紧急">ST</span></>}</>} sub={d.industry ?? '行业未知'} />
      <div className="verdict">
        <div><div className="lab">现价</div><div className="val num">{money(d.price)} <span className={signClass(chg)}>{pct(chg)}</span></div><div className="muted small">{d.source ? `${d.source} · ${hms(d.at)}` : '没有行情'}</div></div>
        <div><div className="lab">谁持有</div><div className="val">{d.holders.length} 份委托</div><div className="muted small">合计 {d.held_qty.toLocaleString()} 股 · 市值 {money(d.total_value)}</div></div>
        <div><div className="lab">合计持股（总股本）</div><div className={'val num' + (Number(d.held_pct ?? 0) >= 4 ? ' up' : '')}>{d.held_pct != null ? `${d.held_pct}%` : '—'}</div><div className="muted small">{d.total_shares ? `总股本 ${d.total_shares.toLocaleString()} 股（通达信）；4% 预警，5% 披露线` : '还没有股本资料'}</div></div>
        <div><div className="lab">今日</div><div className="val">{d.suspended ? <span className="pill 需处理">停牌</span> : <span className="pill ok">交易中</span>}</div><div className="muted small">{d.limits ? `涨停 ${d.limits.zt} · 跌停 ${d.limits.dt}` : '没有今日涨跌停价'}{d.min_price && ` · 最小价位 ${d.min_price}`}</div></div>
      </div>
      <div className="dsec"><h4>持有的委托</h4>
        <table><thead><tr><th>委托</th><th className="r">股数</th><th className="r">市值</th></tr></thead>
          <tbody>{d.holders.map(h => <tr key={h.product} className="click" onClick={() => go('p', h.product)}><td>{h.name} <span className="muted num">{h.product}</span></td><td className="r num">{h.qty.toLocaleString()}</td><td className="r num">{money(h.market_value)}</td></tr>)}
            {d.holders.length === 0 && <tr><td colSpan={3} className="empty">没有委托持有</td></tr>}</tbody></table>
      </div>
    </>
  )
}

// ---------- 预警记录 ----------

export function AlertPage({ id }: { id: string }) {
  const { toast, refresh, me, openTrade } = useApp()
  const [d, err, reload] = useData<Alert & { log: { at: string; action: string; note: string | null; by: string | null }[] }>(`/alerts/${id}`)
  const [note, setNote] = useState('')
  if (!d) return <><Head kind="预警" title={`#${id}`} /><Loading err={err} /></>
  const sysClosed = ['conn.', 'risk.', 'cash.', 'kyc.', 'mandate.', 'exec.', 'valuation.', 'recon.', 'fee.', 'goal.'].some(p => d.rule.startsWith(p))
  return (
    <>
      <Head kind={`预警 · ${d.category}`} title={d.title} sub={<><span className={'pill ' + d.level}>{d.level}</span> {d.status}{d.close_reason && ` · ${d.close_reason}`}</>} />
      <div className="dsec"><h4>触发</h4><div>{d.detail.trigger}</div>
        {d.detail.diag && <div className="diag" style={{ marginTop: 8 }}>
          <div className="row"><b>发生了什么</b><span>{d.detail.diag.what}</span></div>
          <div className="row"><b>原因</b><span>{d.detail.diag.cause}</span></div>
          <div className="row"><b>建议</b><ol>{d.detail.diag.steps.map((s, i) => <li key={i}>{s}</li>)}</ol></div>
          <div className="muted small">规则：{d.detail.diag.rule}</div>
        </div>}
        {d.status !== '已关闭' && planReq(d) && <div className="diag" style={{ marginTop: 8 }}><div className="row"><b>预案建议</b><span>{d.detail.suggestion!.map(x => `卖出 ${x.code} ${x.qty.toLocaleString()} 股`).join('；')}</span></div>
          {me.role === '经理' ? <button className="btn danger" onClick={() => openTrade(planReq(d)!)}>执行预案（预览后确认）</button> : <div className="muted small">只有经理可以批准交易</div>}</div>}
        <div className="muted small" style={{ marginTop: 6 }}>推送给：{d.roles.join('、')}</div>
      </div>
      <div className="dsec"><h4>生命周期（只追加）</h4>
        <ul className="tl">{d.log.map((l, i) => <li key={i}><span className="when num">{dt(l.at)}</span><span><b>{l.action}</b>{l.by && ` · ${l.by}`}{l.note && <span className="muted"> · {l.note}</span>}</span></li>)}</ul>
      </div>
      {d.status !== '已关闭' && (
        <div className="dsec"><h4>处理</h4>
          {sysClosed ? <div className="muted small">这类预警由系统核验关闭：问题消失后自动关闭，不能人工关闭。</div> : (
            <div className="row-acts"><input className="btn" style={{ flex: 1 }} value={note} onChange={e => setNote(e.target.value)} placeholder="关闭原因" />
              <button className="btn" onClick={async () => { try { await api.post(`/alerts/${d.id}/close`, { note }); toast('已关闭'); reload(); refresh() } catch (e) { toast((e as Error).message) } }}>关闭</button></div>
          )}
        </div>
      )}
    </>
  )
}
