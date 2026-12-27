/**
 * `.wbrpack` 包合同校验（前端侧，与后端 `package.rs` 同源的最小充分集）。
 *
 * D29 起包合同支持两个版本，**版本号是区分“新纯数据包”与“旧缺资源包”的唯一不歧义信号**：
 * - `schema_version=2`：纯数据包（dataonly），`assets` 必须为空数组；播放资源来自网站服务器。
 * - `schema_version=1`：旧包，`assets` 可空可非空；继续按包内资源或既有缺失回退读取。
 *
 * 顺序刻意保持"先长度、后解析"：总 JSON 上限 → 原始字节扫描（深度／重复键）→
 * 强类型字段白名单 → schema／UUID／时间 → base64 声明长度 → 解码 → 逐文件 SHA-256 →
 * manifest 结构／投影关键字段／roster 边界／build 一致性 → `manifest || chunk` 拼接摘要 →
 * 资源白名单、PNG 容器与总量。
 *
 * 与后端的差异（如实记录）：
 * - package JSON 层不做敏感键检测（后端该层用 `deny_unknown_fields`，不做敏感键扫描）；
 * - chunk 的**值级** DTO 检查由主线程 `parseChunkDto` 承担；本层用原始字节扫描完成
 *   `schema_version` 值、必需键类型与"tracks／observations 均为空"的空壳拒绝，
 *   避免在 Worker 内构造 128 MiB 级对象。
 */

import { decodeBase64Strict } from './base64'
import { corrupt, invalid, tooLarge, unsupported } from './errors'
import { scanJsonKeys } from './jsonScan'
import type { WbrpackLimits } from './limits'
import { validatePng } from './png'
import { sha256Hex, sha256HexConcat } from './sha256'
import { decodeUtf8Strict } from './gzip'

/** 当前数据包合同版本：新生成的包一律为 v2 纯数据包（`assets` 必须为空）。 */
export const PACKAGE_SCHEMA_VERSION = 2
/** 兼容读取的历史包版本（可能内嵌资源，也可能资源缺失）。 */
export const LEGACY_PACKAGE_SCHEMA_VERSION = 1
/** 客户端可读取的包版本；其它值一律按 `unsupported_schema` 拒绝。 */
export type PackageSchemaVersion = 1 | 2
const SUPPORTED_PACKAGE_SCHEMA_VERSIONS: readonly number[] = [LEGACY_PACKAGE_SCHEMA_VERSION, PACKAGE_SCHEMA_VERSION]
export const DATASET_SCHEMA_VERSION = 'wbr.replay-dataset/v1'
export const DATASET_CHUNK_ID = 'dataset'
export const DATASET_CHUNK_FILE = 'chunks/dataset.json'
export const PNG_MIME = 'image/png'

/** chunk 必需数组键（与后端 `CHUNK_REQUIRED_ARRAYS` 同源）。 */
const CHUNK_REQUIRED_ARRAYS = ['tracks', 'observations', 'events', 'scores', 'telemetry']
/** chunk 必需对象键（与后端 `CHUNK_REQUIRED_OBJECTS` 同源）。 */
const CHUNK_REQUIRED_OBJECTS = ['state_layers', 'settlement']

const PACKAGE_KEYS = new Set(['schema_version', 'package_id', 'created_at', 'source', 'dataset', 'assets', 'integrity'])
const SOURCE_KEYS = new Set(['filename', 'build', 'mode', 'recorded_at'])
const DATASET_KEYS = new Set(['manifest', 'chunk'])
const BLOB_KEYS = new Set(['encoding', 'bytes', 'sha256', 'data'])
const ASSET_KEYS = new Set(['key', 'mime', 'bytes', 'sha256', 'data'])

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
const SHA256_PATTERN = /^[0-9a-f]{64}$/
const RFC3339_PATTERN = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/
const MODE_PATTERN = /^[A-Za-z0-9_-]{1,64}$/
const TEAM_RELATIONS = new Set(['friendly', 'enemy', 'unknown'])

