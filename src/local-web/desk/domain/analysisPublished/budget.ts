/**
 * D28 TP16 B03：有界扫描、工作计数与批次键比较。
 *
 * 纪律（root 追加 A）：
 * - 扫描先于任何临时分配：不展开 `Object.keys/entries`、不先把整棵子树放入 pending、
 *   不对未做长度下界判断的字符串直接编码。
 * - 每个节点、键、字符串片段都计入累计 `work`；超限即 `indeterminate`，不能只看最终总数。
 * - 预算注入必须有限、非负、安全整数，且不得放宽默认值。
 */

import { PublishedQueryFailure, indeterminate, invalid } from './errors'
import type { BatchPrefix, PublishedDecodeBudget, PublishedQueryBudget } from './types'
import { PUBLISHED_DECODE_BUDGET } from './types'

const ENCODER = new TextEncoder()
const ASCII_SCAN_STEP = 256

/** 累计工作计数；`scope` 区分解码（`work_budget`）与查询（`query_budget`）。 */
export class WorkCounter {
  private spent = 0

  constructor(
    private readonly limit: number,
    private readonly scope: 'decode' | 'query' = 'decode',
  ) {}

  spend(amount = 1): void {
    this.spent += amount
    if (this.spent <= this.limit) return
    if (this.scope === 'query') throw new PublishedQueryFailure('query_budget')
    indeterminate('work_budget')
  }

  get used(): number {
    return this.spent
  }
}

function assertBudgetValue(key: string, value: unknown, maximum: number): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new RangeError(`预算 ${key} 必须是非负安全整数`)
  }
  if (value > maximum) {
    throw new RangeError(`预算 ${key} 不得放宽默认值 ${maximum}`)
  }
  return value
}

/** 归一化解码预算；未给出的字段取默认值，注入字段只允许收紧。 */
export function normalizeBudget(overrides?: Partial<PublishedDecodeBudget>): Readonly<PublishedDecodeBudget> {
  if (overrides === undefined) return PUBLISHED_DECODE_BUDGET
  const merged: Record<string, number> = { ...PUBLISHED_DECODE_BUDGET }
  for (const key of Object.keys(overrides)) {
    const value = overrides[key as keyof PublishedDecodeBudget]
    if (value === undefined) continue
    merged[key] = assertBudgetValue(key, value, PUBLISHED_DECODE_BUDGET[key as keyof PublishedDecodeBudget])
  }
  return Object.freeze(merged as unknown as PublishedDecodeBudget)
}

/** 从解码预算取默认查询预算。 */
export function defaultQueryBudget(base: Readonly<PublishedDecodeBudget>): PublishedQueryBudget {
  return {
    replayBatches: base.replayBatches,
    materializedSegments: base.materializedSegments,
    referenceSlots: base.referenceSlots,
    work: base.work,
  }
}

/** 单次查询预算：只允许在默认值基础上收紧。 */
export function normalizeQueryBudget(
  base: PublishedQueryBudget,
  overrides?: Partial<PublishedQueryBudget>,
): PublishedQueryBudget {
  if (overrides === undefined) return base
  const merged: Record<string, number> = { ...base }
  for (const key of Object.keys(overrides)) {
    const value = overrides[key as keyof PublishedQueryBudget]
    if (value === undefined) continue
    merged[key] = assertBudgetValue(key, value, base[key as keyof PublishedQueryBudget])
  }
  return merged as unknown as PublishedQueryBudget
}

/**
 * 批次键 total order（等价 core `PublishedBatchKey::cmp`）：
 * 先 `t_s`，再 `record_index`；`-0.0 < 0.0`，其余按数值比较。
 */
export function comparePrefix(left: BatchPrefix, right: BatchPrefix): number {
  if (left.t_s === right.t_s) {
    const leftNegativeZero = Object.is(left.t_s, -0)
    const rightNegativeZero = Object.is(right.t_s, -0)
    if (leftNegativeZero !== rightNegativeZero) return leftNegativeZero ? -1 : 1
    if (left.record_index === right.record_index) return 0
    return left.record_index < right.record_index ? -1 : 1
  }
  return left.t_s < right.t_s ? -1 : 1
}

