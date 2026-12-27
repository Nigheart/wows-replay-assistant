/**
 * D30 TP19.3／TP22.3：玩家错误与动态诊断呈现（集中映射，展示层专用）。
 *
 * 规则：
 * - 只按**稳定错误码 + 操作语境**给出安全中文摘要，不按中文错误字符串反推业务；
 * - 后端原始 `message` 可能含内部术语、英文异常或路径，**不直接显示**；
 * - 动态诊断（任务／导入／导出）优先用 `code`；没有 `code` 的旧说明不能靠任意字符串
 *   替换猜状态，一律用中性摘要，原始正文只进默认折叠的排查详情；
 * - 技术定位信息（错误码、请求编号、HTTP 状态）只放进默认折叠的排查详情；
 * - 不改变任何错误恢复规则：调用方仍按原状态码／异常类型决定重试、登出与本地切换。
 */
import { ApiClientError } from '../api/client'
import { ownEntry } from '../ownEntry'
import { strings } from '../strings'

/** 错误出现的操作语境：决定兜底句与恢复动作，不决定业务分支。 */
export type ErrorContext =
  | 'login'
  | 'library'
  | 'quota'
  | 'upload'
  | 'job'
  | 'delete'
  | 'packageDownload'
  | 'packageImport'
  | 'localOpen'
  | 'desk'
  | 'export'
  | 'admin'

/** 动态诊断出现的语境：只影响兜底句，不改变任务状态判定。 */
export type DiagnosticContext = 'upload' | 'job' | 'import' | 'export'

/** 已呈现的错误：`message` 可直接给玩家，`detail` 只给默认折叠的排查详情。 */
export interface PresentedError {
  message: string
  detail?: string
}

/** 已呈现的动态诊断：`detail` 只放原始正文，绝不作为普通提示或 title。 */
export interface PresentedDiagnostic {
  message: string
  detail?: string
}

const CONTEXT_FALLBACK: Record<ErrorContext, string> = {
  login: strings.errorLoginFallback,
  library: strings.errorLibraryFallback,
  quota: strings.errorQuotaFallback,
  upload: strings.errorUploadFallback,
  job: strings.errorJobFallback,
  delete: strings.errorDeleteFallback,
  packageDownload: strings.errorPackageDownloadFallback,
  packageImport: strings.errorPackageImportFallback,
  localOpen: strings.errorPackageUnreadable,
  desk: strings.errorDeskFallback,
  export: strings.errorExportFallback,
  admin: strings.adminOperationFailed,
}

const DIAGNOSTIC_FALLBACK: Record<DiagnosticContext, string> = {
  upload: strings.errorUploadFallback,
  job: strings.errorJobFallback,
  import: strings.errorPackageImportFallback,
  export: strings.errorExportFallback,
}

/**
 * 稳定错误码 → 安全中文摘要。
 *
 * 来源：`src/wbr-server/src/api.rs`／`auth.rs`／`error.rs` 的 `ApiError::new` 与
 * `ApiError::invalid_input` 实扫（脚本 `src/research/d30-d33/tp19/errorscan.cjs`，
 * 结果 `.scratch/d30-d33/tp19/r1/error-codes.json`），以及 TP22 对 worker／导出诊断码的
 * 实扫（`src/research/d30-d33/tp22/diagnostic-codes.cjs`）。只收录**玩家会遇到**且分类
 * 明确的码：注销／暂停／队列／额度／容量／数据包／超时，各自给出可执行下一步；
 * 内部参数校验码（`invalid_cursor`／`invalid_limit`／`invalid_label` 等）不逐个收录，
 * 交给操作语境兜底，避免把校验细节当玩家说明。未知码同样走兜底，不猜业务。
 */
