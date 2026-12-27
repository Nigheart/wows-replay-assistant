import type {
  ApiErrorBody,
  BuildsResponse,
  CancelJobResponse,
  CreatedExportResponse,
  DeleteReplayResponse,
  ExportResponse,
  JobResponse,
  JobsResponse,
  JobState,
  PackageImportAccepted,
  QuotaResponse,
  ReplayListResponse,
  SessionResponse,
  UploadedReplayResponse,
} from './types'
import { strings } from '../strings'

export class ApiClientError extends Error {
  readonly status: number
  readonly body?: ApiErrorBody

  constructor(status: number, body?: ApiErrorBody) {
    // 玩家文案由 `presentError` 按稳定错误码与操作语境生成；异常对象本身不带后端正文，
    // 避免任何调用点把原始 message 直接显示或打印到界面。
    super(strings.unexpectedError)
    this.name = 'ApiClientError'
    this.status = status
    this.body = body
  }
}

/** D26 TP10 UI：数据包导入的可取消句柄（`cancel()` 中止上传）。 */
export interface PackageImportHandle {
  promise: Promise<PackageImportAccepted>
  cancel: () => void
}

/**
 * 导出图层名必须与 `wbr-export` 的 `LayerId` 及 `wbr-server` 的白名单逐字一致。
 *
 * 注意两个合同事实：
 * 1. 服务端把 `layers` 原样转成渲染器的 `--layers`，而渲染器对该参数是**替换**语义
 *    （`layers = parsed`），不是与预设合并。因此非空 `layers` 必须自带版面层
 *    （grid/scale/legend/roster/event_table），否则名单与事件附表会整块消失。
 * 2. 历史 UI 用的 `kills` / `objectives` / `detection` 不是合法层名，服务端一律 400。
 *    现在统一为 `events`（击沉与占点同源同一层）与 `visibility`。
 */
export type ExportLayer =
  | 'tracks'
  | 'ships'
  | 'events'
  | 'scores'
  | 'smoke'
  | 'radar'
  | 'visibility'
  | 'capture_zones'
  | 'consumables'
  | 'shell_salvos'
  | 'torpedoes'
  | 'planes'
  | 'relations'
  | 'engagement'
  | 'grid'
  | 'scale'
  | 'legend'
  | 'roster'
  | 'event_table'
  | 'settlement'

/** 不可关闭的版面层：任何显式图层清单都必须带上，否则出图会缺名单／图例／附表。 */
export const LAYOUT_LAYERS: readonly ExportLayer[] = ['grid', 'scale', 'legend', 'roster', 'event_table']

/** 渲染器当前只有 `default` 一套图面；`paper` / `ink` 是未开放的历史取值。 */
export type ExportTheme = 'default'

/**
 * 图标来源（D20.M3／E2）。
 *
 * `official`＝官方提取物，缺资源时渲染器逐项回退自绘；`vector`＝全部自绘。
 * 服务端缺省为 `official`，取值非法返回 `invalid_export_request`。
 */
export type ExportIconSource = 'official' | 'vector'

export interface ExportRequest {
  type: 'overview' | 'snapshot'
  t_s?: number
  layers: ExportLayer[]
  label_settings: {
    ship_names: boolean
    player_names: boolean
  }
  focus_ids: string[]
  theme: ExportTheme
  format: 'svg' | 'png'
  size: { width: number; height: number }
  combat_preset: 'with_combat' | 'without_combat'
  /** 交战窗口秒数；服务端只接受 60 或 120。仅在含交战时提交。 */
  engagement_window_s?: number
  /** 与地图、本舰面板共用的图标来源状态。 */
  icon_source: ExportIconSource
}

export class ApiClient {
  private csrfToken: string | null = null

  async restoreSession(): Promise<SessionResponse> {
    const response = await this.request<SessionResponse>('/api/session')
    this.csrfToken = response.csrf_token
    return response
  }

  async createSession(inviteCode: string): Promise<SessionResponse> {
    const response = await this.request<SessionResponse>('/api/session', {
      method: 'POST',
      body: JSON.stringify({ invite_code: inviteCode }),
    })
    this.csrfToken = response.csrf_token
    return response
  }

  async deleteSession(): Promise<void> {
    await this.request<void>('/api/session', { method: 'DELETE', csrf: true })
    this.csrfToken = null
  }