/** 资源白名单分类（与后端 `assets.rs::ASSET_CATEGORIES` 同源，只取 PNG）。 */
const ASSET_CATEGORIES: Array<{ name: string; extensions: readonly string[] }> = [
  { name: 'roster-type-icons', extensions: ['png'] },
  { name: 'ship-icons', extensions: ['png'] },
  { name: 'kill-icons', extensions: ['png'] },
  { name: 'consumable-icons', extensions: ['png'] },
  { name: 'ribbon-icons', extensions: ['png'] },
  { name: 'ribbon-icons/subribbons', extensions: ['png'] },
  { name: 'achievement-icons', extensions: ['png'] },
  { name: 'plane-types', extensions: ['png'] },
  { name: 'ship-silhouettes', extensions: ['png'] },
  { name: 'terrain', extensions: ['png'] },
]

const WINDOWS_RESERVED_NAMES = [
  'CON', 'PRN', 'AUX', 'NUL',
  'COM1', 'COM2', 'COM3', 'COM4', 'COM5', 'COM6', 'COM7', 'COM8', 'COM9',
  'LPT1', 'LPT2', 'LPT3', 'LPT4', 'LPT5', 'LPT6', 'LPT7', 'LPT8', 'LPT9',
]

export interface DecodedAsset {
  key: string
  bytes: Uint8Array
}

export interface PackageSource {
  filename?: string
  build: number
  mode?: string
  recordedAt?: string
}

export interface ValidatedWbrpack {
  /** 包合同版本：1 = 旧包（可含资源）；2 = 纯数据包（资源为空，由网站提供）。 */
  schemaVersion: PackageSchemaVersion
  packageId: string
  createdAt: string
  source: PackageSource
  manifestBytes: Uint8Array
  chunkBytes: Uint8Array
  assets: DecodedAsset[]
  stats: {
    jsonBytes: number
    manifestBytes: number
    chunkBytes: number
    assetCount: number
    assetBytes: number
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function requireRecord(value: unknown, section: string, label: string): Record<string, unknown> {
  if (!isRecord(value)) throw invalid(section, `${label} 必须是对象`)
  return value
}

function requireString(value: unknown, section: string, label: string): string {
  if (typeof value !== 'string') throw invalid(section, `${label} 必须是字符串`)
  return value
}

function requireFiniteNumber(value: unknown, section: string, label: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) throw invalid(section, `${label} 必须是有限数值`)
  return value
}

function requireNonNegativeInteger(value: unknown, section: string, label: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw invalid(section, `${label} 必须是非负整数`)
  }
  return value
}

function requireBoolean(value: unknown, section: string, label: string): boolean {
  if (typeof value !== 'boolean') throw invalid(section, `${label} 必须是布尔值`)
  return value
}

function requireArray(value: unknown, section: string, label: string): unknown[] {
  if (!Array.isArray(value)) throw invalid(section, `${label} 必须是数组`)
  return value
}

/** 可选的嵌套对象字段：存在但类型不对时给出可读拒绝，不存在时放行。 */
function optionalField(object: Record<string, unknown>, key: string): unknown {
  return Object.prototype.hasOwnProperty.call(object, key) ? object[key] : undefined
}

function rejectUnknownKeys(value: Record<string, unknown>, allowed: Set<string>, section: string): void {
  for (const key of Object.keys(value)) {
    if (!allowed.has(key)) throw invalid(section, `含未知字段 \`${key}\``)
  }
}

/** `source.filename` 只是元信息，不得是路径（与后端 `is_metadata_filename` 等价）。 */
function isMetadataFilename(value: string): boolean {
  if (value.length === 0 || value === '.' || value === '..') return false
  if (value.startsWith('.')) return false
  if (value.includes('/') || value.includes('\\') || value.includes(':') || value.includes('%')) return false
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index)
    if (code < 0x20 || code === 0x7f) return false
  }
  return true
}

function isRfc3339(value: string): boolean {
  return value.length <= 64 && RFC3339_PATTERN.test(value) && Number.isFinite(Date.parse(value))
}

