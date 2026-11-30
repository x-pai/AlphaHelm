// 格式化：只做字符串层面的千分位和单位换算，不把金额转成浮点再计算。

export function money(s: string | null | undefined, dp = 2): string {
  if (s == null || s === '') return '—'
  const neg = s.startsWith('-')
  const [i, f = ''] = (neg ? s.slice(1) : s).split('.')
  const int = i.replace(/\B(?=(\d{3})+(?!\d))/g, ',')
  const frac = dp > 0 ? '.' + (f + '0'.repeat(dp)).slice(0, dp) : ''
  return (neg ? '−' : '') + int + frac
}

/** 以「万」为单位显示（只用于概览展示，精确值在明细里） */
export function wan(s: string | null | undefined): string {
  if (s == null || s === '') return '—'
  const n = Number(s) / 1e4
  return n.toLocaleString('zh-CN', { maximumFractionDigits: n >= 100 || n <= -100 ? 0 : 1 }) + ' 万'
}

export function signClass(s: string | number | null | undefined): string {
  const n = Number(s)
  return n > 0 ? 'up' : n < 0 ? 'down' : ''
}

export function signed(s: string | null | undefined, unit = ''): string {
  if (s == null || s === '') return '—'
  const n = Number(s)
  return (n > 0 ? '+' : '') + money(s) + unit
}

export function pct(s: string | null | undefined): string {
  if (s == null || s === '') return '—'
  const n = Number(s)
  return (n > 0 ? '+' : n < 0 ? '−' : '') + Math.abs(n).toFixed(2) + '%'
}

const tz = { timeZone: 'Asia/Shanghai', hour12: false } as const

export function hms(iso: string | null | undefined): string {
  if (!iso) return '—'
  return new Date(iso).toLocaleTimeString('zh-CN', tz)
}

export function dt(iso: string | null | undefined): string {
  if (!iso) return '—'
  const d = new Date(iso)
  return d.toLocaleDateString('zh-CN', { ...tz, month: '2-digit', day: '2-digit' }) + ' ' + d.toLocaleTimeString('zh-CN', tz)
}

export function dur(sec: number): string {
  sec = Math.max(0, Math.round(sec))
  const h = Math.floor(sec / 3600), m = Math.floor(sec / 60) % 60, s = sec % 60
  return h ? `${h} 小时 ${m} 分` : m ? `${m} 分 ${s} 秒` : `${s} 秒`
}

export const LEVEL_RANK: Record<string, number> = { 紧急: 0, 需处理: 1, 待审批: 2, 关注: 3, 知会: 4, 正常: 5 }