const CODE_MESSAGES: Record<string, string> = {
  // 登录与身份（api.rs：invalid_passcode 401／passcode_disabled 403／authentication_busy 429）
  invalid_passcode: strings.errorInviteInvalid,
  // 旧服务端兼容码：当前源码已统一为 invalid_passcode，保留避免旧版本退回原始正文。
  invalid_invite_code: strings.errorInviteInvalid,
  invite_invalid: strings.errorInviteInvalid,
  passcode_disabled: strings.errorPasscodeDisabled,
  unauthorized: strings.sessionExpired,
  forbidden: strings.errorForbidden,
  origin_invalid: strings.errorOriginRejected,
  csrf_invalid: strings.errorSessionTokenExpired,
  not_found: strings.errorNotFound,
  rate_limited: strings.errorRateLimited,
  authentication_busy: strings.errorAuthBusy,
  // 队列与暂停（api.rs：upload_busy／package_busy 429，unavailable 409，build_paused 422）
  queue_full: strings.errorQueueFull,
  replay_already_queued: strings.replayAlreadyQueued,
  upload_busy: strings.errorUploadBusy,
  package_busy: strings.errorPackageBusy,
  unavailable: strings.errorServicePaused,
  build_paused: strings.errorBuildPaused,
  storage_reconcile_pending: strings.errorStorageReconcile,
  // 次数与任务
  quota_exhausted: strings.errorQuotaExhausted,
  quota_limit_exceeded: strings.errorQuotaExhausted,
  retry_limit_exceeded: strings.errorJobRetryLimit,
  job_not_retryable: strings.errorJobNotRetryable,
  // 上传、请求与导出（422／409）
  invalid_upload: strings.errorUploadRejected,
  invalid_replay: strings.errorReplayInvalid,
  invalid_request: strings.errorRequestInvalid,
  unsupported_build: strings.errorUnsupportedBuild,
  build_unavailable: strings.errorUnsupportedBuild,
  build_data_unavailable: strings.errorUnsupportedBuild,
  data_build_unverified: strings.errorUnsupportedBuild,
  data_build_mismatch: strings.errorUnsupportedBuild,
  constants_unavailable: strings.errorSettlementUnavailable,
  invalid_export_request: strings.errorExportRejected,
  capability_unavailable: strings.errorExportRejected,
  export_budget_exceeded: strings.errorExportBudget,
  export_failed: strings.errorExportFailed,
  export_output_invalid: strings.errorExportFailed,
  png_backend_unavailable: strings.errorExportPngUnsupported,
  idempotency_conflict: strings.errorDuplicateSubmit,
  idempotency_replayed: strings.errorAlreadyHandled,
  invalid_idempotency_key: strings.errorRequestInvalid,
  // 解析任务诊断（worker_manager.rs：worker_timeout／worker_failed／parse_*）
  worker_timeout: strings.errorJobTimeout,
  worker_failed: strings.errorJobFailed,
  worker_unavailable: strings.errorServiceBusy,
  parse_failed: strings.errorJobFailed,
  parse_output_invalid: strings.errorJobSaveFailed,
  replay_invalid: strings.errorReplayInvalid,
  dataset_unavailable: strings.errorReplayUnavailable,
  dataset_schema_mismatch: strings.errorPackageVersionUnsupported,
  // 容量（413）：上传预算、临时落盘、持久存储、数据包体积是四件不同的事，不合并成「冲突」
  budget_exceeded: strings.errorUploadTooLarge,
  storage_budget_exceeded: strings.errorStorageBudget,
  temporary_storage_exceeded: strings.errorStorageTemporary,
  package_too_large: strings.errorPackageTooLarge,
  // 数据包与超时（422／408）
  invalid_package: strings.errorPackageUnreadable,
  package_corrupt: strings.errorPackageUnreadable,
  unsupported_schema: strings.errorPackageVersionUnsupported,
  package_unavailable: strings.errorPackageUnavailable,
  package_timeout: strings.errorTimeout,
  package_cancelled: strings.errorCancelled,
  upload_timeout: strings.errorTimeout,
  inspection_timeout: strings.errorTimeout,
  // 服务侧
  replay_unavailable: strings.errorReplayUnavailable,
  storage_unavailable: strings.errorStorage,
  internal_error: strings.errorInternal,
  // D33 TP20 首页联系信息设置：稳定码集中在管理卡；玩家流程不会遇到，仍纳入同一字典，
  // 避免未知码走 400／413／503 状态兜底说出与操作不符的说明。
  invalid_site_settings: strings.adminSiteSettingsInvalid,
  site_settings_too_large: strings.adminSiteSettingsInvalid,
  site_settings_unavailable: strings.adminSiteSettingsUnavailable,
  // package_service::Internal 的裸名义码；HTTP 侧仍映射为 internal_error。
  internal: strings.errorInternal,
  // 旧服务端兼容码：当前源码未直接返回该码（导出不可用走 5xx／诊断），保留无副作用。
  export_unavailable: strings.exportUnavailable,
}

