// 第 2 阶段「守得住」：委托页里的约定（持有人与目标、Mandate、事前试算、签约）和客户页。
import { useState } from 'react'
import { api, type CashNeed, type Contract, type Finding, type ModelInfo, type Objective, type Rule, type SignItem } from './api'
import { go, useApp, useData } from './App'
import { Head, Loading } from './Pages'
import { dt, money } from './fmt'
import { AiResultView, useAi, type AiResult } from './Assistant'

const RULE_TYPES: [string, string][] = [
  ['single_max', '单票上限'], ['industry_max', '行业上限'], ['equity_max', '权益上限'], ['forbid_st', '禁投 ST'],
  ['forbid_codes', '禁投标的'], ['forbid_industries', '禁投行业'], ['nav_warn', '净值预警线'], ['nav_stop', '净值止损线'],
]
const RULE_LABEL = Object.fromEntries(RULE_TYPES)
const PLANS: [string, string][] = [['none', '只提醒'], ['trim', '卖到上限的 95%'], ['sell_all', '全部卖出'], ['equity_to', '权益降到 X%']]
const PLAN_LABEL = Object.fromEntries(PLANS)

function ruleParam(r: Rule): string {
  switch (r.type) {
    case 'single_max': case 'equity_max': return `${r.limit}%`
    case 'industry_max': return `${r.limit}%${r.industry ? `（${r.industry}）` : '（每个行业）'}`
    case 'forbid_codes': return (r.codes ?? []).join('、')
    case 'forbid_industries': return (r.industries ?? []).join('、')
    case 'nav_warn': case 'nav_stop': return String(r.line)
    default: return '—'
  }
}
const planText = (r: Rule) => (r.plan.kind === 'equity_to' ? `权益降到 ${r.plan.pct}%` : PLAN_LABEL[r.plan.kind] ?? r.plan.kind) + (r.plan_note ? `；${r.plan_note}` : '')

function objText(o: Objective | null): string {
  if (!o) return '未填写'
  const cash = o.cash_needs == null ? '用钱计划未填' : o.cash_needs.length ? `用钱 ${o.cash_needs.map(n => `${n.date} ${money(n.amount, 0)}`).join('、')}` : '无用钱计划'
  return `目标 ${o.target_return ?? '—'}% · 期限至 ${o.term_end ?? '—'} · 可承受回撤 ${o.max_drawdown ?? '—'}% · ${cash} · 分红${o.dividend_pref ?? '未填'}`
}

// ---------- 委托页：约定 ----------

