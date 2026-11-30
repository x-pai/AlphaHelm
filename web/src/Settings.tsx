import { useState } from 'react'
import { api, type ModelInfo, type Overview } from './api'
import { go, useApp, useData } from './App'
import { dt, money } from './fmt'
import { AiSettings } from './Assistant'

const TABS: [string, string][] = [['products', '产品'], ['clients', '客户'], ['models', '模型'], ['agents', 'C 端'], ['users', '用户'], ['brand', '品牌'], ['ai', '助理'], ['me', '我的账号'], ['audit', '审计日志']]

export default function Settings({ tab }: { tab: string }) {
  const [main, sub] = tab.split('/')
  return (
    <section className="card">
      <div className="sec-h"><h2>设置</h2>
        <div className="filters" style={{ padding: 0 }}>{TABS.map(([k, l]) => <button key={k} className={'chip' + (main === k ? ' on' : '')} onClick={() => go('settings', k)}>{l}</button>)}</div>
        <div className="right"><button className="btn sm" onClick={() => go('')}>返回首页</button></div>
      </div>
      <div style={{ padding: '0 16px 16px' }}>
        {main === 'products' && <Products edit={sub} />}
        {main === 'clients' && <Clients />}
        {main === 'models' && <Models />}
        {main === 'agents' && <Agents />}
        {main === 'users' && <Users />}
        {main === 'brand' && <BrandSettings />}
        {main === 'ai' && <AiSettings />}
        {main === 'me' && <MyAccount />}
        {main === 'audit' && <Audit />}
      </div>
    </section>
  )
}

interface PForm { code: string; name: string; kind: string; holder: string; custodian: string; fund_account: string; agent_code: string; units: string; status: string; risk_level: string }
const blank: PForm = { code: '', name: '', kind: '一对一', holder: '', custodian: '', fund_account: '', agent_code: '', units: '', status: '存续', risk_level: '' }

function Products({ edit }: { edit?: string }) {
  const { toast, refresh } = useApp()
  const [ov] = useData<Overview>('/overview')
  const [detail] = useData<{ product: PForm & { account: string }; agent: { code: string } | null }>(edit ? `/products/${edit}` : null)
  const [f, setF] = useState<PForm | null>(null)
  const form: PForm | null = f ?? (edit && detail ? { ...blank, ...detail.product, fund_account: '', agent_code: detail.agent?.code ?? '', units: detail.product.units ?? '', custodian: detail.product.custodian ?? '', risk_level: detail.product.risk_level ?? '' } : null)
  const set = (k: keyof PForm) => (e: { target: { value: string } }) => setF({ ...(form ?? blank), [k]: e.target.value })
  const save = async () => {
    if (!form) return
    const body = { ...form, units: form.units || null, fund_account: form.fund_account || null, custodian: form.custodian || null }
    try {
      if (edit) await api.put(`/products/${edit}`, body); else await api.post('/products', body)
      toast(edit ? '已保存' : '已新建'); setF(null); refresh(); go('settings', 'products')
    } catch (e) { toast((e as Error).message) }
  }
  return (
    <>
      {form ? (
        <div className="card" style={{ padding: 12, marginBottom: 12 }}>
          <div className="form">
            <label>代码<input id="pf-code" value={form.code} onChange={set('code')} disabled={!!edit} placeholder="如 P09" /></label>
            <label>名称<input id="pf-name" value={form.name} onChange={set('name')} /></label>
            <label>类型<select id="pf-kind" value={form.kind} onChange={set('kind')}><option>一对一</option><option>多人</option></select></label>
            <label>持有人<input id="pf-holder" value={form.holder} onChange={set('holder')} placeholder="一对一：客户；多人：如 3 位持有人" /></label>
            <label>托管行<input id="pf-cust" value={form.custodian} onChange={set('custodian')} /></label>
            <label>资金账号{edit && <span className="muted">（留空表示不修改：{detail?.product.account}）</span>}<input id="pf-acct" value={form.fund_account} onChange={set('fund_account')} autoComplete="off" /></label>
            <label>所在 C 端<select id="pf-agent" value={form.agent_code} onChange={set('agent_code')}><option value="">（未绑定）</option>{ov?.agents.map(a => <option key={a.code} value={a.code}>{a.code} {a.name}</option>)}</select></label>
            <label>风险等级<select id="pf-risk" value={form.risk_level} onChange={set('risk_level')}><option value="">（未设置）</option>{['R1', 'R2', 'R3', 'R4', 'R5'].map(r => <option key={r}>{r}</option>)}</select></label>
            <label>份额（以 TA 为准）<input id="pf-units" value={form.units} onChange={set('units')} inputMode="decimal" /></label>
            {edit && <label>状态<select id="pf-status" value={form.status} onChange={set('status')}><option>存续</option><option>清盘</option></select></label>}
            <div className="wide row-acts"><button className="btn primary" onClick={save}>{edit ? '保存' : '新建'}</button><button className="btn" onClick={() => { setF(null); go('settings', 'products') }}>取消</button>
              <span className="muted small">修改记入审计日志；资金账号在界面和日志里都脱敏显示。</span></div>
          </div>
        </div>
      ) : <div style={{ marginBottom: 10 }}><button className="btn primary" onClick={() => setF({ ...blank })}>新建产品</button></div>}
      <div className="tw"><table>
        <thead><tr><th>代码</th><th>名称</th><th>类型</th><th>持有人</th><th>C 端</th><th className="r">资产（估算）</th><th></th></tr></thead>
        <tbody>{ov?.products.map(p => (
          <tr key={p.code}><td className="num">{p.code}</td><td>{p.name}</td><td>{p.kind}</td><td>{p.holder}</td><td className="num">{p.agent?.code ?? '—'}</td><td className="r num">{money(p.asset)}</td>
            <td><button className="btn sm" onClick={() => { setF(null); go('settings', `products/${p.code}`) }}>编辑</button></td></tr>))}</tbody>
      </table></div>
    </>
  )
}

