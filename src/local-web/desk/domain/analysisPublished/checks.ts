/**
 * D28 TP16 B03：v2 wire 的机械自洽检查。
 *
 * 对齐 core `check_derivation_semantics` / `check_wire_semantics` 的**机械可判**部分，
 * 并叠加两项前端加严（已由 root 裁决）：
 * - definition 的事实／样本引用封闭；
 * - 引入时序：definition 引用的事实／样本不得晚于其首次被引入的 revision。
 *
 * 不做：派生数值对照、def_id／input_digest 复算、对象 roster 归属推断、合并语义重算。
 */

import { indeterminate, invalid } from './errors'
import type { WorkCounter } from './budget'
import { comparePrefix, prefixKey } from './budget'
import type { BatchPrefix, PublishedDecodeBudget } from './types'
import type { WireDefinition, WireV2 } from './wire'

export interface WireSuccessor {
  to: string
  /** 该替换／合并边建立的批次；查询只使用 `at <= prefix` 的边。 */
  at: BatchPrefix
}

export interface CheckResult {
  definitionsById: ReadonlyMap<string, WireDefinition>
  /** def_id → 首次被事件引入的批次；未被发布的定义可能缺失。 */
  firstVisible: ReadonlyMap<string, BatchPrefix>
  /** def_id → 它被替换／合并成的唯一下一个 def_id（同一条 from 不允许改指向）。 */
  successors: ReadonlyMap<string, WireSuccessor>
  /** 段定义 core_facts 倒排；与 core `fact_segments` 同范围。 */
  factToSegments: ReadonlyMap<string, readonly string[]>
}

function requireDefinition(
  definitions: ReadonlyMap<string, WireDefinition>,
  id: string,
  kind: 'candidate' | 'segment' | 'relation',
): WireDefinition {
  const definition = definitions.get(id)
  if (definition === undefined || definition.kind !== kind) invalid('definition_reference')
  return definition
}

function containsAllImpl(haystack: readonly string[], needles: readonly string[], work: WorkCounter): boolean {
  if (needles.length === 0) return true
  if (needles.length <= 8) {
    for (const needle of needles) {
      // 先计 `includes` 的线性扫描，再执行，避免小 needles 分支绕过 work。
      work.spend(haystack.length)
      if (!haystack.includes(needle)) return false
    }
    return true
  }
  // 先计 Set 构建，再分配（root R1-4）。
  work.spend(haystack.length)
  const set = new Set(haystack)
  for (const needle of needles) {
    work.spend()
    if (!set.has(needle)) return false
  }
  return true
}

/**
 * 直接导出以允许单元测试精确验证"先计工作、再扫描/分配"；产品路径经 `replayRevisions` 调用。
 * 导出不表示它是公共 API，`index.ts` 不 re-export。
 */
export function containsAll(haystack: readonly string[], needles: readonly string[], work: WorkCounter): boolean {
  return containsAllImpl(haystack, needles, work)
}

/** 定义表：id 唯一、kind 分桶、关系两端必须是候选逻辑 id。 */
function collectDefinitions(
  wire: WireV2,
  work: WorkCounter,
): { byId: Map<string, WireDefinition> } {
  const byId = new Map<string, WireDefinition>()
  const candidateLogic = new Set<string>()
  for (const definition of wire.definitions) {
    work.spend()
    if (byId.has(definition.id)) invalid('definition_reference', '$.segments.definitions')
    byId.set(definition.id, definition)
    if (definition.kind === 'candidate') candidateLogic.add(definition.logicId as string)
  }
  for (const definition of wire.definitions) {
    if (definition.kind !== 'relation') continue
    work.spend()
    const relation = definition.relation as { left: string; right: string }
    if (!candidateLogic.has(relation.left) || !candidateLogic.has(relation.right)) {
      invalid('definition_reference', '$.segments.definitions')
    }
  }
  return { byId }
}

