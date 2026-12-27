/**
 * D28 TP16 B03：`wbr.analysis/v2` 前端机械解码的公共类型、枚举白名单与预算默认值。
 *
 * 本模块只表达"结构 / 引用 / 时序 / 活跃集合"层面的检查口径，不重建派生、不复算身份哈希。
 * 枚举集合逐项对照 `src/wbr-core/src/analysis/published.rs` 的 `published_copy_enum!`
 * 与 `derive.rs`／`analysis.rs`／`revision.rs`／`segments.rs` 的源枚举；不得以夹具中出现过的值当全集。
 */

/** v2 顶层协议版本；其他版本一律 `unsupported`。 */
export const PUBLISHED_ANALYSIS_SCHEMA_VERSION = 'wbr.analysis/v2'
/** 当前规则版本（与 core `RULES_VERSION` 同值，逐字比较）。 */
export const PUBLISHED_ANALYSIS_RULES_VERSION = 'wbr.analysis.rules.1'
/** 当前修订版本（与 core `REVISION_VERSION` 同值，逐字比较）。 */
export const PUBLISHED_ANALYSIS_REVISION_VERSION = 'wbr.analysis.revision.1'

/** 批次键：时间位模式与记录序号共同构成稳定通知点（不含 sub_index）。 */
export interface BatchPrefix {
  t_s: number
  record_index: number
}

/** 解码／查询预算。数值默认逐项对照 core；注入只允许收紧。 */
export interface PublishedDecodeBudget {
  /** wire 全树节点上限（core `MAX_WIRE_NODES`）。 */
  wireNodes: number
  /** wire 全树估算字节上限（core `MAX_WIRE_BYTES`）。 */
  wireBytes: number
  /** wire 全树嵌套深度上限（core `MAX_WIRE_DEPTH`）。 */
  wireDepth: number
  /** wire 全树引用槽上限（core 扫描用 `max_compare_slots`）。 */
  wireSlots: number
  /** 定义数上限（core `MAX_DEFINITIONS`）。 */
  definitions: number
  /** 修订条目上限（core `MAX_REVISIONS`）。 */
  revisions: number
  /** 变更事件上限（core `MAX_CHANGES`）。 */
  changes: number
  /** 派生投影条目上限（core `MAX_DERIVATION_ITEMS`）。 */
  derivationItems: number
  /** 对照槽上限（core `MAX_COMPARE_SLOTS`），同时约束定义引用与倒排槽。 */
  compareSlots: number
  /** 定义引用槽上限（前端倒排与引用检查共用）。 */
  referenceSlots: number
  /** 查询重放批数上限（core `RevisionQueryBudget::max_replay_batches`）。 */
  replayBatches: number
  /** 查询物化段数上限（core `max_materialized_segments`）。 */
  materializedSegments: number
  /** 累计工作上限（core `max_work` 量级）；所有遍历都计入。 */
  work: number
}

/** 与 core 默认值逐项一致；注入只能更严。 */
export const PUBLISHED_DECODE_BUDGET: PublishedDecodeBudget = Object.freeze({
  wireNodes: 1_000_000,
  wireBytes: 64 * 1024 * 1024,
  wireDepth: 32,
  wireSlots: 2_000_000,
  definitions: 200_000,
  revisions: 200_000,
  changes: 2_000_000,
  derivationItems: 400_000,
  compareSlots: 2_000_000,
  referenceSlots: 2_000_000,
  replayBatches: 65_536,
  materializedSegments: 65_536,
  work: 20_000_000,
})

/** 单次查询预算；默认取解码预算的查询字段。 */
export interface PublishedQueryBudget {
  replayBatches: number
  materializedSegments: number
  referenceSlots: number
  work: number
}

