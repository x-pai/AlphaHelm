// 与服务端的 JSON API 交互。金额以字符串传输，界面只做格式化，不做浮点运算。

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
  }
}

async function req<T>(method: string, path: string, body?: unknown): Promise<T> {
  const r = await fetch(`/api${path}`, {
    method,
    credentials: 'same-origin',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await r.text()
  const data = text ? JSON.parse(text) : null
  if (!r.ok) throw new ApiError(r.status, data?.error ?? `请求失败（HTTP ${r.status}）`)
  return data as T
}

export const api = {
  get: <T,>(p: string) => req<T>('GET', p),
  post: <T,>(p: string, b: unknown = {}) => req<T>('POST', p, b),
  put: <T,>(p: string, b: unknown) => req<T>('PUT', p, b),
}

export interface Me { id: number; username: string; display_name: string; role: string }

export interface Alert {
  id: number; rule: string; object_kind: string; object_ref: string; level: string; category: string; title: string
  detail: { trigger?: string; accounts?: string; agent?: string; suggestion?: { code: string; qty: number; amount: string; short: boolean }[]; diag?: { what: string; cause: string; steps: string[]; rule: string } }
  roles: string[]; status: string; claimer: string | null; claimed: boolean; escalation: number
  escalate_due: { at: string; to: string } | null; opened_at: string; closed_at: string | null; close_reason: string | null
  subject: string; muted_until: string | null; mute_reason: string | null
}

export interface AgentBrief { code: string; name: string; online: boolean; stale: boolean; bridge_ok: boolean; last_hb: string | null; accounts: number }

export interface ProductSummary {
  code: string; name: string; kind: string; holder: string; custodian: string | null; account: string; status_text: string
  agent: { code: string; name: string; online: boolean; stale: boolean } | null
  data_state: string; last_report: string | null; report_age: number | null
  cash: string; market_value: string; asset: string; today_pnl: string; priced: boolean; units: string | null; nav_est: string | null
  positions: number; open_orders: number
  exec: { level: string; text: string }; keep: { level: string; text: string; nav: string | null; drawdown: string | null }
  risk_level: string | null; status: string
  custody: { date: string; nav: string; units: string } | null
}

export interface Overview {
  now: string; me: Me; agents: AgentBrief[]
  feed: { enabled: boolean; ok: boolean; fails: number; last_ok: string | null; last_error: string | null; fallback: boolean }
  products: ProductSummary[]; alerts: Alert[]; all_open: number; muted: number; total_asset: string
  custody: { latest: string | null; products: number; behind: number; due: string }
}

// ---------- 第 2 阶段：约定 ----------

export interface CashNeed { date: string; amount: string; note: string }
export interface Objective { target_return: string | null; term_end: string | null; max_drawdown: string | null; cash_needs: CashNeed[] | null; dividend_pref: string | null }
export type Level = '提示' | '确认' | '禁止'
export interface Rule {
  id: string; type: string; level: Level; source: string; plan: { kind: string; pct?: string }; plan_note: string
  limit?: string; industry?: string | null; codes?: string[]; industries?: string[]; line?: string
}
export interface Sell { code: string; qty: number; amount: string; short: boolean }
export interface Finding {
  rule_id: string; rule: string; level: Level; subject: string; name: string | null; value: string; limit: string; utilization: string | null
  breached: boolean; near: boolean; text: string; plan_note: string; suggestion: Sell[]
}
export interface Follow { model: string | null; model_name: string | null; model_version: number | null; weights: Record<string, string> | null; locked: string[]; excluded: string[]; drift: string | null }
export interface ModelInfo { code: string; name: string; version: number; note: string; created_at: string; total: string; weights: { code: string; name: string | null; weight: string }[]; followers: { product: string; name: string; drift: string | null }[] }
export interface Contract {
  risk_level: string | null; units: string | null; follow: Follow
  holders: { client: string; name: string; risk_level: string | null; signed_on: string; status: string; objective: Objective | null; objective_at: string | null }[]
  pending: { client: string; name: string; objective: Objective }[]
  mandate: { version: number; effective_on: string; clause: string; rules: Rule[]; note: string; created_at: string } | null
  versions: { version: number; effective_on: string; clause: string; rules: Rule[]; note: string; at: string; by: string | null }[]
  keep: { level: string; text: string; nav: string | null; peak_nav: string | null; drawdown: string | null; max_drawdown: string | null
    cash_gap: { need: string; cash: string; gap: string; earliest: string; days: number } | null; findings: Finding[] }
}
export interface SignItem { item: string; ok: boolean; text: string }
