/** 公共游客分析 API。分析 ID 始终通过请求头传递，不进入请求 URL。 */
export type GuestAnalysisState = 'queued' | 'running' | 'ready' | 'partial' | 'failed' | 'cancelled'
export type GuestQueueReason = 'paused' | 'queue_full' | 'capacity_unavailable'

export interface GuestQueueSnapshot {
  accepting: boolean
  queued: number
  running: number
  reason: GuestQueueReason | null
  eta_min_seconds: number | null
  eta_max_seconds: number | null
  supported_builds?: GuestSupportedBuild[]
}

interface GuestSupportedBuild {
  build: number
  version: string
}

export interface PublicSampleInfo {
  publication_id: string
  source_kind: 'upload' | 'import'
  package_assets_mode?: 'embedded' | 'server' | 'unknown'
}

export interface GuestAnalysisStatus {
  replay_id: string
  job_id: string
  state: GuestAnalysisState
  stage?: string
  ahead?: number | null
  eta_min_seconds?: number | null
  eta_max_seconds?: number | null
  expires_at?: string | null
  message?: string | null
}

export class GuestApiError extends Error {
  readonly status?: number
  readonly errorCode?: string
  readonly reason: 'network' | 'http' | 'invalid_response' | 'too_large'

  constructor(reason: GuestApiError['reason'], status?: number, errorCode?: string) {
    super('Guest request failed')
    this.name = 'GuestApiError'
    this.reason = reason
    this.status = status
    this.errorCode = errorCode
  }
}

const STATE_VALUES: readonly GuestAnalysisState[] = ['queued', 'running', 'ready', 'partial', 'failed', 'cancelled']

/** Browser-generated, unpadded base64url credential (32 random bytes). */
export function createGuestAnalysisId(): string {
  const bytes = new Uint8Array(32)
  globalThis.crypto.getRandomValues(bytes)
  let binary = ''
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return globalThis.btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '')
}

function parseQueue(value: unknown): GuestQueueSnapshot {
  if (!isRecord(value) || typeof value.accepting !== 'boolean' || !isCount(value.queued) || !isCount(value.running)) {
    throw new GuestApiError('invalid_response')
  }
  const rawReason = value.reason
  const reason = rawReason === undefined || rawReason === null
    ? null
    : rawReason === 'paused' || rawReason === 'queue_full' || rawReason === 'capacity_unavailable'
      ? rawReason
      : undefined
  const min = parseOptionalCount(value.eta_min_seconds)
  const max = parseOptionalCount(value.eta_max_seconds)
  if (reason === undefined || min === undefined || max === undefined || ((min === null) !== (max === null)) || (min !== null && max !== null && max < min)) {
    throw new GuestApiError('invalid_response')
  }
  const builds = value.supported_builds
  if (builds !== undefined && (!Array.isArray(builds) || !builds.every(isSupportedBuild))) {
    throw new GuestApiError('invalid_response')
  }
  return {
    accepting: value.accepting,
    queued: value.queued,
    running: value.running,
    reason,
    eta_min_seconds: min,
    eta_max_seconds: max,
    ...(builds === undefined ? {} : { supported_builds: builds }),
  }
}

function isSupportedBuild(value: unknown): value is GuestSupportedBuild {
  return isRecord(value) && isCount(value.build) && value.build > 0
    && typeof value.version === 'string' && value.version.trim().length > 0
}

function parseOptionalCount(value: unknown): number | null | undefined {
  if (value === undefined || value === null) return null
  return isCount(value) ? value : undefined
}

