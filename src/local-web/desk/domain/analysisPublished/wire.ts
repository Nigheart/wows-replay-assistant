/**
 * D28 TP16 B03：`wbr.analysis/v2` 的自有 wire 投影与严格结构解码。
 *
 * 只保留查询与机械检查所需字段（自有数组、字符串为不可变值），不引用 wire 数组，
 * 因此校验后修改原值不会改变查询结果。所有对象/数组都按白名单逐字段校验；
 * 未知字段、类型不符、枚举外值一律 `invalid(structure)`。
 */

import type { AnalysisState, AnalysisEnvelope } from '../analysis'
import { indeterminate, invalid, unsupported } from './errors'
import type { WorkCounter } from './budget'
import { comparePrefix } from './budget'
import type { BatchPrefix, PublishedAnalysisContext, PublishedDecodeBudget } from './types'
import {
  PUBLISHED_ANALYSIS_REVISION_VERSION,
  PUBLISHED_ANALYSIS_RULES_VERSION,
  PUBLISHED_ANALYSIS_SCHEMA_VERSION,
  PUBLISHED_CHANNELS,
  PUBLISHED_CHANGE_REASONS,
  PUBLISHED_CONFLICT_KINDS,
  PUBLISHED_COVERAGE_CLAIMS,
  PUBLISHED_DAMAGE_DIRECTIONS,
  PUBLISHED_DEFINITION_KINDS,
  PUBLISHED_DERIVE_DIAGNOSTIC_CODES,
  PUBLISHED_EVIDENCE_THEMES,
  PUBLISHED_METRIC_FAMILIES,
  PUBLISHED_METRIC_SCOPES,
  PUBLISHED_METRIC_STATUSES,
  PUBLISHED_METRIC_UNITS,
  PUBLISHED_PHASES,
  PUBLISHED_REVISION_DIAGNOSTIC_CODES,
  PUBLISHED_STAT_CATEGORIES,
  PUBLISHED_SUPPORT_KINDS,
  PUBLISHED_UNKNOWN_REASONS,
} from './types'

// ---------------------------------------------------------------------------
// 自有投影类型
// ---------------------------------------------------------------------------

export interface WireIdentity {
  rulesVersion: string
  revisionVersion: string
  parametersIdentity: string | null
  inputDigest: string
  hasParameters: boolean
}

export interface WireInput {
  sourceId: string
  factIds: ReadonlySet<string>
  factBatch: ReadonlyMap<string, BatchPrefix>
  maxBatch: BatchPrefix | null
}

export interface WireSample {
  id: string
  at: BatchPrefix
  facts: readonly string[]
}

export interface WireDerivation {
  samples: readonly WireSample[]
  sampleIds: ReadonlySet<string>
  sampleBatch: ReadonlyMap<string, BatchPrefix>
  summarySamples: readonly string[]
  summaryFacts: readonly string[]
  coverageFacts: readonly string[]
  truncatedAt: BatchPrefix | null
  summaryCount: number
  coverageCount: number
}

export interface WireDefinition {
  id: string
  kind: 'candidate' | 'segment' | 'relation'
  logicId: string | null
  coreFacts: readonly string[]
  coreSamples: readonly string[]
  /** anchor + core + support + recompute + context facts。 */
  refFacts: readonly string[]
  /** core + context samples。 */
  refSamples: readonly string[]
  relation: { left: string; right: string } | null
}

export interface WireChange {
  kind: string
  defIds: readonly string[]
}

export interface WireRevision {
  at: BatchPrefix
  changes: readonly WireChange[]
}

export interface WireUsage {
  entries: number
  committedBatches: number
  candidateDefs: number
  segmentDefs: number
  relationDefs: number
  poolRefs: number
  definitionChecks: number
}

export interface WireBuild {
  complete: boolean
  covered: BatchPrefix | null
  interruptedAt: BatchPrefix | null
  diagnostics: readonly string[]
  usage: WireUsage
}

export interface WireIndexEntry {
  entryIndex: number
  at: BatchPrefix
}

export interface WireV2 {
  identity: WireIdentity
  input: WireInput
  derivation: WireDerivation
  definitions: readonly WireDefinition[]
  revisions: readonly WireRevision[]
  build: WireBuild
  index: readonly WireIndexEntry[] | null
  counts: {
    definitions: number
    revisions: number
    changes: number
    samples: number
    summary: number
    coverage: number
  }
}

// ---------------------------------------------------------------------------
// 字段白名单
// ---------------------------------------------------------------------------

function setOf(...keys: string[]): ReadonlySet<string> {
  return new Set(keys)
}

const EMPTY_SET: ReadonlySet<string> = new Set()