export function ContractSection({ code }: { code: string }) {
  const { me } = useApp()
  const [d, err, reload] = useData<Contract>(`/products/${encodeURIComponent(code)}/contract`)
  const [mode, setMode] = useState<'' | 'sign' | 'mandate' | 'check'>('')
  if (!d) return <div className="dsec"><Loading err={err} /></div>
  const k = d.keep
  const canMandate = me.role === '经理' || me.role === '风控'
  const canSign = me.role === '经理' || me.role === '运营'
  const done = () => { setMode(''); reload() }
  return (
    <>
      <div className="dsec"><h4>守得怎么样 <span className="right"><span className={'pill ' + k.level}>{k.level}</span> {k.text}</span></h4>
        <dl className="kv">
          <dt>单位净值</dt><dd className="num">{k.nav ? `${k.nav}（估算）` : d.units ? '—' : '没有份额，不检查净值线（在产品资料里填写份额，以 TA 为准）'}{k.peak_nav && ` · 历史最高 ${k.peak_nav}`}</dd>
          <dt>回撤</dt><dd className="num">{k.drawdown != null ? `${k.drawdown}%` : '—'}{k.max_drawdown && ` / 客户可承受 ${k.max_drawdown}%`}</dd>
          <dt>现金</dt><dd>{k.cash_gap ? <span className="note-err">{k.cash_gap.days} 天后（{k.cash_gap.earliest}）用钱，30 天内合计 {money(k.cash_gap.need)}，现金 {money(k.cash_gap.cash)}，缺 {money(k.cash_gap.gap)}</span> : '30 天内的用钱计划都能覆盖'}</dd>
        </dl>
      </div>

      <FollowSection code={code} d={d} onDone={reload} />

      <div className="dsec"><h4>持有人与目标 <span className="right">{canSign && <button className="btn sm" onClick={() => setMode(mode === 'sign' ? '' : 'sign')}>{mode === 'sign' ? '收起' : '签约'}</button>}</span></h4>
        {mode === 'sign' && <SignPanel code={code} pending={d.pending} onDone={done} />}
        {d.holders.length ? <div className="tw"><table className="fit">
          <thead><tr><th>客户</th><th>等级</th><th>签约日</th><th>目标</th></tr></thead>
          <tbody>{d.holders.map(h => <tr key={h.client} className="click" onClick={() => go('c', h.client)}><td className="nw">{h.name} <span className="muted num">{h.client}</span>{h.status !== '存续' && <span className="pill">{h.status}</span>}</td><td className="num">{h.risk_level ?? '—'}</td><td className="num nw">{h.signed_on}</td><td className="small">{objText(h.objective)}</td></tr>)}</tbody>
        </table></div> : <div className="muted">还没有签约的持有人。产品风险等级：{d.risk_level ?? '未设置'}。</div>}
      </div>

      <div className="dsec"><h4>Mandate {d.mandate && <span className="muted">v{d.mandate.version} · {d.mandate.effective_on} 起生效{d.mandate.clause && ` · ${d.mandate.clause}`}</span>}
        <span className="right row-acts">
          <button className="btn sm" onClick={() => setMode(mode === 'check' ? '' : 'check')}>{mode === 'check' ? '收起' : '事前试算'}</button>
          {canMandate && <button className="btn sm" onClick={() => setMode(mode === 'mandate' ? '' : 'mandate')}>{mode === 'mandate' ? '收起' : d.mandate ? '新版本' : '录入 Mandate'}</button>}
        </span></h4>
        {mode === 'check' && <PreCheck code={code} />}
        {mode === 'mandate' && <MandateEditor code={code} base={d.mandate?.rules ?? []} onDone={done} />}
        {d.mandate ? <RulesTable rules={d.mandate.rules} findings={k.findings} /> : <div className="note-err">没有生效的 Mandate：盘中风控和事前检查都无法进行。</div>}
        {d.versions.length > 1 && <details style={{ marginTop: 8 }}><summary className="small muted">版本历史（{d.versions.length}）</summary>
          <ul className="tl">{d.versions.map(v => <li key={v.version}><span className="when num">v{v.version}</span><span>{v.effective_on} 起 · {v.rules.length} 条规则 · {v.note} <span className="muted">（{v.by ?? '—'} {dt(v.at)}）</span></span></li>)}</ul>
        </details>}
      </div>
    </>
  )
}