function validAssetFilename(name: string): boolean {
  if (name.length === 0 || name.length > 128) return false
  if (name.startsWith('.') || name.includes('..') || name === '.' || name === '..') return false
  for (let index = 0; index < name.length; index += 1) {
    const code = name.charCodeAt(index)
    const allowed =
      (code >= 0x30 && code <= 0x39) ||
      (code >= 0x41 && code <= 0x5a) ||
      (code >= 0x61 && code <= 0x7a) ||
      code === 0x2e || code === 0x5f || code === 0x2d
    if (!allowed) return false
  }
  const stem = name.split('.')[0] ?? ''
  return !WINDOWS_RESERVED_NAMES.some((reserved) => stem.toUpperCase() === reserved)
}

/** 资源 key 是否落在白名单分类的 PNG 形状内（等价后端 `package_asset_content_type === image/png`）。 */
export function isAllowedAssetPngKey(key: string): boolean {
  if (key.length === 0 || key.length > 256) return false
  if (key.includes('\\') || key.includes('%')) return false
  const segments = key.split('/')
  let categoryName: string
  let filename: string
  if (segments.length === 2) {
    categoryName = segments[0]
    filename = segments[1]
  } else if (segments.length === 3 && segments[0] === 'ribbon-icons' && segments[1] === 'subribbons') {
    categoryName = 'ribbon-icons/subribbons'
    filename = segments[2]
  } else {
    return false
  }
  const category = ASSET_CATEGORIES.find((entry) => entry.name === categoryName)
  if (!category) return false
  if (!validAssetFilename(filename)) return false
  const dot = filename.lastIndexOf('.')
  if (dot <= 0) return false
  const extension = filename.slice(dot + 1).toLowerCase()
  return category.extensions.includes(extension) && extension === 'png'
}

interface BlobResult {
  bytes: Uint8Array
  sha256: string
}

async function validateBlob(value: unknown, maxBytes: number, section: string): Promise<BlobResult> {
  const blob = requireRecord(value, section, 'blob')
  rejectUnknownKeys(blob, BLOB_KEYS, section)
  if (blob.encoding !== 'base64') throw invalid(section, 'encoding 必须是 base64')
  const declared = requireNonNegativeInteger(blob.bytes, section, 'bytes')
  const declaredSha = requireString(blob.sha256, section, 'sha256')
  if (!SHA256_PATTERN.test(declaredSha)) throw invalid(section, 'sha256 必须是 64 位小写十六进制')
  const data = requireString(blob.data, section, 'data')
  const bytes = decodeBase64Strict(data, declared, maxBytes, section)
  const actual = await sha256Hex(bytes)
  if (actual !== declaredSha) throw corrupt(section, 'sha256 与原始字节不一致')
  return { bytes, sha256: actual }
}

/** 校验投影与编解码关键字段（与后端 `inspect_manifest` 的补强项逐项对齐）。 */
function inspectProjection(map: Record<string, unknown>): void {
  requireString(map.name, 'dataset.manifest', 'metadata.map.name')
  const projection = requireRecord(map.projection, 'dataset.manifest', 'metadata.map.projection')
  for (const field of ['name', 'world_origin', 'world_x_axis', 'world_z_axis']) {
    requireString(projection[field], 'dataset.manifest', `metadata.map.projection.${field}`)
  }
  requireNonNegativeInteger(
    projection.native_minimap_size_px,
    'dataset.manifest',
    'metadata.map.projection.native_minimap_size_px',
  )
  const codec = requireRecord(
    projection.minimap_codec,
    'dataset.manifest',
    'metadata.map.projection.minimap_codec',
  )
  for (const field of ['raw_bits', 'raw_min', 'raw_max', 'raw_to_world_extent_bw', 'bigworld_unit_m']) {
    requireNonNegativeInteger(codec[field], 'dataset.manifest', `metadata.map.projection.minimap_codec.${field}`)
  }
  const offset = codec.raw_to_world_offset_bw
  if (typeof offset !== 'number' || !Number.isSafeInteger(offset)) {
    throw invalid('dataset.manifest', 'metadata.map.projection.minimap_codec.raw_to_world_offset_bw 必须是整数')
  }
  requireString(codec.raw_axes, 'dataset.manifest', 'metadata.map.projection.minimap_codec.raw_axes')
}

