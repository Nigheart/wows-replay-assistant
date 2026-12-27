/**
 * D28 TP16 B03：`wbr.analysis/v2` 有界机械解码入口。
 *
 * 输出只有 `wire_checked`：结构、引用、引入时序、活跃唯一、事件时序与 build 边界通过，
 * **不**表示与 Rust canonical 重建一致。身份字段原样投影并标 `trusted: false`，
 * 禁止用于缓存键或完整性证明。
 *
 * 预算注入非法值（NaN／Infinity／负数／小数／放宽）抛 `RangeError`（调用方错误），
 * 不转换为 wire 无效；wire 相关的失败由 `PublishedDecodeFailure` 分类。
 */

import { validateAnalysisPayload } from '../analysis'
import type { AnalysisState } from '../analysis'
import { WorkCounter, comparePrefix, defaultQueryBudget, normalizeBudget, scanWireBudget } from './budget'
import { checkWire } from './checks'
import { PublishedDecodeFailure } from './errors'
import { createQueryEngine } from './replay'
import { decodeV2 } from './wire'
import type {
  BatchPrefix,
  PublishedAnalysis,
  PublishedAnalysisContext,
  PublishedAnalysisState,
  PublishedDecodeBudget,
} from './types'
import { PUBLISHED_ANALYSIS_SCHEMA_VERSION, PUBLISHED_SENSITIVE_KEYS } from './types'

export type {
  BatchPrefix,
  PublishedAnalysis,
  PublishedAnalysisContext,
  PublishedAnalysisState,
  PublishedDecodeBudget,
  PublishedIdentityView,
  PublishedQueryBudget,
  PublishedReason,
  PublishedResolution,
  PublishedState,
} from './types'
export { PUBLISHED_ANALYSIS_SCHEMA_VERSION, PUBLISHED_DECODE_BUDGET } from './types'
export { PublishedDecodeFailure, PublishedQueryFailure } from './errors'
export { comparePrefix, normalizeBudget, normalizeQueryBudget } from './budget'

function hasSensitiveKey(raw: Record<string, unknown>): boolean {
  for (const key in raw) {
    if (!Object.hasOwn(raw, key)) continue
    if (PUBLISHED_SENSITIVE_KEYS.includes(key)) return true
  }
  return false
}

/** 取两个批次前缀中较早者；只用既有 `comparePrefix` 顺序，不另立时序定义。 */
function earlierPrefix(
  left: Readonly<BatchPrefix> | null,
  right: Readonly<BatchPrefix> | null,
): Readonly<BatchPrefix> | null {
  if (left === null) return right
  if (right === null) return left
  return comparePrefix(left, right) <= 0 ? left : right
}

/**
 * 解码一份声明为 v2 的分析原值。
 *
 * 调用方需保证 `raw` 已由包层完成原始字节级重复键／敏感键扫描；本函数对已解析 Value 再做
 * analysis 子树的字节／节点／深度预算与结构检查（初次 `JSON.parse` 的内存不在本层控制内）。
 */
export function decodePublishedAnalysis(
  raw: unknown,
  context: PublishedAnalysisContext,
  overrides?: Partial<PublishedDecodeBudget>,
): PublishedAnalysisState {
  const budget = normalizeBudget(overrides)
  try {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
      return { state: 'invalid', raw, reason: 'structure' }
    }
    const item = raw as Record<string, unknown>
    if (typeof item.schema_version !== 'string') return { state: 'invalid', raw, reason: 'structure' }
    if (item.schema_version !== PUBLISHED_ANALYSIS_SCHEMA_VERSION) {
      return { state: 'unsupported', raw, reason: 'schema_version' }
    }
    if (hasSensitiveKey(item)) return { state: 'invalid', raw, reason: 'sensitive_key' }
    const work = new WorkCounter(budget.work)
    scanWireBudget(item, budget, work)
    const wire = decodeV2(item, context, budget, work, validateAnalysisPayload)
    const checked = checkWire(wire, budget, work)
    const engine = createQueryEngine({
      revisions: wire.revisions,
      definitionsById: checked.definitionsById,
      factBatch: wire.input.factBatch,
      firstVisible: checked.firstVisible,
      successors: checked.successors,
      factToSegments: checked.factToSegments,
      covered: wire.build.covered,
      baseBudget: defaultQueryBudget(budget),
    })
    const covered = wire.build.covered === null ? null : Object.freeze({ ...wire.build.covered })
    // 发布中断点取修订中断与派生截断两个真实截断点的较早者（同 core `PublishedBoundary`），
    // 只用既有 `comparePrefix` 顺序；无截断为 null。covered 仍只来自 wire，不越出。
    const buildInterrupted = wire.build.interruptedAt === null ? null : Object.freeze({ ...wire.build.interruptedAt })
    const derivedTruncated = wire.derivation.truncatedAt === null ? null : Object.freeze({ ...wire.derivation.truncatedAt })
    const interruptedAt = earlierPrefix(buildInterrupted, derivedTruncated)
    // 派生覆盖与修订日志分开：`segments.build.complete` 只描述修订日志，派生是否完整由
    // `derivation.truncated_at` 表达。二者任一为部分即标 partial/limited，避免把
    // 「派生截断 + 修订完整」误标成完整发布；不做 Rust 语义重建，也不越出已发布覆盖。
    const derivationPartial = derivedTruncated !== null
    const partial = derivationPartial || !wire.build.complete
    const published: PublishedAnalysis = Object.freeze({
      wireState: partial ? 'partial' : 'complete',
      limited: partial,
      identity: Object.freeze({
        rulesVersion: wire.identity.rulesVersion,
        revisionVersion: wire.identity.revisionVersion,
        parametersIdentity: wire.identity.parametersIdentity,
        inputDigest: wire.identity.inputDigest,
        trusted: false as const,
      }),
      counts: Object.freeze({ ...wire.counts }),
      covered,
      interruptedAt,
      isQueryable: engine.isQueryable,
      segmentsAt: engine.segmentsAt,
      resolve: engine.resolve,
    })
    return { state: 'wire_checked', raw, wireState: published.wireState, published }
  } catch (error) {
    if (error instanceof PublishedDecodeFailure) {
      return { state: error.kind, raw, reason: error.reason }
    }
    throw error
  }
}

/**
 * 统一入口：v2 走机械解码，其余原样交给 v1 校验器（行为逐字段不变）。
 *
 * v1 的 `partial`／`unavailable`／`unsupported`／`invalid` 语义保持不变；v2 新增
 * `wire_checked` 与 `indeterminate`，并只通过可选 `published` 暴露查询对象。
 */
export function decodeAnalysisPayload(raw: unknown, context: PublishedAnalysisContext): AnalysisState {
  if (
    typeof raw === 'object'
    && raw !== null
    && !Array.isArray(raw)
    && (raw as Record<string, unknown>).schema_version === PUBLISHED_ANALYSIS_SCHEMA_VERSION
  ) {
    const state = decodePublishedAnalysis(raw, context)
    return {
      status: state.state,
      raw,
      reason: state.reason,
      published: state.published,
    }
  }
  return validateAnalysisPayload(raw, context)
}