const TOP_FIELDS = setOf('schema_version', 'identity', 'input', 'derivation', 'segments')
const IDENTITY_FIELDS = setOf('rules_version', 'revision_version', 'merge_parameters', 'parameters_identity', 'input_digest')
const MERGE_PARAMETER_FIELDS = setOf('gap_s', 'span_s')
const DERIVATION_FIELDS = setOf('samples', 'summary', 'coverage', 'diagnostics', 'truncated_at')
const SAMPLE_FIELDS = setOf('id', 'kind', 'available_at', 'support', 'facts', 'phase', 'status', 'value', 'observed')
const SUPPORT_FIELDS = setOf('start', 'end', 'kind')
const UNKNOWN_SUPPORT_FIELDS = setOf('support', 'reason', 'facts')
const METRIC_FIELDS = setOf(
  'id', 'family', 'unit', 'scope', 'phase', 'value', 'status', 'samples', 'facts',
  'support', 'unknown', 'endpoint', 'anchors', 'boundary',
)
const SCOPE_WINDOW_FIELDS = setOf('window')
const WINDOW_FIELDS = setOf('start_t_s', 'end_t_s')
const ENDPOINT_FIELDS = setOf('value', 'at', 'components')
const KEY_ENDPOINT_FIELDS = setOf('category', 'weapon', 'value', 'at', 'fact')
const HP_ANCHOR_FIELDS = setOf('fact', 'at', 'value', 'age_s')
const HP_BOUNDARY_FIELDS = setOf('change', 'previous', 'current')
const COVERAGE_FIELDS = setOf(
  'channel', 'phase', 'claim', 'first', 'last', 'closed_start', 'closed_end',
  'support', 'unknown', 'endpoint', 'observations', 'conflicts',
)
const DERIVE_DIAGNOSTIC_FIELDS = setOf('code', 'channel')
const SEGMENTS_FIELDS = setOf('definitions', 'revisions', 'build')
const DEFINITION_FIELDS = setOf('id', 'kind', 'content')
const CANDIDATE_CONTENT_FIELDS = setOf(
  'id', 'themes', 'phase', 'subject', 'anchor', 'core_samples', 'core_facts',
  'support_facts', 'recompute_facts', 'context_samples', 'context_facts',
  'support', 'targets', 'sources', 'status',
)
const SEGMENT_CONTENT_FIELDS: ReadonlySet<string> = new Set([...CANDIDATE_CONTENT_FIELDS, 'merged_from'])
const RELATION_CONTENT_FIELDS = setOf('left', 'right', 'shared_samples', 'shared_facts')
const ANCHOR_FIELDS = setOf('at', 'fact')
const REVISION_FIELDS = setOf('at', 'changes')
const BUILD_FIELDS = setOf('complete', 'covered', 'interrupted_at', 'diagnostics', 'usage')
const BUILD_DIAGNOSTIC_FIELDS = setOf('code', 'count')
const USAGE_FIELDS = setOf(
  'entries', 'committed_batches', 'candidate_defs', 'segment_defs', 'relation_defs',
  'pool_refs', 'definition_checks',
)
const INDEX_ENTRY_FIELDS = setOf('entry_index', 'at')
const BATCH_FIELDS = setOf('t_s', 'record_index')
const STAMP_FIELDS = setOf('t_s', 'record_index', 'sub_index')

const SAMPLE_KIND_FIELDS: ReadonlyMap<string, ReadonlySet<string>> = new Map([
  ['damage_received', setOf('kind', 'direction', 'actor', 'target')],
  ['cumulative_delta', setOf('kind', 'category', 'weapon')],
  ['hp_change', setOf('kind', 'previous', 'current')],
  ['regeneration_delta', setOf('kind')],
  ['regeneration_pool_read', setOf('kind')],
  ['max_hp_read', setOf('kind')],
  ['result_boundary', setOf('kind')],
])

const CHANGE_FIELDS: ReadonlyMap<string, ReadonlySet<string>> = new Map([
  ['candidate_add', setOf('change', 'def')],
  ['candidate_replace', setOf('change', 'previous', 'current', 'reason')],
  ['candidate_remove', setOf('change', 'def', 'reason')],
  ['segment_add', setOf('change', 'def')],
  ['segment_replace', setOf('change', 'previous', 'current', 'reason')],
  ['segment_merge', setOf('change', 'from', 'into', 'reason')],
  ['segment_remove', setOf('change', 'def', 'reason')],
  ['relation_add', setOf('change', 'def')],
])

// ---------------------------------------------------------------------------
// 基础解码辅助
// ---------------------------------------------------------------------------

function record(
  value: unknown,
  path: string,
  required: ReadonlySet<string>,
  optional: ReadonlySet<string> = EMPTY_SET,
): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) invalid('structure', path)
  const item = value as Record<string, unknown>
  for (const key of required) {
    if (!Object.hasOwn(item, key)) invalid('structure', `${path}.${key}`)
  }
  for (const key in item) {
    if (!Object.hasOwn(item, key)) continue
    if (!required.has(key) && !optional.has(key)) invalid('structure', `${path}.${key}`)
  }
  return item
}

function list(value: unknown, path: string): unknown[] {
  if (!Array.isArray(value)) invalid('structure', path)
  return value
}