function statusFallback(status: number): string | undefined {
  if (status === 0) return strings.errorNetwork
  if (status === 401) return strings.sessionExpired
  if (status === 403) return strings.errorForbidden
  if (status === 404) return strings.errorNotFound
  if (status === 408) return strings.errorTimeout
  if (status === 409 || status === 422) return strings.errorConflict
  if (status === 413) return strings.errorUploadTooLarge
  if (status === 429) return strings.errorRateLimited
  if (status >= 500) return strings.errorInternal
  return undefined
}

function detailOf(status: number, code?: string, requestId?: string): string | undefined {
  const parts: string[] = []
  if (code) parts.push(`${strings.errorDetailCode} ${code}`)
  if (requestId) parts.push(`${strings.errorDetailRequest} ${requestId}`)
  if (status > 0) parts.push(`${strings.errorDetailStatus} ${status}`)
  return parts.length ? parts.join(' · ') : undefined
}

/**
 * 把任意异常呈现为玩家可读摘要。
 *
 * `context` 只用于兜底句；已知码与状态码优先，避免同一故障在不同页面出现互相矛盾的说明。
 */
export function presentError(error: unknown, context: ErrorContext): PresentedError {
  if (error instanceof ApiClientError) {
    const code = error.body?.error_code
    // 只认字典自身的键：`constructor`／`toString`／`__proto__` 等继承成员不是错误码。
    const message = ownEntry(CODE_MESSAGES, code)
      ?? statusFallback(error.status)
      ?? CONTEXT_FALLBACK[context]
    return { message, detail: detailOf(error.status, code, error.body?.request_id) }
  }
  // 非接口异常（浏览器异常、契约错误、未知对象）：主文案一律用语境兜底，
  // 不输出 `error.message`（可能是英文或含内部字段说明）。
  return { message: CONTEXT_FALLBACK[context] }
}

/** 后端诊断（任务／导出）属于动态来源。 */
export function presentedText(presented: PresentedError | null | undefined): string | undefined {
  return presented?.message
}

/**
 * 动态诊断（`JobDiagnostic`）的安全呈现。
 *
 * 新版服务端按稳定 `code` 下发可读 message；旧包／旧服务端的说明可能没有 code，或 code
 * 未知。此时**不**用后端中文正文充当状态，只给语境中性摘要，原始正文放排查详情。
 */
export function presentDiagnostic(
  diagnostic: { code?: string | null; message?: string | null; recovery?: string | null } | null | undefined,
  context: DiagnosticContext,
): PresentedDiagnostic | undefined {
  if (!diagnostic) return undefined
  const code = typeof diagnostic.code === 'string' ? diagnostic.code.trim() : ''
  const rawMessage = typeof diagnostic.message === 'string' ? diagnostic.message.trim() : ''
  const rawRecovery = typeof diagnostic.recovery === 'string' ? diagnostic.recovery.trim() : ''
  if (!code && !rawMessage && !rawRecovery) return undefined
  const known = code ? ownEntry(CODE_MESSAGES, code) : undefined
  const message = known ?? DIAGNOSTIC_FALLBACK[context]
  const detailParts: string[] = []
  if (code) detailParts.push(`${strings.errorDetailCode} ${code}`)
  if (rawMessage) detailParts.push(rawMessage)
  if (rawRecovery) detailParts.push(rawRecovery)
  return { message, detail: detailParts.length ? detailParts.join(' · ') : undefined }
}