/** 批次键的稳定 Map 键；区分 `-0.0` 与 `0.0`。 */
export function prefixKey(prefix: BatchPrefix): string {
  return `${Object.is(prefix.t_s, -0) ? '-0' : String(prefix.t_s)}:${prefix.record_index}`
}

/**
 * UTF-8 字节数（与 Rust `str::len()` 对齐）。
 *
 * 先以 `text.length * multiplier`（UTF-16 code units 乘调用方口径）做下界判断：若已超出剩余字节，
 * 直接拒绝，避免对巨型字符串先编码；ASCII 走无分配循环，非 ASCII 才编码。
 *
 * `multiplier` 与 core 的估算口径一致：字符串按 `len*2`、对象键按 `len*2+4`。
 * TextEncoder 临时占用上界：预筛保证 `code units ≤ remaining / multiplier`，UTF-8 编码输出
 * ≤ 3 × code units，即本次编码临时占用不超过 `1.5 × remaining`（remaining ≤ 64 MiB）。
 */
export function utf8Bytes(text: string, remaining: number, work: WorkCounter, multiplier = 1): number {
  if (text.length === 0) return 0
  if (text.length * multiplier > remaining) indeterminate('wire_budget')
  work.spend(Math.ceil(text.length / ASCII_SCAN_STEP))
  let ascii = true
  for (let index = 0; index < text.length; index += 1) {
    if (text.charCodeAt(index) > 0x7f) {
      ascii = false
      break
    }
  }
  if (ascii) {
    if (text.length * multiplier > remaining) indeterminate('wire_budget')
    return text.length
  }
  const encoded = ENCODER.encode(text).length
  if (encoded * multiplier > remaining) indeterminate('wire_budget')
  return encoded
}

/**
 * 复制前全树扫描：节点／估算字节／深度／引用槽，所有步数计入 `work`。
 *
 * 与 core `scan_value` 同口径：对象键 `len*2+4`、字符串 `len*2`、数字 32、bool/null 5、
 * 每节点 +2；对象键与数组元素各计一个引用槽。pending 只保存尚未计数的节点，
 * 入栈后立即校验 `已计数 + pending ≤ nodes`，因此不会先把整棵子树展开。
 */
export function scanWireBudget(value: unknown, budget: Readonly<PublishedDecodeBudget>, work: WorkCounter): void {
  const pending: Array<[unknown, number]> = [[value, 0]]
  let nodes = 0
  let bytes = 0
  let slots = 0
  while (pending.length > 0) {
    const [item, depth] = pending.pop() as [unknown, number]
    nodes += 1
    work.spend()
    if (nodes > budget.wireNodes || depth > budget.wireDepth) indeterminate('wire_budget')
    bytes += 2
    if (typeof item === 'string') {
      slots += 1
      bytes += utf8Bytes(item, budget.wireBytes - bytes, work, 2) * 2
    } else if (Array.isArray(item)) {
      slots += item.length
      if (slots > budget.wireSlots) indeterminate('wire_budget')
      if (nodes + pending.length + item.length > budget.wireNodes) indeterminate('wire_budget')
      for (let index = 0; index < item.length; index += 1) pending.push([item[index], depth + 1])
    } else if (typeof item === 'object' && item !== null) {
      const record = item as Record<string, unknown>
      for (const key in record) {
        if (!Object.hasOwn(record, key)) continue
        work.spend()
        slots += 1
        const keyBytes = utf8Bytes(key, budget.wireBytes - bytes, work, 2)
        bytes += keyBytes * 2 + 4
        if (bytes > budget.wireBytes || slots > budget.wireSlots) indeterminate('wire_budget')
        pending.push([record[key], depth + 1])
        if (nodes + pending.length > budget.wireNodes) indeterminate('wire_budget')
      }
    } else if (typeof item === 'number') {
      bytes += 32
    } else if (item === null || typeof item === 'boolean') {
      bytes += 5
    } else {
      invalid('structure')
    }
    if (bytes > budget.wireBytes || slots > budget.wireSlots) indeterminate('wire_budget')
  }
}