function FollowSection({ code, d, onDone }: { code: string; d: Contract; onDone: () => void }) {
  const { me, toast, openTrade, refresh } = useApp()
  const f = d.follow
  const [edit, setEdit] = useState(false)
  const [models] = useData<ModelInfo[]>(edit ? '/models' : null)
  const [form, setForm] = useState({ model: f.model ?? '', locked: f.locked.join('、'), excluded: f.excluded.join('、') })
  const list = (s: string) => s.split(/[,，、\s]+/).map(x => x.trim()).filter(Boolean)
  const pm = me.role === '经理'
  return (
    <div className="dsec"><h4>组合方式 <span className="muted">{f.model ? `跟随模型 ${f.model_name} ${f.model} v${f.model_version}` : '定制（经理直接管理）'}</span>
      <span className="right row-acts">{pm && f.model && f.weights && <button className="btn sm primary" onClick={() => openTrade({ kind: '模型调仓', instruction: `调仓 ${code} 到模型 ${f.model}`, items: [{ product: code, target: { kind: 'weights', weights: f.weights! } }] })}>调仓到模型</button>}
        {pm && <button className="btn sm" onClick={() => setEdit(!edit)}>{edit ? '收起' : '修改'}</button>}</span></h4>
      {f.model && <div className="small">偏离模型 <b className={Number(f.drift ?? 0) > 3 ? 'warnc' : ''}>{f.drift ?? '—'} 个点</b>（Σ|实际 − 模型| ÷ 2，超过 3 个点提示）{f.locked.length > 0 && ` · 锁定 ${f.locked.join('、')}`}{f.excluded.length > 0 && ` · 排除 ${f.excluded.join('、')}`}</div>}
      {edit && <div className="form" style={{ marginTop: 8 }}>
        <label>跟随模型<select value={form.model} onChange={e => setForm({ ...form, model: e.target.value })}><option value="">（定制，不跟随）</option>{models?.map(m => <option key={m.code} value={m.code}>{m.code} {m.name} v{m.version}</option>)}</select></label>
        <label>锁定（不调整）<input value={form.locked} onChange={e => setForm({ ...form, locked: e.target.value })} placeholder="证券代码，用顿号分隔" /></label>
        <label>排除（目标为 0）<input value={form.excluded} onChange={e => setForm({ ...form, excluded: e.target.value })} placeholder="证券代码，用顿号分隔" /></label>
        <div className="wide"><button className="btn primary" onClick={async () => {
          try { await api.put(`/products/${code}/model`, { model: form.model || null, locked: list(form.locked), excluded: list(form.excluded) }); toast('已保存'); setEdit(false); onDone(); refresh() } catch (e) { toast((e as Error).message) }
        }}>保存</button></div>
      </div>}
    </div>
  )
}

function RulesTable({ rules, findings }: { rules: Rule[]; findings: Finding[] }) {
  return (
    <div className="tw"><table className="fit">
      <thead><tr><th>规则</th><th>级别</th><th>阈值</th><th>当前</th><th>预案</th></tr></thead>
      <tbody>{rules.map(r => {
        const fs = findings.filter(f => f.rule_id === r.id)
        const bad = fs.filter(f => f.breached)
        const top = [...fs].sort((a, b) => Number(b.utilization ?? 0) - Number(a.utilization ?? 0))[0]
        return (
          <tr key={r.id}>
            <td className="nw">{RULE_LABEL[r.type] ?? r.type}{r.source && <div className="muted small">{r.source}</div>}</td>
            <td><span className={'pill ' + (r.level === '禁止' ? '紧急' : r.level === '确认' ? '需处理' : '')}>{r.level}</span></td>
            <td className="num small">{ruleParam(r)}</td>
            <td className="small">{bad.length ? bad.map(f => <div key={f.subject} className="note-err">{f.name ?? f.subject} {f.value}{f.rule.startsWith('净值') ? '' : '%'}{f.suggestion.length > 0 && ` → 建议卖出 ${f.suggestion.map(s => `${s.code} ${s.qty.toLocaleString()} 股`).join('、')}`}</div>)
              : top ? <span className={top.near ? 'warnc' : ''}>{top.utilization != null ? `最高 ${top.name ?? top.subject} ${top.value}%（利用率 ${top.utilization}%）` : top.text}{top.near && ' · 接近上限'}</span>
              : <span className="muted">{r.type.startsWith('forbid') ? '没有违规持仓' : r.type.startsWith('nav') ? '没有份额，无法检查' : '没有持仓'}</span>}</td>
            <td className="small">{planText(r)}</td>
          </tr>
        )
      })}</tbody>
    </table></div>
  )
}

// ---------- 签约：目标 → 检查 → 确认 ----------

const blankObj: Objective = { target_return: '', term_end: '', max_drawdown: '', cash_needs: null, dividend_pref: '' }