/** 失败原因；`wire_budget`／`compare_budget`／`work_budget`／`query_budget` 均属 `indeterminate`。 */
export type PublishedReason =
  | 'schema_version'
  | 'rules_version'
  | 'revision_version'
  | 'merge_parameters'
  | 'structure'
  | 'sensitive_key'
  | 'input_invalid'
  | 'definition_reference'
  | 'replay_order'
  | 'future_data'
  | 'build_mismatch'
  | 'usage_mismatch'
  | 'index_mismatch'
  | 'wire_budget'
  | 'compare_budget'
  | 'work_budget'
  | 'query_budget'

/** 解码结果状态：只有 `wire_checked` 表示结构／自洽通过，**不**表示 Rust 语义授信。 */
export type PublishedState = 'wire_checked' | 'unsupported' | 'invalid' | 'indeterminate'

/** 解析结果；与 core `SelectionResolution` 同形，但由 wire 重放得到。 */
export type PublishedResolution =
  | { kind: 'found'; segment: string }
  | { kind: 'replaced'; segment: string; previousSegment: string; previousDefinition: string }
  | { kind: 'ambiguous'; segments: string[] }
  | { kind: 'not_visible'; reason: 'future_fact' | 'not_yet_organized' }
  | { kind: 'not_found' }

/** 查询越界／预算不足／非法前缀；调用方须与"结构无效"分开处理。 */
export type PublishedQueryReason = 'outside_published_prefix' | 'query_budget' | 'definition_reference' | 'invalid_prefix'

/** 身份视图：原样标注，未授信，禁止用作缓存键或完整性证明。 */
export interface PublishedIdentityView {
  rulesVersion: string
  revisionVersion: string
  parametersIdentity: string | null
  inputDigest: string
  /** 固定 `false`：本对象只由 wire 原样投影，未经 canonical 复算。 */
  trusted: false
}

export interface PublishedCounts {
  definitions: number
  revisions: number
  changes: number
  samples: number
  summary: number
  coverage: number
}

/** 已通过机械检查的查询入口；内部状态自有，不引用可变 raw。 */
export interface PublishedAnalysis {
  /**
   * 结构层面的完整／部分；不是 Rust `Verified`／`PartialVerified`。
   * `derivation.truncated_at`（派生截断）与 `segments.build.complete`（修订日志）任一
   * 为部分即标 `partial`，二者语义独立。
   */
  wireState: 'complete' | 'partial'
  /** partial 发布为 true：派生或修订至少一项只覆盖已发布前缀。 */
  limited: boolean
  identity: PublishedIdentityView
  counts: PublishedCounts
  covered: Readonly<BatchPrefix> | null
  /**
   * 发布中断点：修订中断（`segments.build.interrupted_at`）与派生截断
   * （`derivation.truncated_at`）两个真实截断点的较早者；无截断为 null。
   * 只作机械投影，不是 Rust `PartialVerified` 证明。
   */
  interruptedAt: Readonly<BatchPrefix> | null
  isQueryable(prefix: BatchPrefix): boolean
  segmentsAt(prefix: BatchPrefix, budget?: Partial<PublishedQueryBudget>): string[]
  resolve(prefix: BatchPrefix, factId: string, budget?: Partial<PublishedQueryBudget>): PublishedResolution
}

/** 解码入口返回值。 */
export interface PublishedAnalysisState {
  state: PublishedState
  raw: unknown
  reason?: PublishedReason
  wireState?: 'complete' | 'partial'
  published?: PublishedAnalysis
}

/** 解码上下文：与 v1 `AnalysisContext` 同形，由 manifest／roster 提供。 */
export interface PublishedAnalysisContext {
  objectIds: readonly string[]
  selfObjectId?: string
  recordedEndSeconds?: number
}

// ---------------------------------------------------------------------------
// 枚举白名单（逐项对照 core）
// ---------------------------------------------------------------------------

export const PUBLISHED_TOP_LEVEL_FIELDS: readonly string[] = ['schema_version', 'identity', 'input', 'derivation', 'segments']

