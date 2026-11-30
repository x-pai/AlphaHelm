// 输入框的「查」：固定查询的结果表；每行点开对象页
import { go, useData } from './App'
import { Loading } from './Pages'

interface Res { title: string; columns: string[]; rows: { cells: string[]; go: [string, string] }[] }

export const QUERIES = ['接近上限', '越界', '执行不到位']
export const isQuery = (q: string) => QUERIES.includes(q.trim()) || /\S+\s*的账户$/.test(q.trim()) || /\S+\s*的委托$/.test(q.trim())

export function QueryPage({ q }: { q: string }) {
  const [d, err] = useData<Res>(`/query?q=${encodeURIComponent(q)}`)
  return (
    <section className="card">
      <div className="sec-h"><h2>查：{d?.title ?? q}</h2><span className="sub">{d ? `${d.rows.length} 行` : ''}</span>
        <div className="right row-acts">{QUERIES.map(x => <button key={x} className={'chip' + (x === q ? ' on' : '')} onClick={() => go('q', x)}>{x}</button>)}<button className="btn sm" onClick={() => go('')}>返回首页</button></div></div>
      {!d ? <Loading err={err} /> : d.rows.length === 0 ? <div className="empty">没有结果。</div> :
        <div className="tw"><table>
          <thead><tr>{d.columns.map(c => <th key={c}>{c}</th>)}</tr></thead>
          <tbody>{d.rows.map((r, i) => <tr key={i} className="click" onClick={() => go(r.go[0] as 'p', r.go[1])}>{r.cells.map((c, j) => <td key={j} className={j === 0 ? 'nw' : ''}>{c}</td>)}</tr>)}</tbody>
        </table></div>}
    </section>
  )
}
