/**
 * D28 TP16 B03：已通过机械检查的 wire 的惰性查询。
 *
 * - 查询只读自有投影（revisions／definitions／factBatch／firstVisible／successors／倒排），
 *   不引用原值；校验后修改 raw 不影响结果。
 * - 每次查询使用独立工作预算；重放批数、活跃段数、引用槽与 work 都**先于新增／遍历**检查，
 *   中途超限即失败，不依赖最终值（root R1-3）。
 * - 所有入口统一拒绝非法前缀（root R1-2）。
 * - successor 边带建立批次；`reaches` 只使用 `at <= prefix` 的边，不读未来链（root R1-7）。
 */

import { PublishedQueryFailure } from './errors'
import { WorkCounter, comparePrefix, normalizeQueryBudget } from './budget'
import type { WireSuccessor } from './checks'
import type { BatchPrefix, PublishedQueryBudget, PublishedResolution } from './types'
import type { WireChange, WireDefinition, WireRevision } from './wire'

export interface QueryEngine {
  isQueryable(prefix: BatchPrefix): boolean
  segmentsAt(prefix: BatchPrefix, budget?: Partial<PublishedQueryBudget>): string[]
  resolve(prefix: BatchPrefix, factId: string, budget?: Partial<PublishedQueryBudget>): PublishedResolution
}

export interface QueryEngineInput {
  revisions: readonly WireRevision[]
  definitionsById: ReadonlyMap<string, WireDefinition>
  factBatch: ReadonlyMap<string, BatchPrefix>
  firstVisible: ReadonlyMap<string, BatchPrefix>
  successors: ReadonlyMap<string, WireSuccessor>
  factToSegments: ReadonlyMap<string, readonly string[]>
  covered: BatchPrefix | null
  baseBudget: PublishedQueryBudget
}

/** 查询前缀必须是有限时间与非负安全整数的批次键；缺失字段同样拒绝。 */
function validatePrefix(prefix: unknown): asserts prefix is BatchPrefix {
  if (typeof prefix !== 'object' || prefix === null || Array.isArray(prefix)) {
    throw new PublishedQueryFailure('invalid_prefix')
  }
  const item = prefix as Record<string, unknown>
  if (!Object.hasOwn(item, 't_s') || !Object.hasOwn(item, 'record_index')) {
    throw new PublishedQueryFailure('invalid_prefix')
  }
  if (typeof item.t_s !== 'number' || !Number.isFinite(item.t_s)) {
    throw new PublishedQueryFailure('invalid_prefix')
  }
  if (typeof item.record_index !== 'number' || !Number.isSafeInteger(item.record_index) || item.record_index < 0) {
    throw new PublishedQueryFailure('invalid_prefix')
  }
}

/** 比较排序的保守工作上界：`n * ceil(log2 n)`。 */
function sortWork(size: number): number {
  if (size <= 1) return 0
  return size * Math.ceil(Math.log2(size))
}

interface ReplaySegmentsResult {
  segments: Map<string, string>
}

/** 单次重放的活跃段状态；引用槽随增删同步维护，先检查再写入。 */
function replaySegments(
  prefix: BatchPrefix,
  budget: PublishedQueryBudget,
  work: WorkCounter,
  input: QueryEngineInput,
): ReplaySegmentsResult {
  if (input.covered === null || comparePrefix(prefix, input.covered) > 0) {
    throw new PublishedQueryFailure('outside_published_prefix')
  }
  const segments = new Map<string, string>()
  const refs = new Map<string, number>()
  let slots = 0

  const addSegment = (definition: WireDefinition): void => {
    const count = definition.refFacts.length + definition.refSamples.length
    work.spend()
    if (segments.size + 1 > budget.materializedSegments) {
      throw new PublishedQueryFailure('query_budget')
    }
    if (slots + count > budget.referenceSlots) {
      throw new PublishedQueryFailure('query_budget')
    }
    const logicId = definition.logicId as string
    segments.set(logicId, definition.id)
    refs.set(logicId, count)
    slots += count
  }
  const removeSegment = (logicId: string): void => {
    const count = refs.get(logicId)
    if (count !== undefined) {
      slots -= count
      refs.delete(logicId)
    }
    segments.delete(logicId)
  }
  const requireDefinition = (id: string): WireDefinition => {
    const definition = input.definitionsById.get(id)
    if (definition === undefined) throw new PublishedQueryFailure('definition_reference')
    return definition
  }
  const applyChange = (change: WireChange): void => {
    const ids = change.defIds
    switch (change.kind) {
      case 'segment_add':
        addSegment(requireDefinition(ids[0]))
        break
      case 'segment_replace': {
        const previous = requireDefinition(ids[0])
        const current = requireDefinition(ids[1])
        removeSegment(previous.logicId as string)
        addSegment(current)
        break
      }
      case 'segment_merge': {
        for (let index = 0; index < ids.length - 1; index += 1) {
          work.spend()
          removeSegment(requireDefinition(ids[index]).logicId as string)
        }
        addSegment(requireDefinition(ids[ids.length - 1]))
        break
      }
      case 'segment_remove':
        removeSegment(requireDefinition(ids[0]).logicId as string)
        break
      default:
        // candidate / relation 事件不影响段查询。
        break
    }
  }

  let batches = 0
  for (const revision of input.revisions) {
    if (comparePrefix(revision.at, prefix) > 0) break
    batches += 1
    if (batches > budget.replayBatches) throw new PublishedQueryFailure('query_budget')
    work.spend()
    for (const change of revision.changes) {
      work.spend()
      applyChange(change)
    }
  }
  return { segments }
}

