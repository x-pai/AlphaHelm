// 第 5 阶段：客户月报。列表（按月份生成）→ 单份报告（可打印页面 + 经理观点 + 合规检查 + 发送）。
import { useEffect, useState } from 'react'
import { api } from './api'
import { go, useApp, useData } from './App'
import { Head, Loading } from './Pages'
import { dt } from './fmt'
import { AiButton } from './Assistant'

function prevMonth(): string {
  const d = new Date()
  d.setDate(1)
  d.setMonth(d.getMonth() - 1)
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}`
}

interface Row { id: number; period: string; product: string; product_name: string; client: string; client_name: string; status: string; checks_ok: boolean | null; sent_at: string | null }

export function ReportsPage({ selected }: { selected: string }) {
  const { me, toast } = useApp()
  const [period, setPeriod] = useState(prevMonth())
  const [list, err, reload] = useData<Row[]>(`/reports?period=${period}`)
  const can = me.role === '经理' || me.role === '运营'
  return (
    <section className="card">
      <div className="sec-h"><h2>客户报告</h2><span className="sub">数字由系统生成并冻结；经理补写观点；合规检查通过才能发送</span>
        <div className="right row-acts">
          <input type="month" value={period} onChange={e => setPeriod(e.target.value)} />
          {can && <button className="btn primary sm" onClick={async () => { try { const r = await api.post<{ made: number; kept_sent: number }>('/reports/generate', { period }); toast(`已生成 ${r.made} 份初稿${r.kept_sent ? `，${r.kept_sent} 份已发送的不变` : ''}`); reload() } catch (e) { toast((e as Error).message) } }}>生成初稿</button>}
          <a className="btn sm" href={`/api/reports/export?period=${period}`} target="_blank" rel="noreferrer">导出全部（HTML，可打印为 PDF）</a>
          <button className="btn sm" onClick={() => go('')}>返回首页</button></div></div>
      {!list ? <Loading err={err} /> : list.length === 0 ? <div className="empty">这个月还没有报告。点「生成初稿」为每位持有人生成一份。</div> :
        <div className="tw"><table>
          <thead><tr><th>委托</th><th>持有人</th><th>状态</th><th>合规检查</th></tr></thead>
          <tbody>{list.map(r => <tr key={r.id} className={'click' + (selected === String(r.id) ? ' sel' : '')} onClick={() => go('rp', String(r.id))}>
            <td>{r.product_name} <span className="muted num">{r.product}</span></td><td>{r.client_name} <span className="muted num">{r.client}</span></td>
            <td><span className={'pill ' + (r.status === '已发送' ? 'ok' : '关注')}>{r.status}</span>{r.sent_at && <span className="muted small"> {dt(r.sent_at)}</span>}</td>
            <td>{r.checks_ok == null ? <span className="muted">未检查</span> : r.checks_ok ? <span className="pill ok">通过</span> : <span className="pill 需处理">未通过</span>}</td></tr>)}</tbody></table></div>}
    </section>
  )
}

interface Detail { id: number; data: { period: string; product: { code: string; name: string }; client: { code: string; name: string }; notes: string[] }; view_text: string; status: string; checks: { item: string; ok: boolean; text: string }[] | null }

export function ReportDrawer({ id }: { id: string }) {
  const { me, toast, refresh } = useApp()
  const [d, err, reload] = useData<Detail>(`/reports/${id}`)
  const [view, setView] = useState<string | null>(null)
  const [checks, setChecks] = useState<Detail['checks']>(null)
  const [via, setVia] = useState('邮件')
  const [frame, setFrame] = useState(0)
  useEffect(() => { setView(null); setChecks(null) }, [id])
  if (!d) return <><Head kind="报告" title={`#${id}`} /><Loading err={err} /></>
  const text = view ?? d.view_text
  const cs = checks ?? d.checks
  const sent = d.status === '已发送'
  const pm = me.role === '经理'
  const save = async () => { try { await api.put(`/reports/${id}`, { view_text: text }); toast('已保存'); setFrame(f => f + 1); reload() } catch (e) { toast((e as Error).message) } }
  return (
    <>
      <Head kind={`客户报告 · ${d.data.period}`} title={<>{d.data.product.name} · {d.data.client.name}</>} sub={<><span className={'pill ' + (sent ? 'ok' : '关注')}>{d.status}</span> <a href={`/api/reports/${id}/html`} target="_blank" rel="noreferrer">在新窗口打开（可打印为 PDF）</a></>} />
      <div className="dsec"><h4>经理观点 {pm && !sent && <span className="right row-acts">
        <AiButton feature="起草" body={{ report_id: Number(id) }} label="请助理起草" onText={t => setView(t)} />
        <AiButton feature="审查" body={{ report_id: Number(id), text }} label="助理审查" />
      </span>}</h4>
        {pm && !sent ? <>
          <textarea id="rp-view" rows={6} style={{ width: '100%', font: 'inherit', padding: 8, border: '1px solid var(--line)', borderRadius: 7, background: 'var(--bg)', color: 'var(--ink)' }} value={text} onChange={e => setView(e.target.value)} placeholder="本月市场观点、组合操作的原因、下月计划。不要出现承诺收益、保本类用语。" />
          <div className="row-acts" style={{ marginTop: 6 }}><button className="btn" onClick={save}>保存</button>
            <button className="btn" onClick={async () => { await save(); try { const r = await api.post<{ ok: boolean; checks: Detail['checks'] }>(`/reports/${id}/check`); setChecks(r.checks) } catch (e) { toast((e as Error).message) } }}>合规检查</button></div>
        </> : <div style={{ whiteSpace: 'pre-wrap' }}>{text || <span className="muted">（未填写）</span>}</div>}
        {cs && <ul className="checks">{cs.map(c => <li key={c.item} className={c.ok ? 'ok' : 'bad'}>{c.ok ? '✓' : '✕'} <b>{c.item}</b> {c.text}</li>)}</ul>}
        {!sent && (me.role === '经理' || me.role === '运营') && <div className="row-acts" style={{ marginTop: 6 }}>
          <input value={via} onChange={e => setVia(e.target.value)} style={{ width: 120 }} placeholder="发送方式" />
          <button className="btn primary" onClick={async () => { try { await api.post(`/reports/${id}/send`, { via }); toast('已记录发送'); reload(); refresh() } catch (e) { toast((e as Error).message) } }}>标记为已发送</button>
          <span className="muted small">发送前会再做一次合规检查；目前只导出查看、记录发送，不自动发送</span></div>}
      </div>
      <div className="dsec"><h4>报告预览</h4>
        <iframe key={frame} title="报告预览" src={`/api/reports/${id}/html`} style={{ width: '100%', height: 900, border: '1px solid var(--line)', borderRadius: 8, background: '#fff' }} /></div>
    </>
  )
}