/** 派生自洽：样本时间、唯一性与引用封闭（对照 core `check_derivation_semantics`）。 */
function checkDerivation(wire: WireV2, budget: Readonly<PublishedDecodeBudget>, work: WorkCounter): void {
  const sampleIds = new Set<string>()
  let references = 0
  const maxBatch = wire.input.maxBatch
  for (const sample of wire.derivation.samples) {
    work.spend()
    references += 1
    if (sampleIds.has(sample.id)) invalid('definition_reference', '$.derivation.samples')
    sampleIds.add(sample.id)
    if (maxBatch === null || comparePrefix(sample.at, maxBatch) > 0) invalid('future_data', '$.derivation.samples')
    for (const fact of sample.facts) {
      work.spend()
      references += 1
      if (!wire.input.factIds.has(fact)) invalid('definition_reference', '$.derivation.samples')
    }
  }
  for (const sample of wire.derivation.summarySamples) {
    work.spend()
    references += 1
    if (!sampleIds.has(sample)) invalid('definition_reference', '$.derivation.summary')
  }
  for (const fact of wire.derivation.summaryFacts) {
    work.spend()
    references += 1
    if (!wire.input.factIds.has(fact)) invalid('definition_reference', '$.derivation.summary')
  }
  for (const fact of wire.derivation.coverageFacts) {
    work.spend()
    references += 1
    if (!wire.input.factIds.has(fact)) invalid('definition_reference', '$.derivation.coverage')
  }
  if (wire.derivation.truncatedAt !== null) {
    if (maxBatch === null || comparePrefix(wire.derivation.truncatedAt, maxBatch) > 0) {
      invalid('future_data', '$.derivation.truncated_at')
    }
  }
  if (references > budget.referenceSlots) indeterminate('compare_budget')
}

interface ReplayCheckResult {
  firstVisible: Map<string, BatchPrefix>
  successors: Map<string, WireSuccessor>
}