function Models() {
  const { toast, me, openTrade } = useApp()
  const [list, err, reload] = useData<ModelInfo[]>('/models')
  const [f, setF] = useState<{ code: string; name: string; note: string; rows: { code: string; weight: string }[] } | null>(null)
  const pm = me.role === '经理'
  if (!list) return <div className="muted">{err ?? '加载中…'}</div>
  const total = f ? f.rows.reduce((s, r) => s + (Number(r.weight) || 0), 0) : 0
  return (
    <>
      {pm && !f && <div style={{ marginBottom: 10 }}><button className="btn primary" onClick={() => setF({ code: '', name: '', note: '', rows: [{ code: '', weight: '' }] })}>新建模型</button></div>}
      {f && <div className="card" style={{ padding: 12, marginBottom: 12 }}>
        <div className="form">
          <label>代码<input value={f.code} onChange={e => setF({ ...f, code: e.target.value })} placeholder="如 S1" /></label>
          <label>名称<input value={f.name} onChange={e => setF({ ...f, name: e.target.value })} placeholder="如 红利低波" /></label>
          <label className="wide">这一版的说明（必填）<input value={f.note} onChange={e => setF({ ...f, note: e.target.value })} placeholder="如 季度调仓：加银行、减电力" /></label>
          <div className="wide">{f.rows.map((r, i) => <div key={i} className="row-acts" style={{ marginBottom: 4 }}>
            <input value={r.code} placeholder="600519.SH" onChange={e => setF({ ...f, rows: f.rows.map((x, j) => j === i ? { ...x, code: e.target.value.trim().toUpperCase() } : x) })} />
            <input value={r.weight} placeholder="权重 %" inputMode="decimal" style={{ width: 80 }} onChange={e => setF({ ...f, rows: f.rows.map((x, j) => j === i ? { ...x, weight: e.target.value } : x) })} />
            <button className="btn sm" onClick={() => setF({ ...f, rows: f.rows.filter((_, j) => j !== i) })}>删除</button></div>)}
            <button className="btn sm" onClick={() => setF({ ...f, rows: [...f.rows, { code: '', weight: '' }] })}>添加证券</button>
            <span className={'small ' + (total > 100 ? 'note-err' : 'muted')}> 合计 {total.toFixed(2)}%，其余为现金</span></div>
          <div className="wide row-acts"><button className="btn primary" onClick={async () => {
            try { const r = await api.post<{ version: number }>('/models', { code: f.code, name: f.name, note: f.note, weights: Object.fromEntries(f.rows.filter(r => r.code && r.weight).map(r => [r.code, r.weight])) }); toast(`已保存 v${r.version}`); setF(null); reload() } catch (e) { toast((e as Error).message) }
          }}>保存为新版本</button><button className="btn" onClick={() => setF(null)}>取消</button></div>
        </div>
      </div>}
      {list.length === 0 && <div className="muted">还没有模型组合。</div>}
      {list.map(m => <div key={m.code} className="card" style={{ padding: 12, marginBottom: 10 }}>
        <div className="row-acts"><b>{m.code} {m.name}</b><span className="muted small">v{m.version} · {m.note} · 合计 {m.total}%</span>
          <span style={{ marginLeft: 'auto' }} className="row-acts">{pm && m.followers.length > 0 && <button className="btn sm primary" onClick={() => {
            const w = Object.fromEntries(m.weights.map(x => [x.code, x.weight]))
            openTrade({ kind: '模型调仓', instruction: `调仓 ${m.code}（${m.followers.length} 份委托）`, items: m.followers.map(p => ({ product: p.product, target: { kind: 'weights', weights: w } })) })
          }}>调仓全部跟随委托</button>}
            {pm && <button className="btn sm" onClick={() => setF({ code: m.code, name: m.name, note: '', rows: m.weights.map(x => ({ code: x.code, weight: x.weight })) })}>新版本</button>}</span></div>
        <div className="small" style={{ marginTop: 6 }}>{m.weights.map(x => `${x.name ?? x.code} ${x.weight}%`).join(' · ')}</div>
        <div className="small muted" style={{ marginTop: 4 }}>跟随：{m.followers.length ? m.followers.map(p => `${p.product}（偏离 ${p.drift ?? '—'}）`).join('、') : '无'}</div>
      </div>)}
    </>
  )
}