function SignPanel({ code, pending, onDone }: { code: string; pending: Contract['pending']; onDone: () => void }) {
  const { toast, refresh } = useApp()
  const [clients] = useData<{ code: string; name: string; risk_level: string | null; status: string }[]>('/clients')
  const [client, setClient] = useState(pending[0]?.client ?? '')
  const existing = pending.find(p => p.client === client)?.objective
  const [o, setO] = useState<Objective | null>(null)
  const obj = o ?? existing ?? blankObj
  const [noCash, setNoCash] = useState<boolean | null>(null)
  const cashNone = noCash ?? (obj.cash_needs != null && obj.cash_needs.length === 0)
  const [items, setItems] = useState<SignItem[] | null>(null)
  const set = (k: keyof Objective, v: unknown) => { setO({ ...obj, [k]: v }); setItems(null) }
  const ai = useAi()
  const [raw, setRaw] = useState('')
  const [ext, setExt] = useState<AiResult | null>(null)
  const needs: CashNeed[] = obj.cash_needs ?? []
  const saveObj = async () => {
    const content = { ...obj, target_return: obj.target_return || null, term_end: obj.term_end || null, max_drawdown: obj.max_drawdown || null, dividend_pref: obj.dividend_pref || null, cash_needs: cashNone ? [] : needs.length ? needs : null }
    const r = await api.post<{ missing: string[] }>(`/products/${code}/objective`, { client, objective: content })
    return r.missing
  }
  const preview = async () => {
    try {
      const missing = await saveObj()
      const r = await api.post<{ ok: boolean; items: SignItem[] }>(`/products/${code}/sign/preview`, { client })
      setItems(r.items)
      toast(missing.length ? `目标已保存，还缺：${missing.join('、')}` : '目标已保存')
    } catch (e) { toast((e as Error).message) }
  }
  return (
    <div className="card" style={{ padding: 12, marginBottom: 10 }}>
      {ai?.enabled && <div style={{ marginBottom: 8 }}>
        <textarea rows={3} value={raw} onChange={e => setRaw(e.target.value)} placeholder="（可选）粘贴客户资料或访谈记录，请助理抽取目标；抽取结果只填进表单，由你检查后保存" style={{ width: '100%', font: 'inherit', padding: 6, border: '1px solid var(--line)', borderRadius: 7, background: 'var(--bg)', color: 'var(--ink)' }} />
        <button className="btn sm ghost" disabled={!raw.trim()} onClick={async () => { try { setExt(await api.post<AiResult>('/ai/extract', { text: raw })) } catch (e) { toast((e as Error).message) } }}>✦ 从文字抽取目标</button>
        {ext && <AiResultView r={ext} useLabel="填进表单" onUse={ext.fields ? () => {
          const f = ext.fields as Partial<Record<keyof Objective, unknown>>
          const str = (x: unknown) => (x == null ? '' : String(x))
          setO({ ...obj, target_return: str(f.target_return) || obj.target_return, term_end: str(f.term_end) || obj.term_end, max_drawdown: str(f.max_drawdown) || obj.max_drawdown, dividend_pref: str(f.dividend_pref) || obj.dividend_pref,
            cash_needs: Array.isArray(f.cash_needs) ? (f.cash_needs as { date: string; amount: unknown; note?: string }[]).map(n => ({ date: n.date, amount: String(n.amount), note: n.note ?? '' })) : obj.cash_needs })
          if (Array.isArray(f.cash_needs) && f.cash_needs.length === 0) setNoCash(true)
          setExt(null); setItems(null)
        } : undefined} />}
      </div>}
      <div className="form">
        <label>客户<select id="sg-client" value={client} onChange={e => { setClient(e.target.value); setO(null); setNoCash(null); setItems(null) }}>
          <option value="">（选择客户）</option>{clients?.map(c => <option key={c.code} value={c.code}>{c.code} {c.name}（{c.risk_level ?? '未测评'}）</option>)}</select></label>
        <label>目标年化收益 %<input id="sg-ret" value={obj.target_return ?? ''} onChange={e => set('target_return', e.target.value)} inputMode="decimal" placeholder="如 6" /></label>
        <label>期限（到期日）<input id="sg-term" type="date" value={obj.term_end ?? ''} onChange={e => set('term_end', e.target.value)} /></label>
        <label>可承受回撤 %<input id="sg-dd" value={obj.max_drawdown ?? ''} onChange={e => set('max_drawdown', e.target.value)} inputMode="decimal" placeholder="如 10" /></label>
        <label>分红偏好<select id="sg-div" value={obj.dividend_pref ?? ''} onChange={e => set('dividend_pref', e.target.value)}><option value="">（选择）</option><option>现金</option><option>再投资</option></select></label>
        <div className="wide">
          <div className="small muted" style={{ marginBottom: 4 }}>用钱计划（金额和日期；没有就勾选「无」）</div>
          <label className="small" style={{ display: 'inline-flex', gap: 6, alignItems: 'center' }}><input id="sg-nocash" type="checkbox" checked={cashNone} onChange={e => { setNoCash(e.target.checked); set('cash_needs', e.target.checked ? [] : null) }} />无用钱计划</label>
          {!cashNone && <>
            {needs.map((n, i) => <div key={i} className="row-acts" style={{ marginTop: 4 }}>
              <input type="date" value={n.date} onChange={e => set('cash_needs', needs.map((x, j) => j === i ? { ...x, date: e.target.value } : x))} />
              <input value={n.amount} inputMode="decimal" placeholder="金额（元）" onChange={e => set('cash_needs', needs.map((x, j) => j === i ? { ...x, amount: e.target.value } : x))} />
              <input value={n.note} placeholder="用途" onChange={e => set('cash_needs', needs.map((x, j) => j === i ? { ...x, note: e.target.value } : x))} />
              <button className="btn sm" onClick={() => set('cash_needs', needs.filter((_, j) => j !== i))}>删除</button>
            </div>)}
            <button className="btn sm" style={{ marginTop: 4 }} onClick={() => set('cash_needs', [...needs, { date: '', amount: '', note: '' }])}>添加一笔</button>
          </>}
        </div>
        <div className="wide row-acts"><button className="btn" disabled={!client} onClick={preview}>保存目标并检查</button>
          <span className="muted small">签约前检查：目标五项、适当性证据、风险等级匹配、Mandate</span></div>
      </div>
      {items && <div style={{ marginTop: 10 }}>
        <ul className="checks">{items.map(i => <li key={i.item} className={i.ok ? 'ok' : 'bad'}>{i.ok ? '✓' : '✕'} <b>{i.item}</b> {i.text}</li>)}</ul>
        <button className="btn primary" disabled={!items.every(i => i.ok)} onClick={async () => {
          try { await api.post(`/products/${code}/sign`, { client }); toast('已签约'); refresh(); onDone() } catch (e) { toast((e as Error).message) }
        }}>确认签约</button>
        {!items.every(i => i.ok) && <span className="muted small"> 有未通过的项目，不能签约</span>}
      </div>}
    </div>
  )
}