function boundedList(value: unknown, path: string, limit: number, work: WorkCounter): unknown[] {
  const items = list(value, path)
  work.spend(items.length)
  if (items.length > limit) indeterminate('compare_budget')
  return items
}

function text(value: unknown, path: string): string {
  if (typeof value !== 'string') invalid('structure', path)
  return value
}

function choice(value: unknown, allowed: readonly string[], path: string): string {
  if (typeof value !== 'string' || !allowed.includes(value)) invalid('structure', path)
  return value
}

function finiteNumber(value: unknown, path: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) invalid('structure', path)
  return value
}

function unsigned(value: unknown, path: string, maximum = Number.MAX_SAFE_INTEGER): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0 || value > maximum) {
    invalid('structure', path)
  }
  return value
}

function bool(value: unknown, path: string): boolean {
  if (typeof value !== 'boolean') invalid('structure', path)
  return value
}

function nullable<T>(value: unknown, decode: (value: unknown) => T): T | null {
  return value === null ? null : decode(value)
}

function textList(value: unknown, path: string, work: WorkCounter): string[] {
  const items = list(value, path)
  const output: string[] = []
  for (let index = 0; index < items.length; index += 1) {
    work.spend()
    output.push(text(items[index], `${path}[${index}]`))
  }
  return output
}

interface ReferenceBudget {
  count: number
  limit: number
}

/**
 * 有界逐项 append：先计工作与引用槽，再复制。
 *
 * 不使用 `push(...source)`／`[...a, ...b]`，避免合法 wire 在数万级引用时触发 JS 实参上限
 * 或一次性展开的栈／内存放大。
 */
function appendAll(
  target: string[],
  source: readonly string[],
  work: WorkCounter,
  references?: ReferenceBudget,
): void {
  if (source.length === 0) return
  work.spend(source.length)
  if (references !== undefined) {
    references.count += source.length
    if (references.count > references.limit) indeterminate('compare_budget')
  }
  for (let index = 0; index < source.length; index += 1) target.push(source[index])
}

function batch(value: unknown, path: string): BatchPrefix {
  const item = record(value, path, BATCH_FIELDS)
  return {
    t_s: finiteNumber(item.t_s, `${path}.t_s`),
    record_index: unsigned(item.record_index, `${path}.record_index`),
  }
}

function stamp(value: unknown, path: string): void {
  const item = record(value, path, STAMP_FIELDS)
  finiteNumber(item.t_s, `${path}.t_s`)
  unsigned(item.record_index, `${path}.record_index`)
  unsigned(item.sub_index, `${path}.sub_index`, 0xffffffff)
}

function windowRange(value: unknown, path: string): void {
  const item = record(value, path, WINDOW_FIELDS)
  finiteNumber(item.start_t_s, `${path}.start_t_s`)
  finiteNumber(item.end_t_s, `${path}.end_t_s`)
}

// ---------------------------------------------------------------------------
// 派生投影
// ---------------------------------------------------------------------------

function decodeSupport(value: unknown, path: string): void {
  const item = record(value, path, SUPPORT_FIELDS)
  nullable(item.start, (raw) => batch(raw, `${path}.start`))
  nullable(item.end, (raw) => batch(raw, `${path}.end`))
  choice(item.kind, PUBLISHED_SUPPORT_KINDS, `${path}.kind`)
}

function decodeUnknownSupport(value: unknown, path: string, work: WorkCounter): void {
  const item = record(value, path, UNKNOWN_SUPPORT_FIELDS)
  decodeSupport(item.support, `${path}.support`)
  choice(item.reason, PUBLISHED_UNKNOWN_REASONS, `${path}.reason`)
  textList(item.facts, `${path}.facts`, work)
}

function decodeSampleStatus(value: unknown, path: string): void {
  if (typeof value === 'string') {
    if (value !== 'known') invalid('structure', path)
    return
  }
  const item = record(value, path, EMPTY_SET, setOf('unknown', 'conflict'))
  const hasUnknown = Object.hasOwn(item, 'unknown')
  const hasConflict = Object.hasOwn(item, 'conflict')
  if (hasUnknown === hasConflict) invalid('structure', path)
  if (hasUnknown) {
    choice(item.unknown, PUBLISHED_UNKNOWN_REASONS, `${path}.unknown`)
  } else {
    choice(item.conflict, PUBLISHED_CONFLICT_KINDS, `${path}.conflict`)
  }
}

function decodeSampleKind(value: unknown, path: string): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) invalid('structure', path)
  const tag = text((value as Record<string, unknown>).kind, `${path}.kind`)
  const fields = SAMPLE_KIND_FIELDS.get(tag)
  if (fields === undefined) invalid('structure', `${path}.kind`)
  const item = record(value, path, fields)
  if (tag === 'damage_received') {
    choice(item.direction, PUBLISHED_DAMAGE_DIRECTIONS, `${path}.direction`)
    nullable(item.actor, (raw) => text(raw, `${path}.actor`))
    nullable(item.target, (raw) => text(raw, `${path}.target`))
  } else if (tag === 'cumulative_delta') {
    choice(item.category, PUBLISHED_STAT_CATEGORIES, `${path}.category`)
    text(item.weapon, `${path}.weapon`)
  } else if (tag === 'hp_change') {
    stamp(item.previous, `${path}.previous`)
    stamp(item.current, `${path}.current`)
  }
}