function Clients() {
  const { toast, me } = useApp()
  const [list, err, reload] = useData<{ code: string; name: string; kind: string; risk_level: string | null; status: string; evidence_issues: string[]; products: string[] }[]>('/clients')
  const [f, setF] = useState({ code: '', name: '', kind: '个人', risk_level: '', note: '' })
  const can = me.role === '经理' || me.role === '运营'
  if (!list) return <div className="muted">{err ?? '加载中…'}</div>
  return (
    <>
      {can && <div className="form" style={{ marginBottom: 12 }}>
        <label>编号<input id="cl-code" value={f.code} onChange={e => setF({ ...f, code: e.target.value })} placeholder="如 C009" /></label>
        <label>姓名或名称<input id="cl-name" value={f.name} onChange={e => setF({ ...f, name: e.target.value })} /></label>
        <label>类型<select value={f.kind} onChange={e => setF({ ...f, kind: e.target.value })}><option>个人</option><option>机构</option></select></label>
        <label>风险等级<select id="cl-risk" value={f.risk_level} onChange={e => setF({ ...f, risk_level: e.target.value })}><option value="">（未测评）</option>{['C1', 'C2', 'C3', 'C4', 'C5'].map(r => <option key={r}>{r}</option>)}</select></label>
        <label className="wide">备注<input value={f.note} onChange={e => setF({ ...f, note: e.target.value })} placeholder="不要录入身份证号等敏感信息" /></label>
        <div className="row-acts wide"><button className="btn primary" onClick={async () => {
          try { await api.post('/clients', f); toast('已新建；下一步在客户页录入适当性证据'); setF({ code: '', name: '', kind: '个人', risk_level: '', note: '' }); reload() } catch (e) { toast((e as Error).message) }
        }}>新建客户</button></div>
      </div>}
      <table><thead><tr><th>编号</th><th>名称</th><th>等级</th><th>状态</th><th>适当性</th><th>委托</th></tr></thead>
        <tbody>{list.map(c => <tr key={c.code} className="click" onClick={() => go('c', c.code)}><td className="num">{c.code}</td><td>{c.name} <span className="muted small">{c.kind}</span></td><td className="num">{c.risk_level ?? '—'}</td><td>{c.status}</td>
          <td>{c.evidence_issues.length ? <span className="small note-err">{c.evidence_issues.join('、')}</span> : <span className="pill ok">齐全</span>}</td><td className="num small">{c.products.join('、') || '—'}</td></tr>)}</tbody></table>
    </>
  )
}