/** 校验 roster 边界：非空、object_id 唯一非空、relation／team_id／布尔字段类型正确。 */
function inspectRoster(roster: unknown[]): void {
  if (roster.length === 0) {
    throw invalid('dataset.manifest', 'roster 为空，缺少可播放的玩家数据')
  }
  const ids = new Set<string>()
  for (const entry of roster) {
    const item = requireRecord(entry, 'dataset.manifest', 'roster 条目')
    const objectId = requireString(item.object_id, 'dataset.manifest', 'roster 条目 object_id')
    if (objectId.length === 0) throw invalid('dataset.manifest', 'roster 条目 object_id 不能为空')
    if (ids.has(objectId)) throw invalid('dataset.manifest', 'roster object_id 重复')
    ids.add(objectId)
    const relation = optionalField(item, 'relation')
    if (relation !== undefined && !(typeof relation === 'string' && TEAM_RELATIONS.has(relation))) {
      throw invalid('dataset.manifest', 'roster relation 不是已知枚举（friendly／enemy／unknown）')
    }
    const teamId = optionalField(item, 'team_id')
    if (teamId !== undefined && teamId !== null && !Number.isSafeInteger(teamId)) {
      throw invalid('dataset.manifest', 'roster team_id 必须是整数或 null')
    }
    for (const field of ['is_self', 'is_bot']) {
      const value = optionalField(item, field)
      if (value !== undefined) requireBoolean(value, 'dataset.manifest', `roster ${field}`)
    }
    const shipClass = optionalField(item, 'ship_class')
    if (shipClass !== undefined && shipClass !== null && typeof shipClass !== 'string') {
      throw invalid('dataset.manifest', 'roster ship_class 必须是字符串或 null')
    }
  }
}

/** 校验内嵌 manifest：既有 `wbr.replay-dataset/v1` 合同、投影关键字段、roster 边界、单分片与 build 一致性。 */
function inspectManifest(manifestBytes: Uint8Array, limits: WbrpackLimits, sourceBuild: number): void {
  const scan = scanJsonKeys(manifestBytes, { maxDepth: limits.maxJsonDepth, section: 'dataset.manifest' })
  if (scan.duplicateKey) throw invalid('dataset.manifest', `含重复键 \`${scan.duplicateKey}\``)
  if (scan.sensitiveKey) throw invalid('dataset.manifest', `含内部私有键 \`${scan.sensitiveKey}\``)
  if (scan.trailingData) throw corrupt('dataset.manifest', 'manifest JSON 末尾存在多余数据')
  if (scan.topLevel !== 'object') throw invalid('dataset.manifest', 'manifest 顶层必须是对象')

  let value: unknown
  try {
    value = JSON.parse(decodeUtf8Strict(manifestBytes, 'dataset.manifest'))
  } catch (error) {
    if (error instanceof Error && error.name === 'WbrpackError') throw error
    throw corrupt('dataset.manifest', 'manifest JSON 语法损坏')
  }
  const manifest = requireRecord(value, 'dataset.manifest', 'manifest')
  if (manifest.schema_version !== DATASET_SCHEMA_VERSION) {
    throw unsupported('dataset.manifest', 'dataset schema 版本不受支持')
  }
  const metadata = requireRecord(manifest.metadata, 'dataset.manifest', 'metadata')
  const map = requireRecord(metadata.map, 'dataset.manifest', 'metadata.map')
  inspectProjection(map)
  const version = requireRecord(metadata.version, 'dataset.manifest', 'metadata.version')
  for (const field of ['major', 'minor', 'patch']) {
    requireNonNegativeInteger(version[field], 'dataset.manifest', `metadata.version.${field}`)
  }
  for (const field of ['players_per_team', 'teams_count']) {
    requireNonNegativeInteger(metadata[field], 'dataset.manifest', `metadata.${field}`)
  }
  const timing = requireRecord(manifest.timing, 'dataset.manifest', 'timing')
  requireFiniteNumber(timing.recorded_end_t_s, 'dataset.manifest', 'timing.recorded_end_t_s')
  inspectRoster(requireArray(manifest.roster, 'dataset.manifest', 'roster'))
  requireArray(manifest.capabilities, 'dataset.manifest', 'capabilities')
  const chunks = requireArray(manifest.chunks, 'dataset.manifest', 'chunks')
  if (chunks.length !== 1) throw invalid('dataset.manifest', '首版只接受一个 dataset 分片')
  const chunk = requireRecord(chunks[0], 'dataset.manifest', 'chunks[0]')
  if (chunk.id !== DATASET_CHUNK_ID || chunk.file !== DATASET_CHUNK_FILE) {
    throw invalid('dataset.manifest', 'dataset 分片必须为 id=dataset、file=chunks/dataset.json')
  }
  requireFiniteNumber(chunk.start_t_s, 'dataset.manifest', 'chunks[0].start_t_s')
  requireFiniteNumber(chunk.end_t_s, 'dataset.manifest', 'chunks[0].end_t_s')
  requireBoolean(chunk.includes_pre_battle_samples, 'dataset.manifest', 'chunks[0].includes_pre_battle_samples')
  const build = requireNonNegativeInteger(version.build, 'dataset.manifest', 'metadata.version.build')
  if (build <= 0 || build > 0xffffffff) throw invalid('dataset.manifest', 'metadata.version.build 超出 u32 范围')
  if (build !== sourceBuild) throw invalid('dataset.manifest', 'manifest build 与 source.build 不一致')
}