function decodeEndpoint(value: unknown, path: string, work: WorkCounter): string[] {
  const item = record(value, path, ENDPOINT_FIELDS)
  finiteNumber(item.value, `${path}.value`)
  batch(item.at, `${path}.at`)
  const components = list(item.components, `${path}.components`)
  const facts: string[] = []
  for (let index = 0; index < components.length; index += 1) {
    work.spend()
    const component = record(components[index], `${path}.components[${index}]`, KEY_ENDPOINT_FIELDS)
    choice(component.category, PUBLISHED_STAT_CATEGORIES, `${path}.components[${index}].category`)
    text(component.weapon, `${path}.components[${index}].weapon`)
    finiteNumber(component.value, `${path}.components[${index}].value`)
    batch(component.at, `${path}.components[${index}].at`)
    facts.push(text(component.fact, `${path}.components[${index}].fact`))
  }
  return facts
}

function decodeHpAnchor(value: unknown, path: string): void {
  const item = record(value, path, HP_ANCHOR_FIELDS)
  text(item.fact, `${path}.fact`)
  batch(item.at, `${path}.at`)
  finiteNumber(item.value, `${path}.value`)
  nullable(item.age_s, (raw) => finiteNumber(raw, `${path}.age_s`))
}

function decodeHpBoundary(value: unknown, path: string): void {
  const item = record(value, path, HP_BOUNDARY_FIELDS)
  finiteNumber(item.change, `${path}.change`)
  decodeHpAnchor(item.previous, `${path}.previous`)
  decodeHpAnchor(item.current, `${path}.current`)
}

interface MetricRefs {
  samples: string[]
  facts: string[]
}

function decodeMetric(value: unknown, path: string, work: WorkCounter): MetricRefs {
  const item = record(value, path, METRIC_FIELDS)
  text(item.id, `${path}.id`)
  choice(item.family, PUBLISHED_METRIC_FAMILIES, `${path}.family`)
  choice(item.unit, PUBLISHED_METRIC_UNITS, `${path}.unit`)
  if (typeof item.scope === 'string') {
    choice(item.scope, PUBLISHED_METRIC_SCOPES, `${path}.scope`)
  } else {
    const scope = record(item.scope, `${path}.scope`, SCOPE_WINDOW_FIELDS)
    windowRange(scope.window, `${path}.scope.window`)
  }
  choice(item.phase, PUBLISHED_PHASES, `${path}.phase`)
  nullable(item.value, (raw) => finiteNumber(raw, `${path}.value`))
  choice(item.status, PUBLISHED_METRIC_STATUSES, `${path}.status`)
  const samples = textList(item.samples, `${path}.samples`, work)
  const facts = textList(item.facts, `${path}.facts`, work)
  const supports = list(item.support, `${path}.support`)
  work.spend(supports.length)
  for (let index = 0; index < supports.length; index += 1) {
    decodeSupport(supports[index], `${path}.support[${index}]`)
  }
  const unknowns = list(item.unknown, `${path}.unknown`)
  work.spend(unknowns.length)
  for (let index = 0; index < unknowns.length; index += 1) {
    decodeUnknownSupport(unknowns[index], `${path}.unknown[${index}]`, work)
  }
  if (item.endpoint !== null) {
    appendAll(facts, decodeEndpoint(item.endpoint, `${path}.endpoint`, work), work)
  }
  const anchors = list(item.anchors, `${path}.anchors`)
  work.spend(anchors.length)
  for (let index = 0; index < anchors.length; index += 1) {
    decodeHpAnchor(anchors[index], `${path}.anchors[${index}]`)
  }
  if (item.boundary !== null) decodeHpBoundary(item.boundary, `${path}.boundary`)
  return { samples, facts }
}

interface CoverageRefs {
  facts: string[]
}

function decodeCoverage(value: unknown, path: string, work: WorkCounter): CoverageRefs {
  const item = record(value, path, COVERAGE_FIELDS)
  choice(item.channel, PUBLISHED_CHANNELS, `${path}.channel`)
  choice(item.phase, PUBLISHED_PHASES, `${path}.phase`)
  choice(item.claim, PUBLISHED_COVERAGE_CLAIMS, `${path}.claim`)
  nullable(item.first, (raw) => batch(raw, `${path}.first`))
  nullable(item.last, (raw) => batch(raw, `${path}.last`))
  bool(item.closed_start, `${path}.closed_start`)
  bool(item.closed_end, `${path}.closed_end`)
  const supports = list(item.support, `${path}.support`)
  work.spend(supports.length)
  for (let index = 0; index < supports.length; index += 1) {
    decodeSupport(supports[index], `${path}.support[${index}]`)
  }
  const unknowns = list(item.unknown, `${path}.unknown`)
  work.spend(unknowns.length)
  for (let index = 0; index < unknowns.length; index += 1) {
    decodeUnknownSupport(unknowns[index], `${path}.unknown[${index}]`, work)
  }
  const facts: string[] = []
  if (item.endpoint !== null) {
    const componentFacts = decodeEndpoint(item.endpoint, `${path}.endpoint`, work)
    facts.push(...componentFacts)
  }
  unsigned(item.observations, `${path}.observations`, 0xffffffff)
  unsigned(item.conflicts, `${path}.conflicts`, 0xffffffff)
  return { facts }
}