  getBuilds(): Promise<BuildsResponse> {
    return this.request('/api/builds')
  }

  getReplays(cursor?: string): Promise<ReplayListResponse> {
    const query = new URLSearchParams({ limit: '100' })
    if (cursor) query.set('cursor', cursor)
    return this.request(`/api/replays?${query.toString()}`)
  }

  uploadReplay(file: File): Promise<UploadedReplayResponse> {
    const body = new FormData()
    body.append('replay', file, file.name)
    return this.request('/api/replays', { method: 'POST', body, csrf: true })
  }

  getJob(jobId: string): Promise<JobResponse> {
    return this.request(`/api/jobs/${encodeURIComponent(jobId)}`)
  }

  cancelJob(jobId: string): Promise<CancelJobResponse> {
    return this.request(`/api/jobs/${encodeURIComponent(jobId)}/cancel`, { method: 'POST', csrf: true })
  }

  deleteReplay(replayId: string): Promise<DeleteReplayResponse> {
    return this.request(`/api/replays/${encodeURIComponent(replayId)}`, { method: 'DELETE', csrf: true })
  }

  async getManifest<T>(replayId: string): Promise<T> {
    return this.request(`/api/replays/${encodeURIComponent(replayId)}/manifest`)
  }

  async getChunk<T>(replayId: string, chunkId: string): Promise<T> {
    return this.request(`/api/replays/${encodeURIComponent(replayId)}/chunks/${encodeURIComponent(chunkId)}`)
  }

  createExport(replayId: string, body: ExportRequest): Promise<CreatedExportResponse> {
    return this.request(`/api/replays/${encodeURIComponent(replayId)}/exports`, {
      method: 'POST',
      body: JSON.stringify(body),
      csrf: true,
    })
  }

  getExport(exportId: string): Promise<ExportResponse> {
    return this.request(`/api/exports/${encodeURIComponent(exportId)}`)
  }

  async downloadExport(exportId: string): Promise<Blob> {
    const response = await fetch(`/api/exports/${encodeURIComponent(exportId)}/file`, {
      credentials: 'include',
      cache: 'no-store',
    })
    if (!response.ok) throw new ApiClientError(response.status, await this.readError(response))
    return response.blob()
  }

  /** D26 TP10 UI：额度快照（可用／预占／授予累计）。 */
  getQuota(): Promise<QuotaResponse> {
    return this.request('/api/quota')
  }

  /**
   * D26 TP12.6：任务列表。
   *
   * `state` 只接受后端枚举（`queued`／`running`／`ready`／`partial`／`failed`／`cancelled`），
   * 传其它值会得到 422 `invalid_state`；`next_cursor` 为 `null` 表示没有更多。
   */
  getJobs(cursor?: string, state?: JobState | null, limit = 50): Promise<JobsResponse> {
    const query = new URLSearchParams({ limit: String(limit) })
    if (cursor) query.set('cursor', cursor)
    if (state) query.set('state', state)
    return this.request(`/api/jobs?${query.toString()}`)
  }

  /**
   * D26 TP12.6：玩家主动重试。
   *
   * 仅 `failed`／`cancelled` 的解析任务可重试；导入任务返回 409 `job_not_retryable`，
   * 超上限为 409 `retry_limit_exceeded`，队列满为 429 `queue_full`。
   */
  retryJob(jobId: string): Promise<CancelJobResponse> {
    return this.request(`/api/jobs/${encodeURIComponent(jobId)}/retry`, { method: 'POST', csrf: true })
  }