function Agents() {
  const { toast, refresh, me } = useApp()
  const [ov] = useData<Overview>('/overview')
  const [f, setF] = useState({ code: '', name: '' })
  const [token, setToken] = useState<{ code: string; token: string } | null>(null)
  const can = me.role === '经理' || me.role === '交易员'
  return (
    <>
      {can && <div className="form" style={{ marginBottom: 12 }}>
        <label>编号<input id="ag-code" value={f.code} onChange={e => setF({ ...f, code: e.target.value })} placeholder="如 TRD-04" /></label>
        <label>名称<input id="ag-name" value={f.name} onChange={e => setF({ ...f, name: e.target.value })} placeholder="如 交易机 D" /></label>
        <div className="row-acts" style={{ alignSelf: 'end' }}><button className="btn primary" onClick={async () => {
          try { const r = await api.post<{ token: string }>('/agents', f); setToken({ code: f.code, token: r.token }); setF({ code: '', name: '' }); refresh() } catch (e) { toast((e as Error).message) }
        }}>新建 C 端</button></div>
      </div>}
      {token && <div style={{ marginBottom: 12 }}><div className="small">{token.code} 的令牌（只显示这一次）：</div><div className="secret">{token.token}</div>
        <div className="small muted" style={{ marginTop: 4 }}>在交易机上设置环境变量 ALPHAHELM_AGENT_TOKEN，配置文件里写编号、服务端地址、接口桥地址和资金账号。</div></div>}
      <table><thead><tr><th>编号</th><th>名称</th><th>状态</th><th className="r">账户</th></tr></thead>
        <tbody>{ov?.agents.map(a => <tr key={a.code} className="click" onClick={() => go('a', a.code)}><td className="num">{a.code}</td><td>{a.name}</td><td>{a.online ? <span className="pill ok">在线</span> : <span className="pill 紧急">{a.last_hb ? '断线' : '从未连接'}</span>}</td><td className="r num">{a.accounts}</td></tr>)}</tbody></table>
    </>
  )
}