/** 修订重放：引用封闭、活跃逻辑 id 唯一、事件严格递增且属于输入批次。 */
function replayRevisions(
  wire: WireV2,
  definitions: ReadonlyMap<string, WireDefinition>,
  work: WorkCounter,
): ReplayCheckResult {
  const firstVisible = new Map<string, BatchPrefix>()
  const successors = new Map<string, WireSuccessor>()
  const retired = new Set<string>()
  const inputBatches = new Set<string>()
  work.spend(wire.input.factBatch.size)
  for (const at of wire.input.factBatch.values()) inputBatches.add(prefixKey(at))
  const activeCandidates = new Map<string, string>()
  const activeSegments = new Map<string, string>()
  let previousAt: BatchPrefix | null = null

  const markVisible = (id: string, at: BatchPrefix): void => {
    if (!firstVisible.has(id)) firstVisible.set(id, at)
  }
  /**
   * 记录一条替换／合并边（root R1-7）：
   * - 禁止自替换与回到已退役定义；
   * - 同一条 `from` 只允许一个后继，不允许"最后一次覆盖"改写退役链；
   * - 建立前检测环。依据 Rust 有效输出：57 夹具中没有重复 previous／from，故这些形态
   *   在本批按 `invalid(replay_order)` 明确拒绝，不伪称找到完整退役链。
   */
  const link = (from: string, to: string, at: BatchPrefix): void => {
    if (from === to) invalid('replay_order', '$.segments.revisions')
    if (retired.has(to)) invalid('replay_order', '$.segments.revisions')
    const existing = successors.get(from)
    if (existing !== undefined) {
      if (existing.to !== to) invalid('replay_order', '$.segments.revisions')
      return
    }
    let cursor: string | undefined = to
    let steps = 0
    while (cursor !== undefined) {
      work.spend()
      if (cursor === from) invalid('replay_order', '$.segments.revisions')
      const next: WireSuccessor | undefined = successors.get(cursor)
      cursor = next?.to
      steps += 1
      if (steps > definitions.size + 1) invalid('replay_order', '$.segments.revisions')
    }
    successors.set(from, { to, at })
  }

  for (const revision of wire.revisions) {
    work.spend()
    if (previousAt !== null && comparePrefix(revision.at, previousAt) <= 0) {
      invalid('replay_order', '$.segments.revisions')
    }
    if (!inputBatches.has(prefixKey(revision.at))) invalid('replay_order', '$.segments.revisions')
    previousAt = revision.at
    for (const change of revision.changes) {
      work.spend()
      const ids = change.defIds
      switch (change.kind) {
        case 'candidate_add': {
          const definition = requireDefinition(definitions, ids[0], 'candidate')
          if (retired.has(definition.id)) invalid('replay_order', '$.segments.revisions')
          markVisible(definition.id, revision.at)
          if (activeCandidates.has(definition.logicId as string)) invalid('replay_order', '$.segments.revisions')
          activeCandidates.set(definition.logicId as string, definition.id)
          break
        }
        case 'candidate_replace': {
          const previous = requireDefinition(definitions, ids[0], 'candidate')
          const current = requireDefinition(definitions, ids[1], 'candidate')
          if (previous.logicId !== current.logicId) invalid('replay_order', '$.segments.revisions')
          if (activeCandidates.get(previous.logicId as string) !== previous.id) {
            invalid('replay_order', '$.segments.revisions')
          }
          markVisible(current.id, revision.at)
          activeCandidates.set(previous.logicId as string, current.id)
          retired.add(previous.id)
          link(previous.id, current.id, revision.at)
          break
        }
        case 'candidate_remove': {
          const definition = requireDefinition(definitions, ids[0], 'candidate')
          if (activeCandidates.get(definition.logicId as string) !== definition.id) {
            invalid('replay_order', '$.segments.revisions')
          }
          activeCandidates.delete(definition.logicId as string)
          retired.add(definition.id)
          break
        }
        case 'segment_add': {
          const definition = requireDefinition(definitions, ids[0], 'segment')
          if (retired.has(definition.id)) invalid('replay_order', '$.segments.revisions')
          markVisible(definition.id, revision.at)
          if (activeSegments.has(definition.logicId as string)) invalid('replay_order', '$.segments.revisions')
          activeSegments.set(definition.logicId as string, definition.id)
          break
        }
        case 'segment_replace': {
          const previous = requireDefinition(definitions, ids[0], 'segment')
          const current = requireDefinition(definitions, ids[1], 'segment')
          markVisible(current.id, revision.at)
          if (previous.logicId === current.logicId) {
            if (activeSegments.get(previous.logicId as string) !== previous.id) {
              invalid('replay_order', '$.segments.revisions')
            }
            activeSegments.set(previous.logicId as string, current.id)
          } else {
            if (activeSegments.get(previous.logicId as string) !== previous.id) {
              invalid('replay_order', '$.segments.revisions')
            }
            activeSegments.delete(previous.logicId as string)
            if (!containsAll(current.coreSamples, previous.coreSamples, work)
              || !containsAll(current.coreFacts, previous.coreFacts, work)) {
              invalid('definition_reference', '$.segments.revisions')
            }
            if (activeSegments.has(current.logicId as string)) invalid('replay_order', '$.segments.revisions')
            activeSegments.set(current.logicId as string, current.id)
          }
          retired.add(previous.id)
          link(previous.id, current.id, revision.at)
          break
        }
        case 'segment_merge': {
          if (ids.length < 2) invalid('definition_reference', '$.segments.revisions')
          const into = requireDefinition(definitions, ids[ids.length - 1], 'segment')
          markVisible(into.id, revision.at)
          for (let index = 0; index < ids.length - 1; index += 1) {
            work.spend()
            const from = requireDefinition(definitions, ids[index], 'segment')
            if (activeSegments.get(from.logicId as string) !== from.id) {
              invalid('replay_order', '$.segments.revisions')
            }
            activeSegments.delete(from.logicId as string)
            retired.add(from.id)
            link(from.id, into.id, revision.at)
          }
          if (activeSegments.has(into.logicId as string)) invalid('replay_order', '$.segments.revisions')
          activeSegments.set(into.logicId as string, into.id)
          break
        }
        case 'segment_remove': {
          const definition = requireDefinition(definitions, ids[0], 'segment')
          if (activeSegments.get(definition.logicId as string) !== definition.id) {
            invalid('replay_order', '$.segments.revisions')
          }
          activeSegments.delete(definition.logicId as string)
          retired.add(definition.id)
          break
        }
        case 'relation_add': {
          requireDefinition(definitions, ids[0], 'relation')
          break
        }
        default:
          invalid('structure', '$.segments.revisions')
      }
    }
  }
  return { firstVisible, successors }
}

