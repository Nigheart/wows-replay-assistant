/**
 * D28 TP16 B03：v2 机械解码的稳定错误分类。
 *
 * 解码失败只暴露三类：`invalid`（wire 结构／引用／时序无效）、`unsupported`（版本或参数不支持）、
 * `indeterminate`（预算不足，不能冒充完整结论）。查询失败单列，不与应用无效混淆。
 */

import type { PublishedQueryReason, PublishedReason } from './types'

export class PublishedDecodeFailure extends Error {
  readonly kind: 'invalid' | 'unsupported' | 'indeterminate'
  readonly reason: PublishedReason
  /** 首个差异位置；只用于诊断，不含用户数据。 */
  readonly path: string | undefined

  constructor(kind: 'invalid' | 'unsupported' | 'indeterminate', reason: PublishedReason, path?: string) {
    super(`${kind}:${reason}${path === undefined ? '' : ` @ ${path}`}`)
    this.name = 'PublishedDecodeFailure'
    this.kind = kind
    this.reason = reason
    this.path = path
  }
}

export class PublishedQueryFailure extends Error {
  readonly reason: PublishedQueryReason

  constructor(reason: PublishedQueryReason) {
    super(`query:${reason}`)
    this.name = 'PublishedQueryFailure'
    this.reason = reason
  }
}

export function invalid(reason: PublishedReason, path?: string): never {
  throw new PublishedDecodeFailure('invalid', reason, path)
}

export function unsupported(reason: PublishedReason): never {
  throw new PublishedDecodeFailure('unsupported', reason)
}

export function indeterminate(reason: PublishedReason): never {
  throw new PublishedDecodeFailure('indeterminate', reason)
}