function Users() {
  const { toast, me } = useApp()
  const [list, err, reload] = useData<{ id: number; username: string; display_name: string; role: string; active: boolean; locked_until: string | null }[]>(me.role === '经理' ? '/users' : null)
  const [f, setF] = useState({ username: '', display_name: '', role: '交易员', password: '' })
  if (me.role !== '经理') return <div className="muted">只有经理可以管理用户。</div>
  if (!list) return <div className="muted">{err ?? '加载中…'}</div>
  const roles = ['经理', '风控', '交易员', '运营', '只读']
  return (
    <>
      <div className="form" style={{ marginBottom: 12 }}>
        <label>用户名<input id="u-name" value={f.username} onChange={e => setF({ ...f, username: e.target.value })} /></label>
        <label>显示名<input id="u-disp" value={f.display_name} onChange={e => setF({ ...f, display_name: e.target.value })} /></label>
        <label>角色<select id="u-role" value={f.role} onChange={e => setF({ ...f, role: e.target.value })}>{roles.map(r => <option key={r}>{r}</option>)}</select></label>
        <label>初始密码（至少 10 位）<input id="u-pass" type="password" value={f.password} onChange={e => setF({ ...f, password: e.target.value })} autoComplete="new-password" /></label>
        <div className="row-acts" style={{ alignSelf: 'end' }}><button className="btn primary" onClick={async () => { try { await api.post('/users', f); toast('已新建'); setF({ username: '', display_name: '', role: '交易员', password: '' }); reload() } catch (e) { toast((e as Error).message) } }}>新建用户</button></div>
      </div>
      <table><thead><tr><th>用户名</th><th>显示名</th><th>角色</th><th>状态</th></tr></thead>
        <tbody>{list.map(u => (
          <tr key={u.id}><td className="num">{u.username}</td><td>{u.display_name}</td>
            <td><select value={u.role} disabled={u.id === me.id} onChange={async e => { try { await api.put(`/users/${u.id}`, { role: e.target.value }); toast('已修改角色'); reload() } catch (x) { toast((x as Error).message) } }}>{roles.map(r => <option key={r}>{r}</option>)}</select></td>
            <td className="row-acts">{u.id === me.id ? <span className="muted">当前用户</span> : <>
              <button className="btn sm" onClick={async () => { await api.put(`/users/${u.id}`, { active: !u.active }); reload() }}>{u.active ? '停用' : '启用'}</button>
              {u.locked_until && <><span className="pill 需处理">锁定到 {dt(u.locked_until)}</span><button className="btn sm" onClick={async () => { await api.put(`/users/${u.id}`, { unlock: true }); toast('已解锁'); reload() }}>解锁</button></>}
              <button className="btn sm ghost" onClick={async () => { const p = window.prompt?.(`为 ${u.display_name} 设置新密码（至少 10 位），对方登录后请自行修改`); if (!p) return; try { await api.put(`/users/${u.id}`, { password: p }); toast('已重置，对方其他设备上的登录已失效'); reload() } catch (e) { toast((e as Error).message) } }}>重置密码</button></>}</td></tr>))}</tbody></table>
    </>
  )
}

function MyAccount() {
  const { me, toast } = useApp()
  const [f, setF] = useState({ old: '', new: '', again: '' })
  return (
    <div style={{ maxWidth: 420 }}>
      <dl className="kv"><dt>用户名</dt><dd className="num">{me.username}</dd><dt>角色</dt><dd>{me.role}</dd></dl>
      <div className="form" style={{ marginTop: 12 }}>
        <label className="wide">原密码<input type="password" value={f.old} onChange={e => setF({ ...f, old: e.target.value })} autoComplete="current-password" /></label>
        <label className="wide">新密码（至少 10 位）<input type="password" value={f.new} onChange={e => setF({ ...f, new: e.target.value })} autoComplete="new-password" /></label>
        <label className="wide">再输一次<input type="password" value={f.again} onChange={e => setF({ ...f, again: e.target.value })} autoComplete="new-password" /></label>
        <div className="wide row-acts"><button className="btn primary" disabled={!f.old || f.new.length < 10 || f.new !== f.again} onClick={async () => {
          try { await api.post('/me/password', { old: f.old, new: f.new }); toast('密码已修改，其他设备上的登录已失效'); setF({ old: '', new: '', again: '' }) } catch (e) { toast((e as Error).message) }
        }}>修改密码</button>{f.again && f.new !== f.again && <span className="note-err small">两次输入不一致</span>}</div>
      </div>
      <p className="muted small">密码连续输错 5 次，账号锁定 15 分钟；经理可以在「用户」里解锁或重置密码。</p>
    </div>
  )
}

interface Brand { company: string; short_name: string; reg_no: string; contact: string; footer: string; accent: string; logo: string }

