export type JobState = 'queued' | 'running' | 'ready' | 'partial' | 'failed' | 'cancelled' | 'deleted' | 'expired'

export interface ApiErrorBody {
  error_code: string
  message: string
  recovery?: string
  request_id?: string
}

/**
 * 会话主体：D26 TP08 起服务端不再返回内部 scope／principal id，界面只使用显示名。
 * 前端原有的 `id` 字段已移除，所有读取 `display_name` 的用法保持不变。
 */
export interface Principal {
  display_name: string
}

export interface SessionResponse {
  principal: Principal
  csrf_token: string
  /** 剩余解析次数：登录不扣次数，任务终态才扣返（上传预占在后续批次接线）。 */
  remaining_parses: number
  /** 会话有效期（RFC3339）。 */
  expires_at: string
}

export interface BuildItem {
  build: number
  version: string
  capabilities: string[]
  /** D26 TP12.3：该版本是否被管理员暂停接收（后端未接线时为 undefined，不猜）。 */
  paused?: boolean
  /** D26 TP12.3：该版本的解析数据是否已安装可用（缺失时显示"不可得"）。 */
  data_available?: boolean
}

export interface BuildsResponse {
  items: BuildItem[]
  /** D26 TP12.3：服务是否接收新解析任务（缺失时不显示暂停提示，不猜）。 */
  accept_new_jobs?: boolean
}

export type ReplaySourceExpiryState = 'active' | 'expired' | 'unknown'
export type ReplayResultExpiryState = 'none' | 'active' | 'expired' | 'unknown'

/**
 * D34：回放列表轻量摘要（服务端发布结果时生成的侧车，列表只读该侧车）。
 *
 * 字段全部来自服务器可信来源；`null` 表示未记录／不可得，**不是零值**。
 * 旧后端不返回 `summary` 字段（`undefined`），旧结果没有侧车时返回 `null`。
 */
export interface ReplaySummaryResult {
  /** 结算可用性：`available`／`partial`／`unavailable`／`unknown`。 */
  availability?: string | null
  /** 服务器结算的终局原值（如 `victory`）；未记录为 null。 */
  final_result?: string | null
  final_result_source?: string | null
  winning_team_id?: number | null
  /** 本舰阵营；与 `winning_team_id` 都可用时才据阵营推导胜负。 */
  self_team_id?: number | null
}

export interface ReplaySummaryDamage {
  /** 非负整数值；缺失为 null（零是合法值）。 */
  value?: number | null
  availability: string
  /** `settlement_public_results`（服务器结算）或 `packet_observed`（回放记录）。 */
  source: string
}

export interface ReplaySummaryView {
  ship_name?: string | null
  ship_name_source?: string | null
  /** 对局时间原值；不做时区换算。 */
  start_time_raw?: string | null
  timezone?: string | null
  timezone_source?: string | null
  result?: ReplaySummaryResult | null
  damage?: ReplaySummaryDamage | null
}

export interface ReplayListItem {
  id: string
  filename: string
  uploaded_at: string
  /** 源／结果取较大值，旧字段兼容；新页面不再用它判断可用性。 */
  expires_at: string
  /** D26 TP09.3：原文件到期；字段缺失／旧接口时为 undefined。 */
  source_expires_at?: string | null
  /** D26 TP09.3：派生结果到期；结果尚未发布时为 null。 */
  result_expires_at?: string | null
  /** `active`／`expired`／`unknown`，按服务器时间判定。 */
  source_state?: ReplaySourceExpiryState
  /** `none`（未发布）／`active`／`expired`／`unknown`，与源状态严格区分。 */
  result_state?: ReplayResultExpiryState
  /** 当前被管理员选为公开样例；标记期间结果受保护，不受原结果期限禁用。 */
  sample_protected?: boolean
  /** D26 TP10 UI：来源标记；后端列表尚未返回该字段时为 undefined（不反推、不显示标记）。 */
  source_kind?: ReplaySourceKind
  /**
   * D29：数据包资源模式。仅导入回放明确返回；上传回放可省略或为 `unknown`。
   * 缺失（旧接口）时按旧行为处理：导入回放用私有资源，其余用官方资源。
   */
  package_assets_mode?: PackageAssetsMode
  /** D34：轻量摘要；旧后端缺失该字段（undefined），无侧车的旧结果返回 null。 */
  summary?: ReplaySummaryView | null
  state: JobState
}

export interface ReplayListResponse {
  items: ReplayListItem[]
  next_cursor: string | null
  /** 响应生成时的服务器时间（RFC3339），用于校准倒计时；旧接口无该字段。 */
  server_now?: string
}

export interface UploadedReplayResponse {
  replay_id: string
  job_id: string
  uploaded_at: string
  expires_at: string
}

export interface JobProgress {
  current: number
  /** 后端在无法给出总量时省略该字段（界面不造百分比，只报"已处理数量 + 单位"）。 */
  total?: number
  unit: string
}