function parseStatus(value: unknown): GuestAnalysisStatus {
  if (!isRecord(value)
    || typeof value.replay_id !== 'string'
    || typeof value.job_id !== 'string'
    || typeof value.state !== 'string'
    || !STATE_VALUES.includes(value.state as GuestAnalysisState)) {
    throw new GuestApiError('invalid_response')
  }
  if (value.stage !== undefined && value.stage !== null && typeof value.stage !== 'string') throw new GuestApiError('invalid_response')
  if (value.ahead !== undefined && value.ahead !== null && !isCount(value.ahead)) throw new GuestApiError('invalid_response')
  if (value.eta_min_seconds !== undefined && value.eta_min_seconds !== null && !isCount(value.eta_min_seconds)) throw new GuestApiError('invalid_response')
  if (value.eta_max_seconds !== undefined && value.eta_max_seconds !== null && !isCount(value.eta_max_seconds)) throw new GuestApiError('invalid_response')
  if (value.expires_at !== undefined && value.expires_at !== null && typeof value.expires_at !== 'string') throw new GuestApiError('invalid_response')
  if (value.message !== undefined && value.message !== null && typeof value.message !== 'string') throw new GuestApiError('invalid_response')
  return value as unknown as GuestAnalysisStatus
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

async function requestJson<T>(path: string, options: RequestInit = {}): Promise<T> {
  let response: Response
  try {
    response = await fetch(path, {
      ...options,
      credentials: 'omit',
      cache: 'no-store',
    })
  } catch (error) {
    if (error instanceof DOMException && error.name === 'AbortError') throw error
    throw new GuestApiError('network')
  }
  if (!response.ok) throw await responseError(response)
  try {
    return await response.json() as T
  } catch {
    throw new GuestApiError('invalid_response')
  }
}

function guestHeaders(analysisId: string): Headers {
  const headers = new Headers()
  headers.set('X-WBR-Analysis-ID', analysisId)
  return headers
}

export async function getGuestQueue(signal?: AbortSignal): Promise<GuestQueueSnapshot> {
  return parseQueue(await requestJson<unknown>('/api/guest/queue', { signal }))
}

/** 公开样例目录不使用 Cookie，也不暴露样例所属口令或回放编号。 */
export async function getPublicSample(signal?: AbortSignal): Promise<PublicSampleInfo | null> {
  const value = await requestJson<unknown>('/api/public/sample', { signal })
  if (!isRecord(value) || !('sample' in value)) throw new GuestApiError('invalid_response')
  if (value.sample === null) return null
  if (!isRecord(value.sample)
    || typeof value.sample.publication_id !== 'string'
    || !value.sample.publication_id
    || (value.sample.source_kind !== 'upload' && value.sample.source_kind !== 'import')
    || (value.sample.package_assets_mode !== undefined
      && value.sample.package_assets_mode !== 'embedded'
      && value.sample.package_assets_mode !== 'server'
      && value.sample.package_assets_mode !== 'unknown')) {
    throw new GuestApiError('invalid_response')
  }
  return {
    publication_id: value.sample.publication_id,
    source_kind: value.sample.source_kind,
    package_assets_mode: value.sample.package_assets_mode as PublicSampleInfo['package_assets_mode'],
  }
}

export async function uploadGuestReplay(file: File, analysisId: string, signal?: AbortSignal): Promise<GuestAnalysisStatus> {
  const body = new FormData()
  body.append('file', file, file.name)
  const value = await requestJson<unknown>('/api/guest/replays', {
    method: 'POST',
    headers: guestHeaders(analysisId),
    body,
    signal,
  })
  return parseStatus(value)
}

export async function getGuestStatus(analysisId: string, signal?: AbortSignal): Promise<GuestAnalysisStatus> {
  const value = await requestJson<unknown>('/api/guest/status', {
    headers: guestHeaders(analysisId),
    signal,
  })
  return parseStatus(value)
}

export async function getGuestPackage(replayId: string, analysisId: string, signal?: AbortSignal): Promise<Blob> {
  return requestBlob(`/api/replays/${encodeURIComponent(replayId)}/package`, analysisId, signal)
}

export async function getGuestManifest<T>(replayId: string, analysisId: string, signal?: AbortSignal): Promise<T> {
  return requestJson<T>(`/api/replays/${encodeURIComponent(replayId)}/manifest`, {
    headers: guestHeaders(analysisId),
    signal,
  })
}

export async function getGuestChunk<T>(replayId: string, chunkId: string, analysisId: string, signal?: AbortSignal): Promise<T> {
  return requestJson<T>(`/api/replays/${encodeURIComponent(replayId)}/chunks/${encodeURIComponent(chunkId)}`, {
    headers: guestHeaders(analysisId),
    signal,
  })
}

export async function getPublicSampleManifest<T>(publicationId: string, signal?: AbortSignal): Promise<T> {
  return requestJson<T>(`/api/public/sample/${encodeURIComponent(publicationId)}/manifest`, { signal })
}

export async function getPublicSampleChunk<T>(publicationId: string, chunkId: string, signal?: AbortSignal): Promise<T> {
  return requestJson<T>(
    `/api/public/sample/${encodeURIComponent(publicationId)}/chunks/${encodeURIComponent(chunkId)}`,
    { signal },
  )
}

async function responseError(response: Response): Promise<GuestApiError> {
  let errorCode: string | undefined
  try {
    const body: unknown = await response.json()
    if (isRecord(body) && typeof body.error_code === 'string') errorCode = body.error_code
  } catch {
    // 老服务端或代理可能返回非 JSON 错误体；状态码仍可用于通用恢复提示。
  }
  return new GuestApiError('http', response.status, errorCode)
}

async function requestBlob(path: string, analysisId: string, signal?: AbortSignal): Promise<Blob> {
  let response: Response
  try {
    response = await fetch(path, {
      headers: guestHeaders(analysisId),
      credentials: 'omit',
      cache: 'no-store',
      signal,
    })
  } catch (error) {
    if (error instanceof DOMException && error.name === 'AbortError') throw error
    throw new GuestApiError('network')
  }
  if (!response.ok) throw await responseError(response)
  // 与前端现有 .wbrpack 解码合同上限及服务端默认压缩包上限一致；即使无 Content-Length，
  // 也逐块计数后才保留 Blob，避免未知长度响应无限占用浏览器内存。
  const maxBytes = 64 * 1024 * 1024
  const declaredBytes = Number(response.headers.get('Content-Length'))
  if (Number.isFinite(declaredBytes) && declaredBytes > maxBytes) {
    await response.body?.cancel()
    throw new GuestApiError('too_large')
  }
  if (!response.body) {
    const blob = await response.blob()
    if (blob.size > maxBytes) throw new GuestApiError('too_large')
    return blob
  }
  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let received = 0
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    if (!value) continue
    received += value.byteLength
    if (received > maxBytes) {
      await reader.cancel().catch(() => undefined)
      throw new GuestApiError('too_large')
    }
    chunks.push(value)
  }
  return new Blob(chunks as unknown as BlobPart[], { type: 'application/gzip' })
}