function BrandSettings() {
  const { me, toast } = useApp()
  const [b0, err, reload] = useData<Brand>('/brand')
  const [f, setF] = useState<Brand | null>(null)
  const b = f ?? b0
  if (!b) return <div className="muted">{err ?? '加载中…'}</div>
  const pm = me.role === '经理'
  const set = (k: keyof Brand, v: string) => setF({ ...b, [k]: v })
  const pick = (file: File | undefined) => {
    if (!file) return
    if (!/^image\/(png|jpeg|svg\+xml|webp)$/.test(file.type)) { toast('logo 只支持 PNG、JPG、SVG、WebP'); return }
    if (file.size > 300 * 1024) { toast('logo 文件太大（上限 300 KB）'); return }
    const r = new FileReader()
    r.onload = () => set('logo', String(r.result))
    r.readAsDataURL(file)
  }
  return (
    <div className="brand-set">
      <div style={{ minWidth: 0 }}>
        <p className="muted small" style={{ marginTop: 0 }}>客户看到的材料（月报及导出文件）上显示管理人的名称、logo 和联系方式。这里只有经理能修改，改动记入审计日志。</p>
        <div className="form">
          <label className="wide">管理人全称<input value={b.company} disabled={!pm} onChange={e => set('company', e.target.value)} placeholder="例如：某某私募基金管理有限公司" /></label>
          <label>简称<input value={b.short_name} disabled={!pm} onChange={e => set('short_name', e.target.value)} /></label>
          <label>基金业协会登记编号<input value={b.reg_no} disabled={!pm} onChange={e => set('reg_no', e.target.value)} placeholder="P10xxxxx" /></label>
          <label className="wide">联系方式<input value={b.contact} disabled={!pm} onChange={e => set('contact', e.target.value)} placeholder="客服电话、邮箱、办公地址" /></label>
          <label className="wide">页脚声明（显示在风险提示之后，可留空）<textarea rows={3} value={b.footer} disabled={!pm} onChange={e => set('footer', e.target.value)} /></label>
          <label>报告主色<span className="row-acts"><input type="color" value={b.accent || '#2457c5'} disabled={!pm} onChange={e => set('accent', e.target.value)} style={{ width: 44, padding: 2 }} /><span className="num muted">{b.accent || '默认'}</span>{b.accent && pm && <button className="btn sm" onClick={() => set('accent', '')}>恢复默认</button>}</span></label>
          <label>logo（PNG、SVG 等，300 KB 以内）<span className="row-acts">{pm && <input type="file" accept="image/png,image/jpeg,image/svg+xml,image/webp" onChange={e => pick(e.target.files?.[0])} />}{b.logo && pm && <button className="btn sm" onClick={() => set('logo', '')}>移除</button>}</span></label>
        </div>
        {pm && <div className="row-acts" style={{ marginTop: 12 }}>
          <button className="btn primary" disabled={!f} onClick={async () => { try { await api.put('/brand', b); toast('已保存，新打开的报告会使用新的品牌信息'); setF(null); reload() } catch (e) { toast((e as Error).message) } }}>保存</button>
          {f && <button className="btn" onClick={() => setF(null)}>放弃修改</button>}</div>}
      </div>
      <div className="brand-preview" style={{ ['--bacc' as string]: b.accent || '#2457c5' }}>
        <div className="muted small">报告抬头预览</div>
        <div className="bp-head">{b.logo && <img src={b.logo} alt="" />}<div><b>{b.company || '（管理人全称）'}</b>{b.reg_no && <div className="muted small">基金业协会登记编号 {b.reg_no}</div>}</div></div>
        <div className="bp-h2">目标完成情况</div>
        <div className="muted small">……</div>
        <div className="bp-foot muted small">{[b.company, b.contact].filter(Boolean).join(' · ')}{b.footer && <div style={{ whiteSpace: 'pre-wrap' }}>{b.footer}</div>}</div>
      </div>
    </div>
  )
}

function Audit() {
  const [list, err] = useData<{ at: string; by: string | null; object: string; action: string; before: unknown; after: unknown }[]>('/audit')
  if (!list) return <div className="muted">{err ?? '加载中…'}</div>
  return (
    <div className="tw"><table><thead><tr><th>时间</th><th>操作人</th><th>对象</th><th>动作</th><th>修改后</th></tr></thead>
      <tbody>{list.map((a, i) => <tr key={i}><td className="num nw">{dt(a.at)}</td><td>{a.by ?? '系统'}</td><td className="num">{a.object}</td><td>{a.action}</td><td className="small muted" style={{ maxWidth: 420, wordBreak: 'break-all' }}>{a.after ? JSON.stringify(a.after) : ''}</td></tr>)}</tbody></table></div>
  )
}