/**
 * 校验内嵌 chunk 的键形状与空壳边界（值级 DTO 结构由主线程 `parseChunkDto` 复核）。
 *
 * 只用原始字节扫描的结果，不构造 128 MiB 级对象；`schema_version` 值、必需键类型与
 * "tracks／observations 均空"都在这一层拒绝，保证非法 nested 结构得到可读错误。
 */
function inspectChunk(chunkBytes: Uint8Array, limits: WbrpackLimits): void {
  const scan = scanJsonKeys(chunkBytes, {
    maxDepth: limits.maxJsonDepth,
    section: 'dataset.chunk',
    collectRootKeys: true,
  })
  if (scan.duplicateKey) throw invalid('dataset.chunk', `含重复键 \`${scan.duplicateKey}\``)
  if (scan.sensitiveKey) throw invalid('dataset.chunk', `含内部私有键 \`${scan.sensitiveKey}\``)
  if (scan.trailingData) throw corrupt('dataset.chunk', 'chunk JSON 末尾存在多余数据')
  if (scan.topLevel !== 'object') throw invalid('dataset.chunk', 'chunk 顶层必须是对象')

  const schema = scan.rootValues.get('schema_version')
  if (!schema || schema.kind !== 'string') {
    throw invalid('dataset.chunk', '缺少字符串字段 schema_version')
  }
  if (schema.value !== DATASET_SCHEMA_VERSION) {
    throw unsupported('dataset.chunk', 'dataset schema 版本不受支持')
  }
  let positionSamples = 0
  for (const key of CHUNK_REQUIRED_ARRAYS) {
    const info = scan.rootValues.get(key)
    if (!info) throw invalid('dataset.chunk', `缺少数组字段 \`${key}\``)
    if (info.kind !== 'array') throw invalid('dataset.chunk', `字段 \`${key}\` 必须是数组`)
    if (key === 'tracks' || key === 'observations') positionSamples += info.length
  }
  for (const key of CHUNK_REQUIRED_OBJECTS) {
    const info = scan.rootValues.get(key)
    if (!info) throw invalid('dataset.chunk', `缺少对象字段 \`${key}\``)
    if (info.kind !== 'object') throw invalid('dataset.chunk', `字段 \`${key}\` 必须是对象`)
  }
  if (positionSamples === 0) {
    throw invalid('dataset.chunk', 'tracks 与 observations 均为空，缺少可播放的位置数据')
  }
}

