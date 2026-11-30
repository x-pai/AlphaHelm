// 第 4 阶段「算得准」：委托页「赚得怎么样」——托管净值、收益与回撤、客户实得、份额批次、核对、估值表导入、
// 客户层记录（认购、申购、赎回）、费率、分红。对外口径以托管为准。
import { useState } from 'react'
import { api, type Contract } from './api'
import { useApp, useData } from './App'
import { money } from './fmt'

interface Accounting {
  fee: { mgmt_rate: string; custody_rate: string; perf_rate: string; perf_months: number[]; effective_on: string } | null
  daily_fee: { mgmt: string; custody: string } | null
  latest: { date: string; nav: string; cum_nav: string | null; net_asset: string; units: string; cash: string | null; file: string; at: string; source: string; detail: { gross: string; market_value: string; fees_accrued: string; fee_days: number; fee_since: string | null; units_from: string; priced: string } | null } | null
  self_points: number
  valuations: { date: string; nav: string; net_asset: string; units: string }[]
  stats: { from: string; to: string; ret: string; annual: string | null; max_drawdown: string; series: [string, string][] } | null
  clients: { client: string; units: string; perf_fee_accrued: string; result: { invested: string; received: string; value: string; profit: string; xirr: string | null } }[]
  lots: { id: number; client: string; name: string | null; date: string; nav: string; hwm: string; remaining: string }[]
  flows: { id: number; client: string; kind: string; confirm_on: string; units: string; amount: string; nav: string; ref: string }[]
  recon: { id: number; date: string; item: string; custody: string | null; broker: string | null; status: string; note: string | null }[]
}

/** 单位净值走势（托管，复权）。一条线，起点为 1 */
function NavLine({ series }: { series: [string, string][] }) {
  if (series.length < 2) return null
  const w = 520, h = 120, pad = 4
  const ys = series.map(s => Number(s[1]))
  const lo = Math.min(...ys), hi = Math.max(...ys)
  const span = hi - lo || 1
  const pts = ys.map((y, i) => `${pad + (i * (w - 2 * pad)) / (ys.length - 1)},${h - pad - ((y - lo) / span) * (h - 2 * pad)}`).join(' ')
  return (
    <figure style={{ margin: '8px 0 0' }}>
      <svg viewBox={`0 0 ${w} ${h}`} width="100%" height={h} role="img" aria-label={`复权单位净值走势，${series[0][0]} 至 ${series[series.length - 1][0]}`}>
        <polyline points={pts} fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinejoin="round" />
      </svg>
      <figcaption className="muted small">{series[0][0]} 至 {series[series.length - 1][0]} · 复权（分红再投资）· 最低 {lo.toFixed(4)} · 最高 {hi.toFixed(4)}</figcaption>
    </figure>
  )
}

function readB64(f: File): Promise<string> {
  return new Promise((ok, fail) => {
    const r = new FileReader()
    r.onload = () => ok(String(r.result).split(',')[1] ?? '')
    r.onerror = () => fail(new Error('读取文件失败'))
    r.readAsDataURL(f)
  })
}