function decodeSample(value: unknown, path: string, work: WorkCounter): WireSample {
  const item = record(value, path, SAMPLE_FIELDS)
  const id = text(item.id, `${path}.id`)
  decodeSampleKind(item.kind, `${path}.kind`)
  const at = batch(item.available_at, `${path}.available_at`)
  decodeSupport(item.support, `${path}.support`)
  const facts = textList(item.facts, `${path}.facts`, work)
  choice(item.phase, PUBLISHED_PHASES, `${path}.phase`)
  decodeSampleStatus(item.status, `${path}.status`)
  nullable(item.value, (raw) => finiteNumber(raw, `${path}.value`))
  nullable(item.observed, (raw) => finiteNumber(raw, `${path}.observed`))
  return { id, at, facts }
}

function decodeDeriveDiagnostic(value: unknown, path: string): void {
  const item = record(value, path, DERIVE_DIAGNOSTIC_FIELDS)
  choice(item.code, PUBLISHED_DERIVE_DIAGNOSTIC_CODES, `${path}.code`)
  nullable(item.channel, (raw) => choice(raw, PUBLISHED_CHANNELS, `${path}.channel`))
}

// ---------------------------------------------------------------------------
// 定义与修订
// ---------------------------------------------------------------------------

function decodeDefinition(
  value: unknown,
  path: string,
  work: WorkCounter,
  references: ReferenceBudget,
): WireDefinition {
  const item = record(value, path, DEFINITION_FIELDS)
  const id = text(item.id, `${path}.id`)
  const kind = choice(item.kind, PUBLISHED_DEFINITION_KINDS, `${path}.kind`) as WireDefinition['kind']
  if (kind === 'relation') {
    const content = record(item.content, `${path}.content`, RELATION_CONTENT_FIELDS)
    const left = text(content.left, `${path}.content.left`)
    const right = text(content.right, `${path}.content.right`)
    textList(content.shared_samples, `${path}.content.shared_samples`, work)
    textList(content.shared_facts, `${path}.content.shared_facts`, work)
    return {
      id,
      kind,
      logicId: null,
      coreFacts: [],
      coreSamples: [],
      refFacts: [],
      refSamples: [],
      relation: { left, right },
    }
  }
  const fields = kind === 'candidate' ? CANDIDATE_CONTENT_FIELDS : SEGMENT_CONTENT_FIELDS
  const content = record(item.content, `${path}.content`, fields)
  const logicId = text(content.id, `${path}.content.id`)
  const themes = list(content.themes, `${path}.content.themes`)
  work.spend(themes.length)
  for (let index = 0; index < themes.length; index += 1) {
    choice(themes[index], PUBLISHED_EVIDENCE_THEMES, `${path}.content.themes[${index}]`)
  }
  choice(content.phase, PUBLISHED_PHASES, `${path}.content.phase`)
  text(content.subject, `${path}.content.subject`)
  const anchor = record(content.anchor, `${path}.content.anchor`, ANCHOR_FIELDS)
  const anchorFact = text(anchor.fact, `${path}.content.anchor.fact`)
  batch(anchor.at, `${path}.content.anchor.at`)
  const coreSamples = textList(content.core_samples, `${path}.content.core_samples`, work)
  const coreFacts = textList(content.core_facts, `${path}.content.core_facts`, work)
  const supportFacts = textList(content.support_facts, `${path}.content.support_facts`, work)
  const recomputeFacts = textList(content.recompute_facts, `${path}.content.recompute_facts`, work)
  const contextSamples = textList(content.context_samples, `${path}.content.context_samples`, work)
  const contextFacts = textList(content.context_facts, `${path}.content.context_facts`, work)
  const supports = list(content.support, `${path}.content.support`)
  work.spend(supports.length)
  for (let index = 0; index < supports.length; index += 1) {
    decodeSupport(supports[index], `${path}.content.support[${index}]`)
  }
  textList(content.targets, `${path}.content.targets`, work)
  textList(content.sources, `${path}.content.sources`, work)
  decodeSampleStatus(content.status, `${path}.content.status`)
  if (kind === 'segment') {
    textList(content.merged_from, `${path}.content.merged_from`, work)
  }
  const refFacts: string[] = []
  const refSamples: string[] = []
  appendAll(refFacts, [anchorFact], work, references)
  appendAll(refFacts, coreFacts, work, references)
  appendAll(refFacts, supportFacts, work, references)
  appendAll(refFacts, recomputeFacts, work, references)
  appendAll(refFacts, contextFacts, work, references)
  appendAll(refSamples, coreSamples, work, references)
  appendAll(refSamples, contextSamples, work, references)
  return {
    id,
    kind,
    logicId,
    coreFacts,
    coreSamples,
    refFacts,
    refSamples,
    relation: null,
  }
}