// ---------- Mandate 编辑：按表单逐条录入 ----------

let seq = 0
const newRule = (type = 'single_max'): Rule => ({ id: `r${Date.now().toString(36)}${seq++}`, type, level: type.startsWith('nav') || type.startsWith('forbid') ? '禁止' : '确认', source: '', plan: { kind: type.startsWith('forbid') ? 'sell_all' : type.startsWith('nav') ? 'equity_to' : 'trim', pct: type.startsWith('nav') ? '60' : undefined }, plan_note: '', limit: '10', line: type === 'nav_stop' ? '0.85' : '0.90' })

function MandateEditor({ code, base, onDone }: { code: string; base: Rule[]; onDone: () => void }) {
  const { toast, refresh } = useApp()
  const [rules, setRules] = useState<Rule[]>(base.length ? base : [newRule('single_max'), newRule('forbid_st'), newRule('nav_warn')])
  const [meta, setMeta] = useState({ effective_on: '', clause: '', note: '' })
  const upd = (i: number, patch: Partial<Rule>) => setRules(rules.map((r, j) => j === i ? { ...r, ...patch } : r))
  const list = (s: string) => s.split(/[,，、\s]+/).map(x => x.trim()).filter(Boolean)
  const save = async () => {
    const body = rules.map(r => {
      const o: Record<string, unknown> = { id: r.id, type: r.type, level: r.level, source: r.source, plan: r.plan.kind === 'equity_to' ? r.plan : { kind: r.plan.kind }, plan_note: r.plan_note }
      if (['single_max', 'equity_max', 'industry_max'].includes(r.type)) o.limit = r.limit
      if (r.type === 'industry_max') o.industry = r.industry || null
      if (r.type === 'forbid_codes') o.codes = r.codes ?? []
      if (r.type === 'forbid_industries') o.industries = r.industries ?? []
      if (r.type.startsWith('nav')) o.line = r.line
      return o
    })
    try { const r = await api.post<{ version: number }>(`/products/${code}/mandate`, { ...meta, effective_on: meta.effective_on || null, rules: body }); toast(`已保存 Mandate v${r.version}`); refresh(); onDone() } catch (e) { toast((e as Error).message) }
  }
  return (
    <div className="card" style={{ padding: 12, marginBottom: 10 }}>
      <div className="tw"><table className="edit">
        <thead><tr><th>规则</th><th>参数</th><th>级别</th><th>预案</th><th>合同来源</th><th></th></tr></thead>
        <tbody>{rules.map((r, i) => (
          <tr key={r.id}>
            <td><select value={r.type} onChange={e => upd(i, { ...newRule(e.target.value), id: r.id, source: r.source })}>{RULE_TYPES.map(([v, l]) => <option key={v} value={v}>{l}</option>)}</select></td>
            <td>{['single_max', 'equity_max', 'industry_max'].includes(r.type) && <input value={r.limit ?? ''} onChange={e => upd(i, { limit: e.target.value })} inputMode="decimal" style={{ width: 70 }} placeholder="%" />}
              {r.type === 'industry_max' && <input value={r.industry ?? ''} onChange={e => upd(i, { industry: e.target.value })} placeholder="行业（空=每个）" style={{ width: 110 }} />}
              {r.type === 'forbid_codes' && <input value={(r.codes ?? []).join('、')} onChange={e => upd(i, { codes: list(e.target.value) })} placeholder="600000.SH、…" />}
              {r.type === 'forbid_industries' && <input value={(r.industries ?? []).join('、')} onChange={e => upd(i, { industries: list(e.target.value) })} placeholder="行业名，用顿号分隔" />}
              {r.type.startsWith('nav') && <input value={r.line ?? ''} onChange={e => upd(i, { line: e.target.value })} inputMode="decimal" style={{ width: 70 }} placeholder="0.90" />}</td>
            <td>{r.type.startsWith('nav') ? <span className="muted small">固定紧急</span> : <select value={r.level} onChange={e => upd(i, { level: e.target.value as Rule['level'] })}><option>提示</option><option>确认</option><option>禁止</option></select>}</td>
            <td><select value={r.plan.kind} onChange={e => upd(i, { plan: { kind: e.target.value, pct: e.target.value === 'equity_to' ? (r.plan.pct ?? '60') : undefined } })}>{PLANS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}</select>
              {r.plan.kind === 'equity_to' && <input value={r.plan.pct ?? ''} onChange={e => upd(i, { plan: { kind: 'equity_to', pct: e.target.value } })} style={{ width: 50 }} placeholder="%" />}
              <input value={r.plan_note} onChange={e => upd(i, { plan_note: e.target.value })} placeholder="说明，如按流动性卖出" /></td>
            <td><input value={r.source} onChange={e => upd(i, { source: e.target.value })} placeholder="如 合同 12.3" style={{ width: 100 }} /></td>
            <td><button className="btn sm" onClick={() => setRules(rules.filter((_, j) => j !== i))}>删除</button></td>
          </tr>))}</tbody>
      </table></div>
      <div className="row-acts" style={{ margin: '8px 0' }}><button className="btn sm" onClick={() => setRules([...rules, newRule()])}>添加规则</button></div>
      <div className="form">
        <label>生效日（空为今天）<input type="date" value={meta.effective_on} onChange={e => setMeta({ ...meta, effective_on: e.target.value })} /></label>
        <label>合同条款<input value={meta.clause} onChange={e => setMeta({ ...meta, clause: e.target.value })} placeholder="如 合同第十二条" /></label>
        <label className="wide">这一版的说明（必填）<input id="md-note" value={meta.note} onChange={e => setMeta({ ...meta, note: e.target.value })} placeholder="如 按合同首次录入 / 客户目标调整后收紧单票上限" /></label>
        <div className="wide row-acts"><button className="btn primary" onClick={save}>保存为新版本</button><span className="muted small">只追加：旧版本保留，可在版本历史中查看</span></div>
      </div>
    </div>
  )
}