export interface JobDiagnostic {
  code: string
  message: string
  recovery?: string
}

export interface JobResponse {
  job_id: string
  replay_id: string
  state: JobState
  stage?: string
  progress?: JobProgress
  diagnostic?: JobDiagnostic
  dataset_id?: string
  /**
   * D22.G1：任务创建时刻。
   *
   * 当前后端 `JobView` 尚未返回该字段（已报 root）；web 先按可选字段实现，
   * 缺失时用上传受理时刻（`uploaded_at`，不可变）兜底，绝不使用会随进度更新的 `updated_at`。
   */
  created_at?: string
}

export interface CancelJobResponse {
  state: JobState
}

export interface DeleteReplayResponse {
  cleanup_state: string
}

export interface CreatedExportResponse {
  export_id: string
  state: JobState
}

export interface ExportResponse {
  export_id: string
  replay_id: string
  state: JobState
  stage?: string
  format: 'png' | 'svg'
  created_at?: string
  expires_at?: string
  diagnostic?: JobDiagnostic
  file_url?: string
  bytes?: number
  size?: { width: number; height: number }
  counts?: {
    objects_total?: number
    objects_observed?: number
    events_total?: number
    key_events?: number
    quality_note_count?: number
  }
}

/**
 * D26 TP10 UI：回放来源标记。
 *
 * 后端 `GET /api/replays` 尚未返回该字段，因此列表项上的 `source_kind` 是**可选**的；
 * 缺失时界面不显示来源标记，也**不得**用 `source_state === 'expired'` 反推导入。
 */
export type ReplaySourceKind = 'upload' | 'import'

/**
 * D29：数据包内嵌资源模式。
 *
 * - `embedded`：旧包（schema_version=1），资源在包内，播放走导入私有资源；
 * - `server`：新纯数据包（schema_version=2），包内无图片，播放走网站官方资源；
 * - `unknown`：后端无法判定或旧接口，界面沿用旧行为，不静默切到官方资源。
 */
export type PackageAssetsMode = 'embedded' | 'server' | 'unknown'

/** D26 TP10 UI：额度快照（`GET /api/quota`）。 */
export interface QuotaResponse {
  remaining: number
  held: number
  granted_total: number
}

/**
 * D26 TP12.6：任务列表项（`GET /api/jobs`）。
 *
 * 该接口尚未接线；除 `job_id`／`replay_id`／`state` 外的字段全部可选，
 * 缺失时界面显示"未记录"，不补 0、不猜时间。
 */
export interface JobListItem {
  job_id: string
  replay_id: string
  filename?: string
  kind?: 'parse' | 'import'
  state: JobState
  stage?: string
  progress?: JobProgress
  /** 失败／降级原因；后端在无值时省略（界面不猜原因）。 */
  diagnostic?: JobDiagnostic
  dataset_id?: string
  created_at?: string
  /** 后端 `jobs` 表没有可靠的完成时间列，列表**不返回**该字段；界面不使用、不推算。 */
  finished_at?: string
  quota_state?: 'held' | 'consumed' | 'released'
  retry_count?: number
}

export interface JobsResponse {
  items: JobListItem[]
  next_cursor?: string | null
}

/** D26 TP10：导入受理响应（`POST /api/packages/import`）。 */
export interface PackageImportAccepted {
  replay_id: string
  package_id: string
  expires_at: string
  source_kind: ReplaySourceKind
  /** D29：导入包资源模式；旧后端缺失时按原文案与旧行为处理。 */
  package_assets_mode?: PackageAssetsMode
}

// ── D26 TP12 批 F：管理台接口（与 `.scratch/d26/tp12-backend/result.md` 字段合同逐条对应）──
//
// 约定：管理台使用**独立**的 `wbr_admin_session` cookie 与 `wbr_admin_csrf`；
// 所有写操作必须带 `X-CSRF-Token`；响应不含磁盘路径、内部 scope、显示名或任何凭证。

/** 管理员会话探测／登录响应（`csrf_token` 与 `wbr_admin_csrf` cookie 同源）。 */
export interface AdminSessionResponse {
  admin_id: string
  csrf_token: string
  expires_at: string
}

export interface AdminServiceView {
  guest_enabled?: boolean
  guest_accept_new_jobs?: boolean
  accept_new_jobs: boolean
  paused_builds: number[]
}

export interface AdminStorageView {
  used_bytes: number
  limit_bytes: number
  principal_limit_bytes: number
  /** 占用对账：`ok`／`partial`。 */
  reconcile: string
  /** 数据卷真实可用字节；不可得为 `null`（界面显示"不可得"，不填 0）。 */
  disk_available_bytes: number | null
  disk_min_free_bytes: number
  disk_warn_free_bytes: number
}

export interface AdminQueueCounts {
  queued: number
  running: number
}

export interface AdminQueueView {
  parses: AdminQueueCounts
  exports: AdminQueueCounts
  max_jobs: number
}

export interface AdminStateCount {
  state: string
  count: number
}