  /**
   * D26 TP10 UI：下载解析数据包。
   *
   * 服务端缓存命中时带 `Content-Length`，未命中为流式响应；有长度时回报百分比，
   * 无长度时只回报已接收字节数，**不伪造百分比**。
   */
  async downloadPackage(
    replayId: string,
    onProgress?: (received: number, total?: number) => void,
  ): Promise<Blob> {
    const response = await fetch(`/api/replays/${encodeURIComponent(replayId)}/package`, {
      credentials: 'include',
      cache: 'no-store',
      signal: this.abortSignal,
    })
    if (!response.ok) throw new ApiClientError(response.status, await this.readError(response))
    const declared = Number(response.headers.get('Content-Length'))
    const total = Number.isFinite(declared) && declared > 0 ? declared : undefined
    if (!response.body || !onProgress) return response.blob()
    const reader = response.body.getReader()
    const chunks: Uint8Array[] = []
    let received = 0
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      if (value) {
        chunks.push(new Uint8Array(value))
        received += value.length
        onProgress(received, total)
      }
    }
    return new Blob(chunks as unknown as BlobPart[], { type: 'application/gzip' })
  }

  /**
   * D26 TP10 UI：导入数据包（multipart 单文件，字段名 `package`，与后端一致）。
   *
   * 返回可取消句柄：`cancel()` 中止 XHR，界面据此提示"已取消导入"；服务端可能已
   * 完成处理，因此取消文案要说明"如服务器已完成，刷新列表可见"。
   * 用 `XMLHttpRequest` 是为了拿到真实上传进度；服务端校验阶段没有可测百分比。
   */
  importPackage(file: File, onUploadProgress?: (percent: number) => void): PackageImportHandle {
    const request = new XMLHttpRequest()
    const promise = new Promise<PackageImportAccepted>((resolve, reject) => {
      request.open('POST', '/api/packages/import')
      request.withCredentials = true
      if (this.csrfToken) request.setRequestHeader('X-CSRF-Token', this.csrfToken)
      request.responseType = 'text'
      request.upload.onprogress = (event) => {
        if (event.lengthComputable && onUploadProgress) onUploadProgress((event.loaded / event.total) * 100)
      }
      request.onload = () => {
        let parsed: unknown
        try {
          parsed = request.responseText ? JSON.parse(request.responseText) : undefined
        } catch {
          parsed = undefined
        }
        if (request.status >= 200 && request.status < 300) {
          resolve(parsed as PackageImportAccepted)
          return
        }
        const body = typeof parsed === 'object' && parsed !== null && 'message' in parsed
          ? (parsed as ApiErrorBody)
          : undefined
        reject(new ApiClientError(request.status, body))
      }
      request.onerror = () => reject(new ApiClientError(0))
      request.onabort = () => reject(new ApiClientError(0))
      if (this.abortSignal) {
        // 导入请求从创建起就绑定当前中止信号：切到本地播放时立刻中止在途上传。
        const signal = this.abortSignal
        if (signal.aborted) {
          reject(new ApiClientError(0))
          return
        }
        const onAbort = () => request.abort()
        signal.addEventListener('abort', onAbort, { once: true })
        // 请求结束后解绑：controller 在长会话中复用，只注册不解绑会累积监听器。
        request.addEventListener('loadend', () => signal.removeEventListener('abort', onAbort), { once: true })
      }
      const body = new FormData()
      body.append('package', file, file.name)
      request.send(body)
    })
    return { promise, cancel: () => request.abort() }
  }

  private abortSignal: AbortSignal | undefined

  /**
   * D26 TP11：设置全局请求中止信号。
   *
   * 进入本地播放时 App 会先 `abort()` 在途的服务器请求，并用一个已中止的信号
   * 阻止后续请求（保证"从进入本地开始不再产生新的 `/api/*` 请求"）；退出本地播放
   * 时传 `undefined` 恢复。不改变任何方法签名，避免影响既有调用点。
   */
  setAbortSignal(signal: AbortSignal | undefined): void {
    this.abortSignal = signal
  }

  private async request<T>(path: string, { csrf = false, ...options }: RequestInit & { csrf?: boolean } = {}): Promise<T> {
    const headers = new Headers(options.headers)
    if (options.body && !(options.body instanceof FormData) && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json')
    }
    if (csrf && this.csrfToken) headers.set('X-CSRF-Token', this.csrfToken)
    const response = await fetch(path, {
      ...options,
      headers,
      credentials: 'include',
      cache: 'no-store',
      signal: options.signal ?? this.abortSignal,
    })
    if (!response.ok) throw new ApiClientError(response.status, await this.readError(response))
    if (response.status === 204) return undefined as T
    return (await response.json()) as T
  }

  private async readError(response: Response): Promise<ApiErrorBody | undefined> {
    try {
      const value: unknown = await response.json()
      if (typeof value === 'object' && value !== null && 'message' in value) return value as ApiErrorBody
    } catch {
      return undefined
    }
    return undefined
  }
}

export const api = new ApiClient()