/** 构建边界、使用量自洽与可选索引。 */
function checkBuild(wire: WireV2, budget: Readonly<PublishedDecodeBudget>, work: WorkCounter): void {
  const build = wire.build
  if (build.complete !== (build.interruptedAt === null)) invalid('build_mismatch', '$.segments.build')
  const last = wire.revisions.length === 0 ? null : wire.revisions[wire.revisions.length - 1].at
  if (last === null) {
    if (build.covered !== null) invalid('build_mismatch', '$.segments.build.covered')
  } else if (build.covered === null || comparePrefix(build.covered, last) !== 0) {
    invalid('build_mismatch', '$.segments.build.covered')
  }
  if (build.covered !== null && build.interruptedAt !== null
    && comparePrefix(build.interruptedAt, build.covered) <= 0) {
    invalid('build_mismatch', '$.segments.build.interrupted_at')
  }
  const usage = build.usage
  let candidateDefs = 0
  let segmentDefs = 0
  let relationDefs = 0
  for (const definition of wire.definitions) {
    work.spend()
    if (definition.kind === 'candidate') candidateDefs += 1
    else if (definition.kind === 'segment') segmentDefs += 1
    else relationDefs += 1
  }
  if (usage.entries !== wire.revisions.length
    || usage.committedBatches !== wire.revisions.length
    || usage.candidateDefs !== candidateDefs
    || usage.segmentDefs !== segmentDefs
    || usage.relationDefs !== relationDefs
    || usage.poolRefs > budget.compareSlots
    || usage.definitionChecks > budget.compareSlots) {
    invalid('usage_mismatch', '$.segments.build.usage')
  }
  if (wire.index !== null) {
    let previous = 0
    for (const entry of wire.index) {
      work.spend()
      if (entry.entryIndex === 0
        || entry.entryIndex <= previous
        || entry.entryIndex > wire.revisions.length
        || comparePrefix(wire.revisions[entry.entryIndex - 1].at, entry.at) !== 0) {
        invalid('index_mismatch', '$.segments.index')
      }
      previous = entry.entryIndex
    }
  }
}

/**
 * 引用封闭 + 引入时序（前端加严，见文件头）。
 *
 * root R1-6：**所有** definition 都必须通过事实／样本存在性检查；只有被 revision 引入过的
 * 定义才额外检查"引用不得晚于引入批次"。未引用定义同样不允许悬空引用。
 */
function checkReferences(
  wire: WireV2,
  firstVisible: ReadonlyMap<string, BatchPrefix>,
  budget: Readonly<PublishedDecodeBudget>,
  work: WorkCounter,
): void {
  let references = 0
  for (const definition of wire.definitions) {
    work.spend(definition.refFacts.length + definition.refSamples.length)
    references += definition.refFacts.length + definition.refSamples.length
    if (references > budget.referenceSlots) indeterminate('compare_budget')
    const first = firstVisible.get(definition.id)
    for (const fact of definition.refFacts) {
      const at = wire.input.factBatch.get(fact)
      if (at === undefined) invalid('definition_reference', '$.segments.definitions')
      if (first !== undefined && comparePrefix(at, first) > 0) {
        invalid('future_data', '$.segments.definitions')
      }
    }
    for (const sample of definition.refSamples) {
      const at = wire.derivation.sampleBatch.get(sample)
      if (at === undefined) invalid('definition_reference', '$.segments.definitions')
      if (first !== undefined && comparePrefix(at, first) > 0) {
        invalid('future_data', '$.segments.definitions')
      }
    }
  }
}

function buildFactIndex(
  wire: WireV2,
  budget: Readonly<PublishedDecodeBudget>,
  work: WorkCounter,
): Map<string, string[]> {
  const index = new Map<string, string[]>()
  let slots = 0
  for (const definition of wire.definitions) {
    if (definition.kind !== 'segment') continue
    for (const fact of definition.coreFacts) {
      work.spend()
      slots += 1
      if (slots > budget.referenceSlots) indeterminate('compare_budget')
      const bucket = index.get(fact)
      if (bucket === undefined) index.set(fact, [definition.id])
      else bucket.push(definition.id)
    }
  }
  return index
}

/**
 * 执行全部机械检查；任一失败抛 `PublishedDecodeFailure`。
 *
 * 顺序：定义表 → 派生自洽 → 修订重放 → build／usage／index → 引用封闭与引入时序 → 倒排。
 */
export function checkWire(
  wire: WireV2,
  budget: Readonly<PublishedDecodeBudget>,
  work: WorkCounter,
): CheckResult {
  const { byId } = collectDefinitions(wire, work)
  checkDerivation(wire, budget, work)
  const { firstVisible, successors } = replayRevisions(wire, byId, work)
  checkBuild(wire, budget, work)
  checkReferences(wire, firstVisible, budget, work)
  const factToSegments = buildFactIndex(wire, budget, work)
  return { definitionsById: byId, firstVisible, successors, factToSegments }
}
