// AI 助理的入口（不在关键路径上）：没配置或已关闭时按钮不显示，其他功能照常。
// 助理只产出草稿：解释只显示；起草、抽取要人「采用」后才进编辑框；翻译指令放进输入框，回车后仍走预览。
import { useState } from 'react'
import { api } from './api'
import { go, useApp, useData } from './App'
import { Head, Loading } from './Pages'
import { parseCommand } from './Trade'

export interface AiStatus { configured: boolean; enabled: boolean; model: string; backup: string | null; private: boolean; used_today: number; daily_tokens: number }

export function useAi(): AiStatus | null {
  const [s] = useData<AiStatus>('/ai/status')
  return s
}

const PATH: Record<string, string> = { 解释: '/ai/explain', 起草: '/ai/draft', 审查: '/ai/review', 抽取: '/ai/extract', 翻译指令: '/ai/command' }

export interface AiResult { text: string; model: string; unverified: string[]; checks?: { item: string; ok: boolean; text: string }[]; fields?: unknown; command?: string | null; error?: string }

export function AiResultView({ r, onUse, useLabel = '采用' }: { r: AiResult; onUse?: () => void; useLabel?: string }) {
  return (
    <div className="ai-out">
      <div className="ai-text">{r.text}</div>
      {r.unverified.length > 0 && <div className="note-err small">未核实的数字（数据里找不到）：{r.unverified.join('、')}。请核对后再用。</div>}
      {r.checks && r.checks.some(c => !c.ok) && <div className="note-err small">合规检查：{r.checks.filter(c => !c.ok).map(c => `${c.item}（${c.text}）`).join('；')}</div>}
      {r.error && <div className="note-err small">{r.error}</div>}
      <div className="muted small">助理 · {r.model} · 草稿，需人工确认{onUse && <> · <button className="btn sm" onClick={onUse}>{useLabel}</button></>}</div>
    </div>
  )
}

/** 调用一个助理功能，结果显示在按钮下方 */
export function AiButton({ feature, body, label, onText }: { feature: string; body: object; label: string; onText?: (t: string) => void }) {
  const s = useAi()
  const { toast } = useApp()
  const [r, setR] = useState<AiResult | null>(null)
  const [busy, setBusy] = useState(false)
  if (!s?.enabled) return null
  return (
    <span className="ai-wrap">
      <button className="btn sm ghost" disabled={busy} onClick={async () => {
        setBusy(true)
        try { setR(await api.post<AiResult>(PATH[feature], body)) } catch (e) { toast((e as Error).message) } finally { setBusy(false) }
      }}>✦ {busy ? '思考中…' : label}</button>
      {r && <div className="ai-pop"><AiResultView r={r} onUse={onText ? () => { onText(r.text); setR(null) } : undefined} /><button className="btn sm ghost" onClick={() => setR(null)}>关闭</button></div>}
    </span>
  )
}

/** 设置页：助理状态与总开关 */
export function AiSettings() {
  const { me, toast } = useApp()
  const [s, err, reload] = useData<AiStatus>('/ai/status')
  if (!s) return <div className="muted">{err ?? '加载中…'}</div>
  return (
    <div>
      <dl className="kv">
        <dt>状态</dt><dd>{!s.configured ? '没有配置（AI_BASE_URL）：助理不可用，其他功能照常' : s.enabled ? <span className="pill ok">已打开</span> : <span className="pill 需处理">已关闭</span>}</dd>
        <dt>模型</dt><dd className="num">{s.model}{s.backup && ` · 备用 ${s.backup}`}</dd>
        <dt>数据</dt><dd>{s.private ? '私有部署：可以发送客户姓名' : '非私有部署：客户姓名替换为编号'}；资金账号从不发送</dd>
        <dt>今日用量</dt><dd className="num">{s.used_today.toLocaleString()} / {s.daily_tokens.toLocaleString()}</dd>
      </dl>
      {s.configured && me.role === '经理' && <div style={{ marginTop: 10 }}><button className={'btn ' + (s.enabled ? 'danger' : 'primary')} onClick={async () => { try { await api.post('/ai/switch', { on: !s.enabled }); toast(s.enabled ? '助理已关闭，其他功能照常' : '助理已打开'); reload() } catch (e) { toast((e as Error).message) } }}>{s.enabled ? '关闭助理' : '打开助理'}</button></div>}
      <p className="muted small">助理只能读你能看到的数据，只产出草稿；数字溯源检查会标出数据里找不到的数字；每次调用都有记录。</p>
    </div>
  )
}