/**
 * 校验解压后的包 JSON 字节，返回原始 manifest／chunk 字节与已校验资源。
 *
 * 哈希只用于检测损坏，不保证来源真实；本函数不做任何网络与 DOM 操作。
 */
export async function validateWbrpackJson(
  jsonBytes: Uint8Array,
  limits: WbrpackLimits,
): Promise<ValidatedWbrpack> {
  if (jsonBytes.length > limits.maxJsonBytes) {
    throw tooLarge('package', '未压缩包 JSON 超过本地上限')
  }
  const scan = scanJsonKeys(jsonBytes, { maxDepth: limits.maxJsonDepth, section: 'package' })
  if (scan.duplicateKey) throw invalid('package', `含重复键 \`${scan.duplicateKey}\``)
  if (scan.trailingData) throw corrupt('package', '包 JSON 末尾存在多余数据')
  if (scan.topLevel !== 'object') throw invalid('package', '包 JSON 顶层必须是对象')

  let parsed: unknown
  try {
    parsed = JSON.parse(decodeUtf8Strict(jsonBytes, 'package'))
  } catch (error) {
    if (error instanceof Error && error.name === 'WbrpackError') throw error
    throw corrupt('package', '包 JSON 语法损坏')
  }
  const document = requireRecord(parsed, 'package', '包 JSON')
  rejectUnknownKeys(document, PACKAGE_KEYS, 'package')

  const schemaVersionValue = document.schema_version
  if (
    typeof schemaVersionValue !== 'number'
    || !Number.isSafeInteger(schemaVersionValue)
    || !SUPPORTED_PACKAGE_SCHEMA_VERSIONS.includes(schemaVersionValue)
  ) {
    throw unsupported(
      'package',
      '包 schema 版本不受支持（只接受 schema_version=1（旧含图包）或 2（纯数据包））',
    )
  }
  // 运行时值已通过上面的白名单，窄化为合同版本联合类型。
  const schemaVersion = schemaVersionValue as PackageSchemaVersion
  const packageId = requireString(document.package_id, 'package', 'package_id')
  if (!UUID_PATTERN.test(packageId)) throw invalid('package', 'package_id 必须是规范的连字符小写 UUID')
  const createdAt = requireString(document.created_at, 'package', 'created_at')
  if (!isRfc3339(createdAt)) throw invalid('package', 'created_at 不是 RFC3339 时间')

  const sourceDoc = requireRecord(document.source, 'source', 'source')
  rejectUnknownKeys(sourceDoc, SOURCE_KEYS, 'source')
  const source: PackageSource = { build: 0 }
  if (sourceDoc.filename !== undefined) {
    const filename = requireString(sourceDoc.filename, 'source', 'filename')
    if (filename.length > limits.maxSourceFilenameBytes) throw tooLarge('source', 'filename 元信息超过长度上限')
    if (!isMetadataFilename(filename)) throw invalid('source', 'filename 只允许单一文件名元信息，不得是路径')
    source.filename = filename
  }
  const build = requireNonNegativeInteger(sourceDoc.build, 'source', 'build')
  if (build <= 0 || build > 0xffffffff) throw invalid('source', 'build 必须是 1—4294967295 的整数')
  source.build = build
  if (sourceDoc.mode !== undefined) {
    const mode = requireString(sourceDoc.mode, 'source', 'mode')
    if (!MODE_PATTERN.test(mode)) throw invalid('source', 'mode 元信息格式无效')
    source.mode = mode
  }
  if (sourceDoc.recorded_at !== undefined) {
    const recordedAt = requireString(sourceDoc.recorded_at, 'source', 'recorded_at')
    if (!isRfc3339(recordedAt)) throw invalid('source', 'recorded_at 不是 RFC3339 时间')
    source.recordedAt = recordedAt
  }

  const dataset = requireRecord(document.dataset, 'dataset', 'dataset')
  rejectUnknownKeys(dataset, DATASET_KEYS, 'dataset')
  const manifest = await validateBlob(dataset.manifest, limits.maxManifestBytes, 'dataset.manifest')
  const chunk = await validateBlob(dataset.chunk, limits.maxChunkBytes, 'dataset.chunk')

  inspectManifest(manifest.bytes, limits, source.build)
  inspectChunk(chunk.bytes, limits)

  const integrity = requireRecord(document.integrity, 'integrity', 'integrity')
  const declaredDigest = requireString(integrity.dataset_sha256, 'integrity', 'dataset_sha256')
  if (!SHA256_PATTERN.test(declaredDigest)) throw invalid('integrity', 'dataset_sha256 必须是 64 位小写十六进制')
  const actualDigest = await sha256HexConcat([manifest.bytes, chunk.bytes])
  if (actualDigest !== declaredDigest) {
    throw corrupt('integrity', 'dataset_sha256 与 manifest||chunk 原始字节摘要不一致')
  }

  const assetList = requireArray(document.assets, 'assets', 'assets')
  // D29：v2 是纯数据包，空 `assets` 是合同要求，不是“旧包资源缺失”；携资源直接按结构不符拒绝。
  if (schemaVersion === PACKAGE_SCHEMA_VERSION && assetList.length > 0) {
    throw invalid('assets', 'schema_version=2 为纯数据包，不得内嵌资源（assets 必须为空数组）')
  }
  if (assetList.length > limits.maxAssetEntries) throw tooLarge('assets', '资源条目数超过上限')
  let declaredTotal = 0
  for (const entry of assetList) {
    const asset = requireRecord(entry, 'assets', 'asset')
    const declared = requireNonNegativeInteger(asset.bytes, 'assets', 'bytes')
    if (declared > limits.maxAssetBytes) throw tooLarge('assets', '单条资源声明字节超过上限')
    declaredTotal += declared
    if (declaredTotal > limits.maxAssetTotalBytes) throw tooLarge('assets', '资源总声明字节超过上限')
  }

  const seenKeys = new Set<string>()
  const assets: DecodedAsset[] = []
  let assetTotal = 0
  for (const entry of assetList) {
    const asset = requireRecord(entry, 'assets', 'asset')
    rejectUnknownKeys(asset, ASSET_KEYS, 'assets')
    const key = requireString(asset.key, 'assets', 'key')
    if (!isAllowedAssetPngKey(key)) throw invalid('assets', '资源 key 不在白名单 PNG 分类内')
    const normalized = key.toLowerCase()
    if (seenKeys.has(normalized)) throw invalid('assets', '资源 key 重复（大小写不敏感）')
    seenKeys.add(normalized)
    if (asset.mime !== PNG_MIME) throw invalid('assets', '资源 MIME 必须是 image/png')
    const declared = requireNonNegativeInteger(asset.bytes, 'assets', 'bytes')
    const declaredSha = requireString(asset.sha256, 'assets', 'sha256')
    if (!SHA256_PATTERN.test(declaredSha)) throw invalid('assets', 'sha256 必须是 64 位小写十六进制')
    const data = requireString(asset.data, 'assets', 'data')
    const bytes = decodeBase64Strict(data, declared, limits.maxAssetBytes, 'assets')
    const actual = await sha256Hex(bytes)
    if (actual !== declaredSha) throw corrupt('assets', 'sha256 与资源原始字节不一致')
    validatePng(bytes, limits, 'assets')
    assetTotal += bytes.length
    if (assetTotal > limits.maxAssetTotalBytes) throw tooLarge('assets', '资源总字节超过上限')
    assets.push({ key, bytes })
  }

  return {
    schemaVersion,
    packageId,
    createdAt,
    source,
    manifestBytes: manifest.bytes,
    chunkBytes: chunk.bytes,
    assets,
    stats: {
      jsonBytes: jsonBytes.length,
      manifestBytes: manifest.bytes.length,
      chunkBytes: chunk.bytes.length,
      assetCount: assets.length,
      assetBytes: assetTotal,
    },
  }
}