function decodeChange(value: unknown, path: string, work: WorkCounter): WireChange {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) invalid('structure', path)
  const tag = text((value as Record<string, unknown>).change, `${path}.change`)
  const fields = CHANGE_FIELDS.get(tag)
  if (fields === undefined) invalid('structure', `${path}.change`)
  const item = record(value, path, fields)
  switch (tag) {
    case 'candidate_add':
    case 'candidate_remove':
    case 'segment_add':
    case 'segment_remove':
    case 'relation_add': {
      const def = text(item.def, `${path}.def`)
      if (tag !== 'candidate_add' && tag !== 'segment_add' && tag !== 'relation_add') {
        choice(item.reason, PUBLISHED_CHANGE_REASONS, `${path}.reason`)
      }
      return { kind: tag, defIds: [def] }
    }
    case 'candidate_replace':
    case 'segment_replace': {
      const previous = text(item.previous, `${path}.previous`)
      const current = text(item.current, `${path}.current`)
      choice(item.reason, PUBLISHED_CHANGE_REASONS, `${path}.reason`)
      return { kind: tag, defIds: [previous, current] }
    }
    case 'segment_merge': {
      const from = textList(item.from, `${path}.from`, work)
      const into = text(item.into, `${path}.into`)
      choice(item.reason, PUBLISHED_CHANGE_REASONS, `${path}.reason`)
      const defIds: string[] = []
      appendAll(defIds, from, work)
      defIds.push(into)
      return { kind: tag, defIds }
    }
    default:
      invalid('structure', path)
  }
}

function decodeRevision(value: unknown, path: string, budget: Readonly<PublishedDecodeBudget>, work: WorkCounter): WireRevision {
  const item = record(value, path, REVISION_FIELDS)
  const at = batch(item.at, `${path}.at`)
  const changesRaw = boundedList(item.changes, `${path}.changes`, budget.changes, work)
  const changes: WireChange[] = []
  for (let index = 0; index < changesRaw.length; index += 1) {
    changes.push(decodeChange(changesRaw[index], `${path}.changes[${index}]`, work))
  }
  return { at, changes }
}

function decodeBuild(value: unknown, path: string, work: WorkCounter): WireBuild {
  const item = record(value, path, BUILD_FIELDS)
  const complete = bool(item.complete, `${path}.complete`)
  const covered = nullable(item.covered, (raw) => batch(raw, `${path}.covered`))
  const interruptedAt = nullable(item.interrupted_at, (raw) => batch(raw, `${path}.interrupted_at`))
  const diagnosticsRaw = list(item.diagnostics, `${path}.diagnostics`)
  work.spend(diagnosticsRaw.length)
  const diagnostics: string[] = []
  for (let index = 0; index < diagnosticsRaw.length; index += 1) {
    const diagnostic = record(diagnosticsRaw[index], `${path}.diagnostics[${index}]`, BUILD_DIAGNOSTIC_FIELDS)
    diagnostics.push(choice(diagnostic.code, PUBLISHED_REVISION_DIAGNOSTIC_CODES, `${path}.diagnostics[${index}].code`))
    unsigned(diagnostic.count, `${path}.diagnostics[${index}].count`)
  }
  const usageItem = record(item.usage, `${path}.usage`, USAGE_FIELDS)
  const usage: WireUsage = {
    entries: unsigned(usageItem.entries, `${path}.usage.entries`),
    committedBatches: unsigned(usageItem.committed_batches, `${path}.usage.committed_batches`),
    candidateDefs: unsigned(usageItem.candidate_defs, `${path}.usage.candidate_defs`),
    segmentDefs: unsigned(usageItem.segment_defs, `${path}.usage.segment_defs`),
    relationDefs: unsigned(usageItem.relation_defs, `${path}.usage.relation_defs`),
    poolRefs: unsigned(usageItem.pool_refs, `${path}.usage.pool_refs`),
    definitionChecks: unsigned(usageItem.definition_checks, `${path}.usage.definition_checks`),
  }
  return { complete, covered, interruptedAt, diagnostics, usage }
}