/** 页头「助理」打开的面板：一句话翻译成指令，并说明助理在其他地方的用法 */
export function AssistantPanel() {
  const { me, toast, openTrade } = useApp()
  const s = useAi()
  const [text, setText] = useState('')
  const [r, setR] = useState<AiResult | null>(null)
  const [busy, setBusy] = useState(false)
  const pm = me.role === '经理'
  if (!s) return <><Head kind="助理" title="助理" /><Loading err={null} /></>
  if (!s.enabled) return <><Head kind="助理" title="助理" /><div className="dsec muted">{s.configured ? '助理已关闭。经理可以在「设置 → 助理」里打开。' : '没有配置 AI 接口（AI_BASE_URL），助理不可用，其他功能照常。'}</div></>
  const translate = async () => {
    setBusy(true); setR(null)
    try { setR(await api.post<AiResult>('/ai/command', { text })) } catch (e) { toast((e as Error).message) } finally { setBusy(false) }
  }
  return (
    <>
      <Head kind="助理" title="助理" sub={<span className="muted small">{s.model}{s.backup ? `（备用 ${s.backup}）` : ''} · 今日用量 {s.used_today.toLocaleString()} / {s.daily_tokens.toLocaleString()} tokens</span>} />
      {pm && <div className="dsec"><h4>用一句话说要做什么</h4>
        <textarea rows={3} value={text} onChange={e => setText(e.target.value)} placeholder="例如：把 P10 减仓三成；P09 的中国银行全部卖掉；所有产品按 S1 调仓" style={{ width: '100%', font: 'inherit', padding: 8, border: '1px solid var(--line)', borderRadius: 7, background: 'var(--bg)', color: 'var(--ink)' }}
          onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && text.trim()) translate() }} />
        <div className="row-acts" style={{ marginTop: 6 }}><button className="btn primary" disabled={busy || !text.trim()} onClick={translate}>✦ {busy ? '翻译中…' : '翻译成指令'}</button><span className="muted small">助理只翻译，不会下单；生成预览后仍要你确认</span></div>
        {r && <div style={{ marginTop: 10 }}>
          <AiResultView r={r} />
          {r.command && <div className="row-acts" style={{ marginTop: 6 }}><code className="num">{r.command}</code>
            <button className="btn" onClick={() => parseCommand(r.command!).then(x => { if (typeof x === 'string') toast(x); else if (x) openTrade(x); else toast('指令格式不对') }).catch(e => toast((e as Error).message))}>生成预览</button></div>}
        </div>}
      </div>}
      <div className="dsec"><h4>助理还在这些地方</h4>
        <ul className="plain">
          <li><b>预警</b>：每条预警上的「✦ 解释」，说明原因和处理步骤</li>
          <li><b>报告</b>：「✦ 请助理起草」经理观点，「✦ 助理审查」合规用语</li>
          <li><b>Mandate</b>：签署时从合同文本提取条款，采用后再人工核对</li>
          <li><b>搜索框</b>：输入一句话后按 Tab，翻译成指令（经理）</li>
        </ul>
        <p className="muted small">助理只出草稿。每个数字都和系统数据核对，找不到来源的会标出来；资金账号不会发给 AI{s.private ? '' : '，投资者姓名也不会发送（非私有部署）'}。</p>
      </div>
    </>
  )
}

/** 页头按钮：助理可用时显示 */
export function AiHeaderButton() {
  const s = useAi()
  if (!s?.enabled) return null
  return <button className="btn sm" onClick={() => go('ai')}>✦ 助理</button>
}