/** 已知敏感键；出现即拒绝，不降级为普通未知字段（core `SENSITIVE_KEYS`）。 */
export const PUBLISHED_SENSITIVE_KEYS: readonly string[] = [
  'source_path',
  'path',
  'db_id',
  'player_id',
  'account_id',
  'nickname',
  'replay_path',
  'file_path',
]

export const PUBLISHED_CHANNELS: readonly string[] = [
  'damage_received',
  'cumulative_enemy',
  'cumulative_spot',
  'cumulative_agro',
  'hp',
  'max_hp',
  'regenerated_health',
  'regeneration_health',
  'battle_result',
]
export const PUBLISHED_PHASES: readonly string[] = ['battle', 'tail']
export const PUBLISHED_SUPPORT_KINDS: readonly string[] = ['point', 'between']
export const PUBLISHED_UNKNOWN_REASONS: readonly string[] = [
  'first_observed',
  'new_weapon_observed',
  'reset_observed',
  'open_start',
  'open_end',
  'crosses_window',
  'crosses_stage',
  'missing_channel',
  'ambiguous_direction',
  'non_comparable',
  'arithmetic_overflow',
]
export const PUBLISHED_CONFLICT_KINDS: readonly string[] = [
  'cumulative_decrease',
  'regeneration_decrease',
  'invalid_reset_state',
  'ambiguous_direction',
]
export const PUBLISHED_DAMAGE_DIRECTIONS: readonly string[] = ['incoming', 'outgoing', 'ambiguous']
export const PUBLISHED_METRIC_FAMILIES: readonly string[] = [
  'incoming_events',
  'outgoing_events',
  'enemy_cumulative',
  'spot_cumulative',
  'agro_cumulative',
  'hp_readings',
  'regenerated_health',
  'regeneration_pool',
  'max_hp',
]
export const PUBLISHED_METRIC_UNITS: readonly string[] = ['damage', 'health', 'events']
export const PUBLISHED_METRIC_STATUSES: readonly string[] = ['known', 'partial', 'conflict', 'unavailable']
export const PUBLISHED_METRIC_SCOPES: readonly string[] = ['whole_battle']
export const PUBLISHED_COVERAGE_CLAIMS: readonly string[] = ['bounded', 'observed_notifications']
export const PUBLISHED_DERIVE_DIAGNOSTIC_CODES: readonly string[] = [
  'missing_channel',
  'missing_battle_result',
  'observation_limited',
  'cumulative_reset',
  'regeneration_decrease',
  'ambiguous_direction',
  'budget_truncated',
  'arithmetic_overflow',
]
export const PUBLISHED_EVIDENCE_THEMES: readonly string[] = [
  'recorded_damage_incoming',
  'recorded_damage_outgoing',
  'recorded_damage_ambiguous',
  'cumulative_enemy',
  'cumulative_spot',
  'cumulative_agro',
  'regeneration',
  'hp_readout',
]
export const PUBLISHED_CHANGE_REASONS: readonly string[] = [
  'first_observation',
  'support_extended',
  'theme_union',
  'anchor_advanced',
  'context_attached',
  'objects_changed',
  'status_changed',
  'cluster_merged',
  'retired',
]
export const PUBLISHED_REVISION_DIAGNOSTIC_CODES: readonly string[] = [
  'log_budget_truncated',
  'segment_budget_truncated',
  'definition_budget_truncated',
]
export const PUBLISHED_STAT_CATEGORIES: readonly string[] = ['enemy', 'spot', 'agro']
export const PUBLISHED_DEFINITION_KINDS: readonly string[] = ['candidate', 'segment', 'relation']
export const PUBLISHED_SAMPLE_KIND_TAGS: readonly string[] = [
  'damage_received',
  'cumulative_delta',
  'hp_change',
  'regeneration_delta',
  'regeneration_pool_read',
  'max_hp_read',
  'result_boundary',
]