export function AccountSection({ code }: { code: string }) {
  const { me, toast, refresh } = useApp()
  const [d, err, reload] = useData<Accounting>(`/products/${encodeURIComponent(code)}/accounting`)
  const [k] = useData<Contract>(`/products/${encodeURIComponent(code)}/contract`)
  // 多位持有人时取最严的目标：收益取最高、可承受回撤取最低
  const objs = (k?.holders ?? []).map(h => h.objective).filter(Boolean)
  const target = objs.length ? String(Math.max(...objs.map(o => Number(o!.target_return ?? 0)))) : null
  const maxDd = objs.length ? String(Math.min(...objs.map(o => Number(o!.max_drawdown ?? 100)))) : null
  const [mode, setMode] = useState<'' | 'val' | 'flow' | 'fee' | 'div'>('')
  const [file, setFile] = useState<{ name: string; b64: string } | null>(null)
  const [vpv, setVpv] = useState<{ date: string; nav: string; units: string; net_asset: string; cash: string | null; stocks: unknown[]; warnings: string[] } | null>(null)
  const [vdate, setVdate] = useState('')
  const [flow, setFlow] = useState({ client: '', kind: '申购', confirm_on: '', units: '', amount: '', nav: '', ref: '' })
  const [fee, setFee] = useState({ mgmt_rate: '0.015', custody_rate: '0.0005', perf_rate: '0.2', perf_months: '12', note: '' })
  const [div, setDiv] = useState({ per_unit: '', date: '' })
  const [dpv, setDpv] = useState<{ nav: string; ex_nav: string; cash_need: string; cash_now: string | null; cash_ok: boolean; shares: { client: string; units: string; amount: string; mode: string; reinvest_units: string }[] } | null>(null)
  if (!d) return <div className="dsec"><div className="muted">{err ?? '加载中…'}</div></div>
  const can = me.role === '经理' || me.role === '运营'
  const post = async <T,>(path: string, body: object, ok?: string): Promise<T | null> => {
    try { const r = await api.post<T>(path, body); if (ok) { toast(ok); reload(); refresh() } return r } catch (e) { toast((e as Error).message); return null }
  }
  const s = d.stats
  const behind = s?.annual != null && target != null && Number(s.annual) < Number(target)
  const ddBad = s && maxDd != null && Number(s.max_drawdown) > Number(maxDd)
  return (
    <>
      <div className="dsec"><h4>赚得怎么样（托管优先，缺的日子用自算）
        <span className="right row-acts">{can && <>
          <button className="btn sm" onClick={() => setMode(mode === 'val' ? '' : 'val')}>导入估值表</button>
          <button className="btn sm" onClick={() => setMode(mode === 'flow' ? '' : 'flow')}>申购赎回</button>
          <button className="btn sm" onClick={() => setMode(mode === 'div' ? '' : 'div')}>分红</button>
          <button className="btn sm ghost" onClick={() => setMode(mode === 'fee' ? '' : 'fee')}>费率</button>
          <button className="btn sm ghost" onClick={() => void post(`/products/${code}/valuation/self`, {}, '已按当前券商数据生成今日自算净值')}>生成自算净值</button></>}</span></h4>
        {mode === 'val' && <div className="card" style={{ padding: 12, marginBottom: 10 }}>
          <div className="form">
            <label className="wide">托管估值表（CSV 或 Excel，一个产品一个估值日）<input type="file" accept=".csv,.xlsx,.xls" onChange={async e => { const f = e.target.files?.[0]; if (!f) return; setVpv(null); setFile({ name: f.name, b64: await readB64(f) }) }} /></label>
            <label>估值日（识别不出时填写）<input type="date" value={vdate} onChange={e => setVdate(e.target.value)} /></label>
            <div className="wide row-acts">
              <button className="btn" disabled={!file} onClick={async () => { const r = await post<{ preview: typeof vpv }>(`/products/${code}/valuation`, { file_name: file!.name, content: file!.b64, date: vdate || null }); if (r) setVpv(r.preview) }}>解析预览</button>
              {vpv && <button className="btn primary" onClick={async () => { const r = await post<{ diffs: number }>(`/products/${code}/valuation`, { file_name: file!.name, content: file!.b64, date: vdate || null, confirm: true }, '已导入'); if (r) { toast(r.diffs ? `已导入，与券商有 ${r.diffs} 项差异，请核对` : '已导入，与券商一致'); setMode(''); setVpv(null); setFile(null) } }}>确认导入</button>}
            </div>
          </div>
          {vpv && <div className="small" style={{ marginTop: 8 }}>估值日 <b>{vpv.date}</b> · 单位净值 <b className="num">{vpv.nav}</b> · 份额 {money(vpv.units)} · 资产净值 {money(vpv.net_asset)} · 现金 {money(vpv.cash)} · 股票 {vpv.stocks.length} 行
            {vpv.warnings.map((w, i) => <div key={i} className="note-err">{w}</div>)}</div>}
        </div>}
        {mode === 'flow' && <div className="form" style={{ marginBottom: 10 }}>
          <label>客户编号<input value={flow.client} onChange={e => setFlow({ ...flow, client: e.target.value.trim() })} placeholder="C001" /></label>
          <label>类型<select value={flow.kind} onChange={e => setFlow({ ...flow, kind: e.target.value })}><option>认购</option><option>申购</option><option>赎回</option></select></label>
          <label>TA 确认日<input type="date" value={flow.confirm_on} onChange={e => setFlow({ ...flow, confirm_on: e.target.value })} /></label>
          <label>份额<input value={flow.units} onChange={e => setFlow({ ...flow, units: e.target.value })} inputMode="decimal" /></label>
          <label>金额（元）<input value={flow.amount} onChange={e => setFlow({ ...flow, amount: e.target.value })} inputMode="decimal" /></label>
          <label>确认净值<input value={flow.nav} onChange={e => setFlow({ ...flow, nav: e.target.value })} inputMode="decimal" /></label>
          <label className="wide">单据说明<input value={flow.ref} onChange={e => setFlow({ ...flow, ref: e.target.value })} placeholder="TA 确认单号" /></label>
          <div className="wide row-acts"><button className="btn primary" onClick={async () => { const r = await post(`/products/${code}/flows`, flow, '已录入'); if (r) setMode('') }}>录入</button><span className="muted small">以 TA 确认为准；认购申购生成份额批次，赎回按先进先出扣减</span></div>
        </div>}
        {mode === 'fee' && <div className="form" style={{ marginBottom: 10 }}>
          <label>管理费年费率<input value={fee.mgmt_rate} onChange={e => setFee({ ...fee, mgmt_rate: e.target.value })} /></label>
          <label>托管费年费率<input value={fee.custody_rate} onChange={e => setFee({ ...fee, custody_rate: e.target.value })} /></label>
          <label>业绩报酬比例<input value={fee.perf_rate} onChange={e => setFee({ ...fee, perf_rate: e.target.value })} /></label>
          <label>计提月份<input value={fee.perf_months} onChange={e => setFee({ ...fee, perf_months: e.target.value })} placeholder="如 6、12" /></label>
          <div className="wide row-acts"><button className="btn primary" onClick={async () => { const r = await post(`/products/${code}/fees`, { ...fee, perf_months: fee.perf_months.split(/[,，、\s]+/).filter(Boolean).map(Number) }, '已保存'); if (r) setMode('') }}>保存（新增一版，按合同）</button></div>
        </div>}
        {mode === 'div' && <div className="card" style={{ padding: 12, marginBottom: 10 }}>
          <div className="form">
            <label>每份分红（元）<input value={div.per_unit} onChange={e => { setDiv({ ...div, per_unit: e.target.value }); setDpv(null) }} inputMode="decimal" /></label>
            <label>权益登记日<input type="date" value={div.date} onChange={e => { setDiv({ ...div, date: e.target.value }); setDpv(null) }} /></label>
            <div className="wide row-acts"><button className="btn" onClick={async () => { const r = await post<{ preview: typeof dpv }>(`/products/${code}/dividend`, div); if (r) setDpv(r.preview) }}>预览</button>
              {dpv && <button className="btn primary" disabled={!dpv.cash_ok} onClick={async () => { const r = await post(`/products/${code}/dividend`, { ...div, confirm: true }, '已分红'); if (r) { setMode(''); setDpv(null) } }}>确认分红</button>}</div>
          </div>
          {dpv && <div className="small" style={{ marginTop: 8 }}>净值 {dpv.nav} → 除息后 {dpv.ex_nav}；现金分红合计 {money(dpv.cash_need)}，现金 {money(dpv.cash_now)}{!dpv.cash_ok && <span className="note-err">，现金不足</span>}
            <ul className="checks">{dpv.shares.map(x => <li key={x.client} className="ok"><b>{x.client}</b> {money(x.units)} 份 · {money(x.amount)} 元 · {x.mode}{x.mode === '再投资' && `，折 ${money(x.reinvest_units)} 份`}</li>)}</ul></div>}
        </div>}
        {d.latest ? <>
          <dl className="kv">
            <dt>单位净值</dt><dd className="num"><b>{d.latest.nav}</b>（{d.latest.date}，{d.latest.source === '托管' ? '托管' : <span className="warnc">自算，未经托管确认</span>}）{d.latest.cum_nav && ` · 累计 ${d.latest.cum_nav}`}</dd>
            {d.latest.source === '自算' && d.latest.detail && <><dt>自算构成</dt><dd className="small">资产 {money(d.latest.detail.gross)}（现金 + 市值 {money(d.latest.detail.market_value)}，{d.latest.detail.priced}）− 计提费用 {money(d.latest.detail.fees_accrued)}（{d.latest.detail.fee_since ?? '—'} 起 {d.latest.detail.fee_days} 天）；份额来自{d.latest.detail.units_from}</dd></>}
            <dt>资产净值</dt><dd className="num">{money(d.latest.net_asset)} · 份额 {money(d.latest.units)}</dd>
            {s && <><dt>区间收益</dt><dd className="num">{s.ret}%（{s.from} 至 {s.to}）{s.annual != null && <> · 年化 <b className={behind ? 'warnc' : ''}>{s.annual}%</b></>}{target != null && ` / 目标 ${target}%`}</dd>
              <dt>最大回撤</dt><dd className="num"><span className={ddBad ? 'note-err' : ''}>{s.max_drawdown}%</span>{maxDd != null && ` / 可承受 ${maxDd}%`}</dd></>}
            {d.fee && <><dt>费率</dt><dd className="small">管理费 {d.fee.mgmt_rate} · 托管费 {d.fee.custody_rate} · 业绩报酬 {d.fee.perf_rate}（{d.fee.perf_months.join('、')} 月计提）{d.daily_fee && ` · 每日计提约 ${money(d.daily_fee.mgmt)} + ${money(d.daily_fee.custody)} 元`}</dd></>}
          </dl>
          {s && <NavLine series={s.series} />}
          {d.self_points > 0 && <div className="muted small">走势中有 {d.self_points} 个点是自算（当天没有托管估值表）。</div>}
        </> : <div className="muted">还没有估值。导入托管估值表后以托管为准；没有估值表时，系统每天收盘后按券商数据自算一份（也可以点「生成自算净值」），标注「自算」。</div>}
      </div>
      {d.recon.length > 0 && <div className="dsec"><h4>估值表与券商的核对</h4>
        <div className="tw"><table className="fit"><thead><tr><th>估值日</th><th>项目</th><th className="r">托管</th><th className="r">券商 / 批次</th><th>状态</th></tr></thead>
          <tbody>{d.recon.map(r => <tr key={r.id}><td className="num">{r.date}</td><td>{r.item}</td><td className="r num">{money(r.custody, r.item === '现金' ? 2 : 0)}</td><td className="r num">{money(r.broker, r.item === '现金' ? 2 : 0)}</td>
            <td>{r.status === '待查' ? <>{can ? <button className="btn sm" onClick={() => { const note = window.prompt?.('差异原因（必填）'); if (note) void post(`/recon/${r.id}/explain`, { note }, '已解释') }}>写明原因</button> : <span className="pill 需处理">待查</span>}</> : <span className="muted small">{r.status}：{r.note}</span>}</td></tr>)}</tbody></table></div>
      </div>}
      {(d.clients.length > 0 || d.lots.length > 0) && <div className="dsec"><h4>客户实得与份额批次</h4>
        <div className="tw"><table className="fit"><thead><tr><th>客户</th><th className="r">份额</th><th className="r">投入</th><th className="r">取回</th><th className="r">市值</th><th className="r">实得</th><th className="r">年化（资金加权）</th><th className="r">业绩报酬（预计）</th></tr></thead>
          <tbody>{d.clients.map(c => <tr key={c.client}><td className="num">{c.client}</td><td className="r num">{money(c.units)}</td><td className="r num">{money(c.result.invested)}</td><td className="r num">{money(c.result.received)}</td><td className="r num">{money(c.result.value)}</td>
            <td className={'r num ' + (Number(c.result.profit) >= 0 ? 'up' : 'down')}>{money(c.result.profit)}</td><td className="r num">{c.result.xirr != null ? `${c.result.xirr}%` : '—'}</td><td className="r num">{money(c.perf_fee_accrued)}</td></tr>)}</tbody></table></div>
        {d.lots.length > 0 && <details style={{ marginTop: 6 }}><summary className="small muted">份额批次（{d.lots.length}）：高水位法按批次计算业绩报酬</summary>
          <div className="tw"><table className="fit"><thead><tr><th>客户</th><th>确认日</th><th className="r">确认净值</th><th className="r">高水位</th><th className="r">剩余份额</th></tr></thead>
            <tbody>{d.lots.map(l => <tr key={l.id}><td>{l.name ?? l.client}</td><td className="num">{l.date}</td><td className="r num">{l.nav}</td><td className="r num">{l.hwm}</td><td className="r num">{money(l.remaining)}</td></tr>)}</tbody></table></div></details>}
        {d.flows.length > 0 && <details style={{ marginTop: 6 }}><summary className="small muted">客户层记录（{d.flows.length}）</summary>
          <ul className="tl">{d.flows.map(f => <li key={f.id}><span className="when num">{f.confirm_on}</span><span>{f.client} {f.kind} {Number(f.units) ? `${money(f.units)} 份` : ''} {Number(f.amount) ? `${money(f.amount)} 元` : ''} <span className="muted">{f.ref}</span></span></li>)}</ul></details>}
      </div>}
    </>
  )
}