// ---------- 事前试算 ----------

function PreCheck({ code }: { code: string }) {
  const { toast } = useApp()
  const [f, setF] = useState({ code: '', side: '买入', qty: '', price: '' })
  const [res, setRes] = useState<{ result: string; price: string; amount: string; name: string | null; items: { rule: string; result: string; text: string }[] } | null>(null)
  return (
    <div className="card" style={{ padding: 12, marginBottom: 10 }}>
      <div className="form">
        <label>证券代码<input id="pc-code" value={f.code} onChange={e => setF({ ...f, code: e.target.value.trim().toUpperCase() })} placeholder="如 600519.SH" /></label>
        <label>方向<select value={f.side} onChange={e => setF({ ...f, side: e.target.value })}><option>买入</option><option>卖出</option></select></label>
        <label>数量（股）<input id="pc-qty" value={f.qty} onChange={e => setF({ ...f, qty: e.target.value })} inputMode="numeric" /></label>
        <label>价格（空为现价）<input value={f.price} onChange={e => setF({ ...f, price: e.target.value })} inputMode="decimal" /></label>
        <div className="wide row-acts"><button className="btn" onClick={async () => {
          try { setRes(await api.post(`/products/${code}/check`, { code: f.code, side: f.side, qty: Number(f.qty), price: f.price || null })) } catch (e) { toast((e as Error).message); setRes(null) }
        }}>试算</button><span className="muted small">只检查，不下单；第 3 阶段下单前使用同一套检查</span></div>
      </div>
      {res && <div style={{ marginTop: 8 }}>
        <div>{f.side} {res.name ?? f.code} {Number(f.qty).toLocaleString()} 股 @ {res.price}，约 {money(res.amount)} 元：<span className={'pill ' + (res.result === '禁止' ? '紧急' : res.result === '需放行' || res.result === '资料不全' ? '需处理' : 'ok')}>{res.result}</span></div>
        <ul className="checks">{res.items.map((i, n) => <li key={n} className={i.result === '通过' ? 'ok' : 'bad'}><b>{i.rule}</b> {i.result} · {i.text}</li>)}</ul>
      </div>}
    </div>
  )
}

