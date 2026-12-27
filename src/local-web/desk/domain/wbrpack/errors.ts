/**
 * D26 TP11 本地数据包解码的稳定错误分类。
 *
 * 前四类与后端 `package.rs` 的 `PackageErrorKind` 逐字一致（同一词表便于界面文案复用）；
 * 后三类是纯前端状态（能力缺失、内存不足、用户取消），不得与包损坏混淆。
 */

export type WbrpackErrorCode =
  | 'unsupported_schema'
  | 'package_too_large'
  | 'package_corrupt'
  | 'invalid_package'
  | 'browser_unsupported'
  | 'local_memory'
  | 'local_cancelled'

export class WbrpackError extends Error {
  readonly code: WbrpackErrorCode
  /** 合同定位段，例如 `package`、`dataset.manifest`、`assets`；仅用于诊断，不含用户数据。 */
  readonly section: string

  constructor(code: WbrpackErrorCode, section: string, detail: string) {
    super(`${section}：${detail}`)
    this.name = 'WbrpackError'
    this.code = code
    this.section = section
  }
}

export function tooLarge(section: string, detail: string): WbrpackError {
  return new WbrpackError('package_too_large', section, detail)
}

export function corrupt(section: string, detail: string): WbrpackError {
  return new WbrpackError('package_corrupt', section, detail)
}

export function invalid(section: string, detail: string): WbrpackError {
  return new WbrpackError('invalid_package', section, detail)
}

export function unsupported(section: string, detail: string): WbrpackError {
  return new WbrpackError('unsupported_schema', section, detail)
}

/** 把任意异常归一为 `WbrpackError`，未知异常按损坏处理但保留原始消息。 */
export function asWbrpackError(error: unknown, section: string): WbrpackError {
  if (error instanceof WbrpackError) return error
  const detail = error instanceof Error ? error.message : String(error)
  return corrupt(section, detail)
}
