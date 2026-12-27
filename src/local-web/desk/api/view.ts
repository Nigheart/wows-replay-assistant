import type { ExportResponse, JobState } from './types'
import { ownEntry } from '../ownEntry'
import { strings } from '../strings'

type ExportCounts = NonNullable<ExportResponse['counts']>

const jobLabels: Record<JobState, string> = {
  queued: strings.jobQueued,
  running: strings.jobRunning,
  ready: strings.jobReady,
  partial: strings.jobPartial,
  failed: strings.jobFailed,
  cancelled: strings.jobCancelled,
  deleted: strings.jobDeleted,
  expired: strings.jobExpired,
}

const stageLabels: Record<string, string> = {
  received: strings.stageReceived,
  validating: strings.stageValidating,
  queued: strings.stageQueued,
  loading_data: strings.stageLoadingData,
  parsing: strings.stageParsing,
  ingesting: strings.stageIngesting,
  building_dataset: strings.stageBuildingDataset,
  publishing: strings.stagePublishing,
  complete: strings.stageComplete,
  failed: strings.stageFailed,
  cancelled: strings.stageCancelled,
}

export function jobLabel(state: JobState | string | undefined): string {
  return ownEntry(jobLabels, state) ?? strings.jobUnknown
}

export function stageLabel(stage: string | undefined): string {
  if (!stage) return strings.stageUnavailable
  return ownEntry(stageLabels, stage) ?? strings.unknownStageUpdated
}

/**
 * D30 TP19 R1：出图计数句。
 *
 * `events_total`／`objects_total` 决定这条统计是否存在；`key_events`／`objects_observed`
 * 缺失表示「未记录」，不得用 0 或破折号冒充。真正为 0 时照常显示 0。
 */
export function exportEventSummary(counts: ExportCounts | undefined): string | undefined {
  const total = counts?.events_total
  if (total === undefined) return undefined
  const key = counts?.key_events
  if (key === undefined) {
    return strings.exportEventSummaryPartial.replace('{total}', String(total))
  }
  return strings.exportEventSummary
    .replace('{key}', String(key))
    .replace('{total}', String(total))
}

export function exportObjectSummary(counts: ExportCounts | undefined): string | undefined {
  const total = counts?.objects_total
  if (total === undefined) return undefined
  const observed = counts?.objects_observed
  if (observed === undefined) {
    return strings.exportObjectSummaryPartial.replace('{total}', String(total))
  }
  return strings.exportObjectSummary
    .replace('{observed}', String(observed))
    .replace('{total}', String(total))
}

/**
 * D30 TP19.2：出图语境的状态文案。
 *
 * 导出任务与解析任务共用 `JobState`，但「正在解析／解析完成」对出图是错误语境；
 * 这里单独给出「等待生成／正在生成／图片已生成／生成失败」，不修改共享 `jobLabel`，
 * 以免影响真实解析任务。
 */
export function exportStateLabel(state: string | undefined): string {
  switch (state) {
    case 'queued': return strings.exportStateQueued
    case 'running': return strings.exportStateRunning
    case 'ready': return strings.exportStateReady
    case 'failed': return strings.exportStateFailed
    case 'cancelled': return strings.exportStateCancelled
    default: return strings.exportStateUnknown
  }
}

export function formatLocalDate(value: string | undefined): string {
  if (!value) return strings.metadataUnavailable
  const date = new Date(value)
  if (!Number.isFinite(date.getTime())) return strings.metadataUnavailable
  return new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' }).format(date)
}

/** D26 TP10 UI：来源标记；字段缺失（旧接口）时不猜来源。 */
export function sourceKindLabel(kind: string | undefined): string | undefined {
  if (kind === 'upload') return strings.sourceKindUpload
  if (kind === 'import') return strings.sourceKindImport
  return undefined
}

/** D26 TP12.6：任务类型。 */
export function jobKindLabel(kind: string | undefined): string {
  return kind === 'import' ? strings.jobsKindImport : strings.jobsKindParse
}

/**
 * D26 TP12／D30 TP22.3 R1：审计动作的中文映射。
 *
 * 只翻译后端固定枚举；未知动作给可读兜底「未知操作」，**不把原始机器值当主列文案**
 * （原值由调用方放进默认折叠的排查详情，且不写进 title／aria）。
 */
const AUDIT_ACTION_LABELS: Record<string, string> = {
  'passcode.create': strings.adminActionPasscodeCreate,
  'passcode.update': strings.adminActionPasscodeUpdate,
  'passcode.reset': strings.adminActionPasscodeReset,
  'passcode.delete': strings.adminActionPasscodeDelete,
  'quota.adjust': strings.adminActionQuotaAdjust,
  'service.update': strings.adminActionServiceUpdate,
  'site_settings.update': strings.adminActionSiteSettingsUpdate,
  'replay.delete': strings.adminActionReplayDelete,
  'job.retry': strings.adminActionJobRetry,
}

/** 是否为后端固定审计动作；未知动作不得当已知值处理。 */
export function isKnownAuditAction(action: string | undefined): action is string {
  return ownEntry(AUDIT_ACTION_LABELS, action) !== undefined
}

export function auditActionLabel(action: string | undefined): string {
  return ownEntry(AUDIT_ACTION_LABELS, action) ?? strings.adminActionUnknown
}

/**
 * D30 TP22.3 R1：审计结果列。
 *
 * 只翻译后端固定结果枚举；未知结果给可读兜底「状态未知」，
 * 原值另由 `unknownAuditResult` 交给默认折叠的排查详情。
 */
export function auditResultLabel(result: string | null | undefined): string {
  if (!result) return '—'
  if (result === 'ok') return strings.adminResultOk
  if (result === 'partial') return strings.adminResultPartial
  return strings.adminResultUnknown
}

/** 未知审计结果的原值；已知值与空值返回 `null`，避免机器值进入普通正文。 */
export function unknownAuditResult(result: string | null | undefined): string | null {
  if (!result || result === 'ok' || result === 'partial') return null
  return result
}