// ---------- 客户页 ----------

interface ClientDetail {
  client: { code: string; name: string; kind: string; risk_level: string | null; status: string; note: string }
  evidence: { kind: string; status: string; date?: string; expires_on?: string | null; ref?: string }[]
  evidence_log: { at: string; kind: string; date: string; expires_on: string | null; ref: string; by: string | null }[]
  products: { code: string; name: string; risk_level: string | null; signed_on: string; status: string; objective: Objective | null }[]
  pending: { code: string; name: string; objective: Objective }[]
}

export function ClientPage({ code }: { code: string }) {
  const { me, toast, refresh } = useApp()
  const [d, err, reload] = useData<ClientDetail>(`/clients/${encodeURIComponent(code)}`)
  const [ev, setEv] = useState({ kind: '风险测评', date: '', expires_on: '', ref: '' })
  const [adding, setAdding] = useState(false)
  if (!d) return <><Head kind="客户" title={code} /><Loading err={err} /></>
  const c = d.client
  const canEdit = me.role === '经理' || me.role === '运营'
  const issues = d.evidence.filter(e => e.status !== '有效')
  return (
    <>
      <Head kind={`客户 · ${c.kind}`} title={<>{c.name} <span className="muted num small">{c.code}</span></>} sub={<>风险等级 {c.risk_level ?? '未测评'} · {c.status}{c.note && ` · ${c.note}`}</>} />
      <div className="verdict">
        <div><div className="lab">适当性</div><div className="val">{issues.length ? <span className="pill 需处理">{issues.length} 项待补</span> : <span className="pill ok">齐全</span>}</div><div className="muted small">{issues.map(e => `${e.kind}${e.status}`).join('、') || '证据齐全且有效'}</div></div>
        <div><div className="lab">风险等级</div><div className="val num">{c.risk_level ?? '—'}</div><div className="muted small">来自最近一次风险测评</div></div>
        <div><div className="lab">名下委托</div><div className="val num">{d.products.filter(p => p.status === '存续').length}</div><div className="muted small">{d.pending.length ? `另有 ${d.pending.length} 份已填目标、待签约` : ''}</div></div>
      </div>
      <div className="dsec"><h4>适当性证据 <span className="right">{canEdit && <button className="btn sm" onClick={() => setAdding(!adding)}>{adding ? '收起' : '录入证据'}</button>}</span></h4>
        {adding && <div className="form" style={{ marginBottom: 10 }}>
          <label>类型<select id="ev-kind" value={ev.kind} onChange={e => setEv({ ...ev, kind: e.target.value })}>{d.evidence.map(e => <option key={e.kind}>{e.kind}</option>)}</select></label>
          <label>日期<input id="ev-date" type="date" value={ev.date} onChange={e => setEv({ ...ev, date: e.target.value })} /></label>
          <label>到期日{ev.kind === '风险测评' ? '（必填）' : '（可空）'}<input id="ev-exp" type="date" value={ev.expires_on} onChange={e => setEv({ ...ev, expires_on: e.target.value })} /></label>
          <label>单据说明<input id="ev-ref" value={ev.ref} onChange={e => setEv({ ...ev, ref: e.target.value })} placeholder="编号或存放位置" /></label>
          <div className="wide row-acts"><button className="btn primary" onClick={async () => {
            try { await api.post(`/clients/${code}/evidence`, { ...ev, expires_on: ev.expires_on || null }); toast('已录入'); setAdding(false); setEv({ kind: '风险测评', date: '', expires_on: '', ref: '' }); reload(); refresh() } catch (e) { toast((e as Error).message) }
          }}>保存</button><span className="muted small">只追加；同类型以最新一条为准</span></div>
        </div>}
        <table><thead><tr><th>类型</th><th>状态</th><th>日期</th><th>到期日</th><th>单据</th></tr></thead>
          <tbody>{d.evidence.map(e => <tr key={e.kind}><td>{e.kind}</td><td><span className={'pill ' + (e.status === '有效' ? 'ok' : e.status === '将到期' ? '需处理' : '紧急')}>{e.status}</span></td><td className="num">{e.date ?? '—'}</td><td className="num">{e.expires_on ?? '—'}</td><td className="small">{e.ref ?? ''}</td></tr>)}</tbody></table>
      </div>
      <div className="dsec"><h4>名下委托与目标</h4>
        {d.products.length || d.pending.length ? <ul className="tl">
          {d.products.map(p => <li key={p.code}><span className="when num">{p.signed_on}</span><span><a onClick={() => go('p', p.code)}>{p.name} {p.code}</a> <span className="muted">{p.risk_level ?? ''} · {p.status}</span><div className="small">{objText(p.objective)}</div></span></li>)}
          {d.pending.map(p => <li key={p.code}><span className="when">待签约</span><span><a onClick={() => go('p', p.code)}>{p.name} {p.code}</a><div className="small">{objText(p.objective)}</div></span></li>)}
        </ul> : <div className="muted">还没有委托。在委托页点「签约」，填写目标并通过检查后签约。</div>}
      </div>
      <div className="dsec"><h4>证据记录</h4>
        {d.evidence_log.length ? <ul className="tl">{d.evidence_log.map((l, i) => <li key={i}><span className="when num">{dt(l.at)}</span><span>{l.kind} {l.date}{l.expires_on && ` 至 ${l.expires_on}`} <span className="muted">{l.ref} · {l.by ?? ''}</span></span></li>)}</ul> : <div className="muted">没有记录。</div>}
      </div>
    </>
  )
}