function decodeIndex(value: unknown, path: string, work: WorkCounter): WireIndexEntry[] | null {
  if (value === null) return null
  const entries = list(value, path)
  work.spend(entries.length)
  const output: WireIndexEntry[] = []
  for (let index = 0; index < entries.length; index += 1) {
    const item = record(entries[index], `${path}[${index}]`, INDEX_ENTRY_FIELDS)
    output.push({
      entryIndex: unsigned(item.entry_index, `${path}[${index}].entry_index`),
      at: batch(item.at, `${path}[${index}].at`),
    })
  }
  return output
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

function arrayLength(value: unknown, path: string): number {
  if (!Array.isArray(value)) invalid('structure', path)
  return value.length
}

/**
 * 只读规模预检（root R1-5）：在任何自有投影或 v1 输入校验分配之前完成。
 *
 * 只读取数组长度与 changes 数量，不复制元素、不构造 Set/Map；超限立即
 * `indeterminate(compare_budget)`，避免"先分配大集合再在尾部拒绝"。
 */
function preflight(top: Record<string, unknown>, budget: Readonly<PublishedDecodeBudget>): void {
  const derivation = top.derivation
  if (typeof derivation !== 'object' || derivation === null || Array.isArray(derivation)) {
    invalid('structure', '$.derivation')
  }
  const deriv = derivation as Record<string, unknown>
  const derivationItems = arrayLength(deriv.samples, '$.derivation.samples')
    + arrayLength(deriv.summary, '$.derivation.summary')
    + arrayLength(deriv.coverage, '$.derivation.coverage')
    + arrayLength(deriv.diagnostics, '$.derivation.diagnostics')
  if (derivationItems > budget.derivationItems) indeterminate('compare_budget')
  const segments = top.segments
  if (typeof segments !== 'object' || segments === null || Array.isArray(segments)) {
    invalid('structure', '$.segments')
  }
  const seg = segments as Record<string, unknown>
  const definitions = arrayLength(seg.definitions, '$.segments.definitions')
  const revisions = arrayLength(seg.revisions, '$.segments.revisions')
  if (definitions > budget.definitions || revisions > budget.revisions) indeterminate('compare_budget')
  const revisionItems = seg.revisions as unknown[]
  let changes = 0
  for (let index = 0; index < revisionItems.length; index += 1) {
    const revision = revisionItems[index]
    if (typeof revision !== 'object' || revision === null || Array.isArray(revision)) {
      invalid('structure', '$.segments.revisions')
    }
    changes += arrayLength((revision as Record<string, unknown>).changes, '$.segments.revisions[].changes')
    if (changes > budget.changes) indeterminate('compare_budget')
  }
  if (definitions + revisions + changes > budget.compareSlots) indeterminate('compare_budget')
}

function decodeInput(
  raw: unknown,
  context: PublishedAnalysisContext,
  validateInput: (raw: unknown, context: PublishedAnalysisContext) => AnalysisState,
): WireInput {
  const state = validateInput(raw, context)
  if (state.status !== 'partial' && state.status !== 'unavailable') invalid('input_invalid', '$.input')
  const envelope: AnalysisEnvelope | undefined = state.envelope
  if (envelope === undefined) invalid('input_invalid', '$.input')
  const factIds = new Set<string>()
  const factBatch = new Map<string, BatchPrefix>()
  let maxBatch: BatchPrefix | null = null
  for (const fact of envelope.facts) {
    factIds.add(fact.id)
    const at: BatchPrefix = { t_s: fact.available_at.t_s, record_index: fact.available_at.record_index }
    factBatch.set(fact.id, at)
    if (maxBatch === null || comparePrefix(maxBatch, at) < 0) maxBatch = at
  }
  return { sourceId: envelope.source_id, factIds, factBatch, maxBatch }
}

function decodeIdentity(value: unknown): WireIdentity {
  const item = record(value, '$.identity', IDENTITY_FIELDS)
  const rulesVersion = text(item.rules_version, '$.identity.rules_version')
  if (rulesVersion !== PUBLISHED_ANALYSIS_RULES_VERSION) unsupported('rules_version')
  const revisionVersion = text(item.revision_version, '$.identity.revision_version')
  if (revisionVersion !== PUBLISHED_ANALYSIS_REVISION_VERSION) unsupported('revision_version')
  const mergeParameters = item.merge_parameters
  let hasParameters = false
  if (mergeParameters !== null) {
    const parameters = record(mergeParameters, '$.identity.merge_parameters', MERGE_PARAMETER_FIELDS)
    finiteNumber(parameters.gap_s, '$.identity.merge_parameters.gap_s')
    finiteNumber(parameters.span_s, '$.identity.merge_parameters.span_s')
    hasParameters = true
  }
  const parametersIdentity = nullable(item.parameters_identity, (raw) => text(raw, '$.identity.parameters_identity'))
  if (hasParameters !== (parametersIdentity !== null)) unsupported('merge_parameters')
  const inputDigest = text(item.input_digest, '$.identity.input_digest')
  if (!/^sha256:[0-9a-f]{64}$/.test(inputDigest)) invalid('structure', '$.identity.input_digest')
  return { rulesVersion, revisionVersion, parametersIdentity, inputDigest, hasParameters }
}

function decodeDerivation(
  value: unknown,
  budget: Readonly<PublishedDecodeBudget>,
  work: WorkCounter,
  references: ReferenceBudget,
): WireDerivation {
  const item = record(value, '$.derivation', DERIVATION_FIELDS)
  const samplesRaw = boundedList(item.samples, '$.derivation.samples', budget.derivationItems, work)
  const samples: WireSample[] = []
  const sampleIds = new Set<string>()
  const sampleBatch = new Map<string, BatchPrefix>()
  for (let index = 0; index < samplesRaw.length; index += 1) {
    const sample = decodeSample(samplesRaw[index], `$.derivation.samples[${index}]`, work)
    samples.push(sample)
    sampleIds.add(sample.id)
    sampleBatch.set(sample.id, sample.at)
  }
  const summaryRaw = boundedList(item.summary, '$.derivation.summary', budget.derivationItems, work)
  const summarySamples: string[] = []
  const summaryFacts: string[] = []
  for (let index = 0; index < summaryRaw.length; index += 1) {
    const refs = decodeMetric(summaryRaw[index], `$.derivation.summary[${index}]`, work)
    appendAll(summarySamples, refs.samples, work, references)
    appendAll(summaryFacts, refs.facts, work, references)
  }
  const coverageRaw = boundedList(item.coverage, '$.derivation.coverage', budget.derivationItems, work)
  const coverageFacts: string[] = []
  for (let index = 0; index < coverageRaw.length; index += 1) {
    appendAll(coverageFacts, decodeCoverage(coverageRaw[index], `$.derivation.coverage[${index}]`, work).facts, work, references)
  }
  const diagnostics = list(item.diagnostics, '$.derivation.diagnostics')
  work.spend(diagnostics.length)
  if (diagnostics.length > budget.derivationItems) indeterminate('compare_budget')
  for (let index = 0; index < diagnostics.length; index += 1) {
    decodeDeriveDiagnostic(diagnostics[index], `$.derivation.diagnostics[${index}]`)
  }
  if (samples.length + summaryRaw.length + coverageRaw.length + diagnostics.length > budget.derivationItems) {
    indeterminate('compare_budget')
  }
  const truncatedAt = nullable(item.truncated_at, (raw) => batch(raw, '$.derivation.truncated_at'))
  return {
    samples,
    sampleIds,
    sampleBatch,
    summarySamples,
    summaryFacts,
    coverageFacts,
    truncatedAt,
    summaryCount: summaryRaw.length,
    coverageCount: coverageRaw.length,
  }
}

/**
 * 严格解码 v2 wire。
 *
 * 调用前必须已完成顶层版本判定与全树预算扫描；本函数按白名单逐字段校验并构建自有投影。
 */
export function decodeV2(
  raw: Record<string, unknown>,
  context: PublishedAnalysisContext,
  budget: Readonly<PublishedDecodeBudget>,
  work: WorkCounter,
  validateInput: (raw: unknown, context: PublishedAnalysisContext) => AnalysisState,
): WireV2 {
  const top = record(raw, '$', TOP_FIELDS)
  const version = text(top.schema_version, '$.schema_version')
  if (version !== PUBLISHED_ANALYSIS_SCHEMA_VERSION) invalid('structure', '$.schema_version')
  // 只读规模预检：在任何自有投影或 v1 输入校验分配之前完成（root R1-5）。
  preflight(top, budget)
  const references: ReferenceBudget = { count: 0, limit: budget.referenceSlots }
  const identity = decodeIdentity(top.identity)
  const input = decodeInput(top.input, context, validateInput)
  const derivation = decodeDerivation(top.derivation, budget, work, references)
  const segments = record(top.segments, '$.segments', SEGMENTS_FIELDS, setOf('index'))
  const definitionsRaw = boundedList(segments.definitions, '$.segments.definitions', budget.definitions, work)
  const definitions: WireDefinition[] = []
  for (let index = 0; index < definitionsRaw.length; index += 1) {
    definitions.push(decodeDefinition(definitionsRaw[index], `$.segments.definitions[${index}]`, work, references))
  }
  const revisionsRaw = boundedList(segments.revisions, '$.segments.revisions', budget.revisions, work)
  const revisions: WireRevision[] = []
  let changes = 0
  for (let index = 0; index < revisionsRaw.length; index += 1) {
    const revision = decodeRevision(revisionsRaw[index], `$.segments.revisions[${index}]`, budget, work)
    changes += revision.changes.length
    if (changes > budget.changes) indeterminate('compare_budget')
    revisions.push(revision)
  }
  const build = decodeBuild(segments.build, '$.segments.build', work)
  const indexEntries = decodeIndex(Object.hasOwn(segments, 'index') ? segments.index : null, '$.segments.index', work)
  const total = definitions.length + revisions.length + changes
  if (total > budget.compareSlots) indeterminate('compare_budget')
  return {
    identity,
    input,
    derivation,
    definitions,
    revisions,
    build,
    index: indexEntries,
    counts: {
      definitions: definitions.length,
      revisions: revisions.length,
      changes,
      samples: derivation.samples.length,
      summary: derivation.summaryCount,
      coverage: derivation.coverageCount,
    },
  }
}