function reaches(
  from: string,
  target: string,
  successors: ReadonlyMap<string, WireSuccessor>,
  prefix: BatchPrefix,
  work: WorkCounter,
  definitionCount: number,
): boolean {
  let cursor: string | undefined = from
  let steps = 0
  while (cursor !== undefined) {
    if (cursor === target) return true
    work.spend()
    const edge = successors.get(cursor)
    if (edge === undefined) return false
    // 只允许当前前缀已建立的边；否则会把未来替换链当成已发生的退役关系。
    if (comparePrefix(edge.at, prefix) > 0) return false
    cursor = edge.to
    steps += 1
    if (steps > definitionCount + 1) throw new PublishedQueryFailure('definition_reference')
  }
  return false
}

function resolveAt(
  prefix: BatchPrefix,
  factId: string,
  budget: PublishedQueryBudget,
  input: QueryEngineInput,
): PublishedResolution {
  const work = new WorkCounter(budget.work, 'query')
  const { segments } = replaySegments(prefix, budget, work, input)
  const factAt = input.factBatch.get(factId)
  if (factAt === undefined) return { kind: 'not_found' }
  if (comparePrefix(factAt, prefix) > 0) return { kind: 'not_visible', reason: 'future_fact' }
  const matches: WireDefinition[] = []
  for (const id of segments.values()) {
    const definition = input.definitionsById.get(id)
    if (definition === undefined) throw new PublishedQueryFailure('definition_reference')
    work.spend(definition.coreFacts.length)
    if (definition.coreFacts.includes(factId)) matches.push(definition)
  }
  if (matches.length > 1) {
    const ids = matches.map((definition) => definition.logicId as string)
    work.spend(ids.length + sortWork(ids.length))
    return { kind: 'ambiguous', segments: ids.sort() }
  }
  if (matches.length === 0) return { kind: 'not_visible', reason: 'not_yet_organized' }
  const current = matches[0]
  let best: WireDefinition | null = null
  let bestFirst: BatchPrefix | null = null
  for (const candidateId of input.factToSegments.get(factId) ?? []) {
    work.spend()
    if (candidateId === current.id) continue
    const candidate = input.definitionsById.get(candidateId)
    if (candidate === undefined) continue
    const first = input.firstVisible.get(candidateId)
    if (first === undefined || comparePrefix(first, prefix) > 0) continue
    if (!reaches(candidateId, current.id, input.successors, prefix, work, input.definitionsById.size)) continue
    if (best === null || bestFirst === null || comparePrefix(bestFirst, first) < 0) {
      best = candidate
      bestFirst = first
    }
  }
  if (best === null || bestFirst === null) return { kind: 'found', segment: current.logicId as string }
  return {
    kind: 'replaced',
    segment: current.logicId as string,
    previousSegment: best.logicId as string,
    previousDefinition: best.id,
  }
}

/** 用已检查的 wire 创建查询引擎；`covered` 为零覆盖时任何查询都拒绝。 */
export function createQueryEngine(input: QueryEngineInput): QueryEngine {
  return {
    isQueryable(prefix) {
      validatePrefix(prefix)
      return input.covered !== null && comparePrefix(prefix, input.covered) <= 0
    },
    segmentsAt(prefix, overrides) {
      validatePrefix(prefix)
      const budget = normalizeQueryBudget(input.baseBudget, overrides)
      const work = new WorkCounter(budget.work, 'query')
      const { segments } = replaySegments(prefix, budget, work, input)
      const ids = [...segments.keys()]
      work.spend(ids.length + sortWork(ids.length))
      return ids.sort()
    },
    resolve(prefix, factId, overrides) {
      validatePrefix(prefix)
      return resolveAt(prefix, factId, normalizeQueryBudget(input.baseBudget, overrides), input)
    },
  }
}