export interface AdminJobsView {
  by_state: AdminStateCount[]
}

export interface AdminPackagesView {
  download_pending: number
  import_pending: number
  reserved_bytes: number
}

export interface AdminBuildView {
  build: number
  version: string
  capability_count: number
  data_available: boolean
  paused: boolean
}

/** 主机采样：Windows 真实值；首次采样不足、缓存过期或非 Windows 一律为 `null`。 */
export interface AdminHostView {
  cpu_percent: number | null
  memory_used_bytes: number | null
  memory_total_bytes: number | null
  sampled_at: string | null
}

export interface AdminOverviewResponse {
  server_now: string
  service: AdminServiceView
  storage: AdminStorageView
  queue: AdminQueueView
  jobs: AdminJobsView
  packages: AdminPackagesView
  builds: AdminBuildView[]
  host: AdminHostView
}

/**
 * D33 TP20：首页联系信息（公开只读）。
 *
 * 只白名单输出 `invite_contact`；未配置、旧后端与读失败在界面上都落到通用联系句，
 * 不把 `null` 显示成联系人，也不补默认值。
 */
export interface PublicSiteSettingsResponse {
  invite_contact: string | null
}

/**
 * D33 TP20：管理员联系信息。
 *
 * 未配置时两个字段都为 `null`；清空不虚构清空时间。`updated_at` 为 RFC3339。
 */
export interface AdminSiteSettingsResponse {
  invite_contact: string | null
  updated_at: string | null
}

/** 口令管理项；`secret` 是普通邀请口令明文（历史行为 null），仅管理员接口返回。 */
export interface AdminPasscodeView {
  code_id: string
  label: string
  secret: string | null
  status: string
  max_parses: number
  legacy: boolean
  created_at: string
  last_reset_at?: string
  expires_at?: string
  remaining: number
  held: number
  granted_total: number
}

export interface AdminPasscodeListResponse {
  items: AdminPasscodeView[]
}

export interface AdminCreatedPasscodeView {
  code_id: string
  secret: string
  label: string
  max_parses: number
  remaining: number
  held: number
  granted_total: number
  created_at: string
}

export interface AdminResetPasscodeView {
  code_id: string
  secret: string
  legacy_converted: boolean
  remaining: number
  held: number
  granted_total: number
}

/** D37：管理员删除口令的响应（tombstone，已有战报不删除）。 */
export interface AdminDeletedPasscodeView {
  code_id: string
  deleted: boolean
  legacy: boolean
}

export interface AdminQuotaView {
  code_id: string
  remaining: number
  held: number
  granted_total: number
}

/** 管理回放列表项：归属只给口令编号与备注。 */
export interface AdminReplayItem {
  id: string
  filename: string
  owner_code_id?: string | null
  owner_label?: string | null
  source_kind: ReplaySourceKind | string
  state: JobState | string
  source_expires_at?: string | null
  result_expires_at?: string | null
  storage_reconciled: boolean
}

export interface AdminReplayListResponse {
  items: AdminReplayItem[]
  next_cursor?: string | null
  server_now: string
}

export interface AdminSampleCurrent {
  replay_id: string
  publication_id: string
  filename: string
  /** 原结果到期时间；样例保护不会改写该值。 */
  expires_at: string | null
}

export interface AdminSampleCandidate {
  replay_id: string
  filename: string
  expires_at: string | null
}

export interface AdminSampleResponse {
  configured: boolean
  current: AdminSampleCurrent | null
  candidates: AdminSampleCandidate[]
  next_cursor?: string | null
}

export interface AdminSampleSelectionResponse {
  current: AdminSampleCurrent
}

export interface AdminAuditItem {
  created_at: string
  action: string
  target_no: string
  result: string
  request_id: string
}

export interface AdminAuditListResponse {
  items: AdminAuditItem[]
  next_cursor?: string | null
}

/** 审计动作词表（与后端白名单一致；非法动作返回 422 `invalid_action`）。 */
export type AdminAuditAction =
  | 'passcode.create'
  | 'passcode.update'
  | 'passcode.reset'
  | 'passcode.delete'
  | 'quota.adjust'
  | 'service.update'
  | 'site_settings.update'
  | 'replay.delete'
  | 'job.retry'

export const ADMIN_AUDIT_ACTIONS: readonly AdminAuditAction[] = [
  'passcode.create',
  'passcode.update',
  'passcode.reset',
  'passcode.delete',
  'quota.adjust',
  'service.update',
  'site_settings.update',
  'replay.delete',
  'job.retry',
]

/** 管理端任务项：字段同玩家任务列表，另附归属。 */
export interface AdminJobListItem extends JobListItem {
  owner_code_id?: string | null
  owner_label?: string | null
}

export interface AdminJobListResponse {
  items: AdminJobListItem[]
  next_cursor?: string | null
}

/** 管理写操作受理响应（删除回放／重试任务）。 */
export interface AdminAcceptedResponse {
  state?: string
  cleanup_state?: string
}
