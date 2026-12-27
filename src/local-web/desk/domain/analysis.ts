/** D28 分析合同独立校验；原始分析失效不阻塞有效的原播放数据。 */
import type { PublishedAnalysis } from './analysisPublished/types'

export const ANALYSIS_SCHEMA_VERSION = 'wbr.analysis/v1'
export const ANALYSIS_LIMITS = { facts: 200_000, bytes: 64 * 1024 * 1024, depth: 16, nodes: 6_000_000, diagnostics: 128 } as const
const CHANNELS = ['damage_received', 'cumulative_enemy', 'cumulative_spot', 'cumulative_agro', 'hp', 'max_hp', 'regenerated_health', 'regeneration_health', 'battle_result'] as const
const DIAGNOSTICS = ['observed_input_only', 'observation_limited', 'missing_self_object', 'missing_channel', 'parser_truncated', 'budget_exceeded', 'unverified_build', 'cumulative_reset', 'missing_battle_result', 'attribution_unverified', 'invalid_input', 'clock_regression']
type Channel = typeof CHANNELS[number]
type RecordValue = Record<string, unknown>
export interface AnalysisStamp { t_s: number; record_index: number; sub_index: number }
export interface AnalysisFact {
  id: string
  source: { record_index: number; field: string; sub_index: number }
  available_at: AnalysisStamp
  object_id?: string | null
  actor_object_id?: string | null
  kind: string
  value?: number | null
  category?: string | null
  weapon?: string | null
  statistic_state?: 'first_observed' | 'new_weapon_observed' | 'observed' | 'reset_observed' | null
  count?: number | null
}
export interface AnalysisEnvelope {
  schema_version: typeof ANALYSIS_SCHEMA_VERSION
  source_id: string
  generation_state: 'partial' | 'unavailable'
  channels: { channel: Channel; availability: string }[]
  facts: AnalysisFact[]
  metrics: []
  revisions: []
  diagnostics: { code: string; channel?: Channel | null }[]
  result_available_at?: AnalysisStamp | null
}
export interface AnalysisState {
  /** v1 四态 + v2 机械解码的 `wire_checked`／预算不足 `indeterminate`。 */
  status: 'partial' | 'unavailable' | 'unsupported' | 'invalid' | 'wire_checked' | 'indeterminate'
  raw: unknown
  reason?: string
  envelope?: AnalysisEnvelope
  /** 仅 v2：已通过机械检查的查询对象；raw 不参与其查询。 */
  published?: PublishedAnalysis
}
export interface AnalysisContext { objectIds: readonly string[]; selfObjectId?: string; recordedEndSeconds?: number }
class AnalysisError extends Error { constructor(readonly reason: string, readonly unsupported = false) { super(reason) } }
function fail(reason: string): never { throw new AnalysisError(reason) }
function record(value: unknown, required: string[], optional: string[] = []): RecordValue {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) fail('invalid_structure')
  const item = value as RecordValue
  if (required.some((key) => !Object.hasOwn(item, key)) || Object.keys(item).some((key) => !required.includes(key) && !optional.includes(key))) fail('invalid_structure')
  return item
}
function list(value: unknown): unknown[] { if (!Array.isArray(value)) fail('invalid_structure'); return value }
function choice(value: unknown, allowed: readonly string[]): string { if (typeof value !== 'string' || !allowed.includes(value)) fail('invalid_structure'); return value }
function text(value: unknown): string { if (typeof value !== 'string') fail('invalid_structure'); return value }
function integer(value: unknown, max = Number.MAX_SAFE_INTEGER): number { if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0 || value > max) fail('invalid_structure'); return value }
function token(value: unknown): value is string { return typeof value === 'string' && /^[a-zA-Z0-9_.:-]{1,96}$/.test(value) && !value.includes('..') }
function stamp(value: unknown): AnalysisStamp {
  const item = record(value, ['t_s', 'record_index', 'sub_index'])
  if (typeof item.t_s !== 'number' || !Number.isFinite(item.t_s)) fail('invalid_time')
  return { t_s: item.t_s, record_index: integer(item.record_index), sub_index: integer(item.sub_index, 0xffffffff) }
}
function noLater(a: AnalysisStamp, b: AnalysisStamp): boolean { return a.t_s <= b.t_s && (a.record_index < b.record_index || (a.record_index === b.record_index && a.sub_index <= b.sub_index)) }
function sameStamp(a: AnalysisStamp | undefined, b: AnalysisStamp | undefined): boolean { return a === undefined ? b === undefined : b !== undefined && a.t_s === b.t_s && a.record_index === b.record_index && a.sub_index === b.sub_index }
function budget(value: unknown): void {
  const pending: [unknown, number][] = [[value, 0]]
  const encoder = new TextEncoder()
  let nodes = 0; let bytes = 0
  while (pending.length) {
    const [item, depth] = pending.pop()!
    if (++nodes > ANALYSIS_LIMITS.nodes || depth > ANALYSIS_LIMITS.depth) fail('budget_exceeded')
    bytes += 2
    if (Array.isArray(item)) {
      if (item.length > ANALYSIS_LIMITS.facts) fail('budget_exceeded')
      for (const child of item) pending.push([child, depth + 1])
    } else if (typeof item === 'object' && item !== null) {
      for (const [key, child] of Object.entries(item)) {
        bytes += encoder.encode(key).length * 6 + 4
        pending.push([child, depth + 1])
      }
    } else if (typeof item === 'string') bytes += encoder.encode(item).length * 6
    else if (typeof item === 'number') { if (!Number.isFinite(item)) fail('invalid_structure'); bytes += 32 }
    else if (item === null || typeof item === 'boolean') bytes += 5
    else fail('invalid_structure')
    if (bytes > ANALYSIS_LIMITS.bytes) fail('budget_exceeded')
  }
}
function references(value: unknown, at: AnalysisStamp, known: Map<string, AnalysisStamp>): void {
  const unique = new Set<string>()
  for (const raw of list(value)) {
    const id = text(raw)
    if (unique.has(id) || !known.has(id)) fail('invalid_reference')
    unique.add(id)
    if (!noLater(known.get(id)!, at)) fail('future_reference')
  }
}
/** 保留 unknown 原值，只有通过结构、来源、归属、时序和引用检查才公开 envelope。 */
export function validateAnalysisPayload(raw: unknown, context: AnalysisContext): AnalysisState {
  if (raw === undefined) return { status: 'unavailable', raw, reason: 'missing_analysis' }
  try {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) fail('invalid_structure')
    const version = (raw as RecordValue).schema_version
    if (typeof version !== 'string') fail('invalid_structure')
    if (version !== ANALYSIS_SCHEMA_VERSION) throw new AnalysisError('unsupported_version', true)
    budget(raw)
    const item = record(raw, ['schema_version', 'source_id', 'generation_state', 'channels', 'facts', 'metrics', 'revisions', 'diagnostics'], ['result_available_at'])
    // 与 Rust serde 的整对象结构准入一致：未知派生仍须先具有合法结构。
    for (const value of list(item.metrics)) {
      const metric = record(value, ['id', 'available_at', 'fact_ids'])
      text(metric.id); stamp(metric.available_at)
      for (const id of list(metric.fact_ids)) text(id)
    }
    for (const value of list(item.revisions)) {
      const revision = record(value, ['id', 'available_at', 'fact_ids', 'metric_ids'], ['supersedes'])
      text(revision.id); stamp(revision.available_at)
      for (const id of [...list(revision.fact_ids), ...list(revision.metric_ids)]) text(id)
      if (revision.supersedes != null) text(revision.supersedes)
    }
    if (context.recordedEndSeconds !== undefined && !Number.isFinite(context.recordedEndSeconds)) fail('invalid_time')
    if (typeof item.source_id !== 'string' || !/^[a-f0-9]{64}$/.test(item.source_id)) fail('invalid_source')
    const state = choice(item.generation_state, ['available', 'partial', 'unavailable'])
    const channels = new Map<string, string>()
    for (const rawChannel of list(item.channels)) {
      const channel = record(rawChannel, ['channel', 'availability'])
      const name = choice(channel.channel, CHANNELS)
      const availability = choice(channel.availability, ['available', 'partial', 'unavailable', 'unknown'])
      if (channels.has(name)) fail('invalid_availability')
      channels.set(name, availability)
    }
    if (channels.size > 9) fail('invalid_availability')
    const objects = new Set(context.objectIds)
    if (context.selfObjectId !== undefined && !objects.has(context.selfObjectId)) fail('invalid_object')
    const facts = new Map<string, AnalysisStamp>()
    const sources = new Set<string>()
    let previous: AnalysisStamp | undefined; let firstResult: AnalysisStamp | undefined
    for (const rawFact of list(item.facts)) {
      const fact = record(rawFact, ['id', 'source', 'available_at', 'kind'], ['object_id', 'actor_object_id', 'value', 'category', 'weapon', 'statistic_state', 'count'])
      const source = record(fact.source, ['record_index', 'field', 'sub_index'])
      const index = integer(source.record_index); const subIndex = integer(source.sub_index, 0xffffffff)
      if (!token(source.field) || source.field.includes(':')) fail('invalid_source')
      const identity = `fact:${index}:${source.field}:${subIndex}`
      if (fact.id !== identity || facts.has(identity) || sources.has(identity)) fail('invalid_identity')
      const at = stamp(fact.available_at)
      if (at.record_index !== index || at.sub_index !== subIndex
        || (context.recordedEndSeconds !== undefined && at.t_s > context.recordedEndSeconds)
        || (previous && (!noLater(previous, at) || (previous.record_index === at.record_index && previous.t_s !== at.t_s)))) fail('invalid_time')
      previous = at; sources.add(identity); facts.set(identity, at)
      for (const id of [fact.object_id, fact.actor_object_id]) if (id != null && (typeof id !== 'string' || !objects.has(id))) fail('invalid_object')
      const kind = choice(fact.kind, ['damage_received', 'cumulative_statistic', 'hp', 'max_hp', 'regenerated_health', 'regeneration_health', 'battle_result'])
      if (fact.statistic_state != null) choice(fact.statistic_state, ['first_observed', 'new_weapon_observed', 'observed', 'reset_observed'])
      if (fact.count != null) integer(fact.count)
      if (kind !== 'cumulative_statistic' && (fact.statistic_state != null || fact.count != null)) fail('invalid_fact')
      let channel = kind
      if (kind === 'battle_result') {
        if ([fact.value, fact.category, fact.weapon, fact.object_id, fact.actor_object_id].some((field) => field != null)) fail('invalid_fact')
        firstResult ??= at
      } else {
        if (typeof fact.value !== 'number' || !Number.isFinite(fact.value) || fact.value < 0) fail('invalid_fact')
        const self = context.selfObjectId
        if (self === undefined) fail('invalid_object')
        if (kind === 'damage_received') {
          if (fact.object_id !== self && fact.actor_object_id !== self) fail('invalid_object')
        } else if (fact.object_id !== self || fact.actor_object_id != null) fail('invalid_object')
        if (kind === 'cumulative_statistic') {
          const category = choice(fact.category, ['enemy', 'spot', 'agro'])
          if (!token(fact.weapon)) fail('invalid_fact')
          channel = `cumulative_${category}`
        } else if (fact.category != null || (kind !== 'damage_received' && fact.weapon != null)
          || (fact.weapon != null && !token(fact.weapon))) fail('invalid_fact')
      }
      if (!['available', 'partial'].includes(channels.get(channel) ?? '')) fail('invalid_availability')
    }
    const result = item.result_available_at == null ? undefined : stamp(item.result_available_at)
    if (!sameStamp(firstResult, result)) fail('invalid_time')
    if (state === 'unavailable' && facts.size) fail('invalid_availability')
    const diagnostics = list(item.diagnostics)
    if (diagnostics.length > ANALYSIS_LIMITS.diagnostics) fail('budget_exceeded')
    for (const rawDiagnostic of diagnostics) {
      const diagnostic = record(rawDiagnostic, ['code'], ['channel'])
      choice(diagnostic.code, DIAGNOSTICS)
      if (diagnostic.channel != null) choice(diagnostic.channel, CHANNELS)
    }
    if (state === 'available') throw new AnalysisError('unsupported_derivations', true)
    const metrics = new Map<string, AnalysisStamp>()
    for (const rawMetric of list(item.metrics)) {
      const metric = record(rawMetric, ['id', 'available_at', 'fact_ids'])
      if (!token(metric.id) || metrics.has(metric.id)) fail('invalid_reference')
      const at = stamp(metric.available_at)
      references(metric.fact_ids, at, facts)
      metrics.set(metric.id, at)
    }
    const revisions = new Map<string, AnalysisStamp>()
    for (const rawRevision of list(item.revisions)) {
      const revision = record(rawRevision, ['id', 'available_at', 'fact_ids', 'metric_ids'], ['supersedes'])
      if (!token(revision.id) || revisions.has(revision.id)) fail('invalid_reference')
      const at = stamp(revision.available_at)
      references(revision.fact_ids, at, facts); references(revision.metric_ids, at, metrics)
      if (revision.supersedes != null) references([revision.supersedes], at, revisions)
      revisions.set(revision.id, at)
    }
    if (metrics.size || revisions.size) throw new AnalysisError('unsupported_derivations', true)
    return { status: state as 'partial' | 'unavailable', raw, envelope: raw as unknown as AnalysisEnvelope }
  } catch (error) {
    return { status: error instanceof AnalysisError && error.unsupported ? 'unsupported' : 'invalid', raw, reason: error instanceof AnalysisError ? error.reason : 'invalid_structure' }
  }
}
