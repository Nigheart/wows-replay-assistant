/**
 * 本地数据包解码编排（纯函数，可在 Worker 与 Node 测试中运行）。
 *
 * 步骤：压缩字节上限 → gzip 容器校验与 raw-deflate 解压（pako）→ 包合同校验
 * （原始字节扫描、base64、逐文件 SHA-256、拼接摘要、版本 1／2 与资源白名单／PNG）→
 * 严格 UTF-8 文本化 → **在 Worker 内**完成 `parseManifestDto`／`parseChunkDto` 与
 * `adaptReplayDataset`，直接产出可 structured-clone 的 `ReplayDataset`。
 *
 * 这样主线程只负责按包版本建资源解析器（v1 包内 Blob／v2 网站官方资源），不做
 * 50 MiB 级 JSON.parse 与 DTO 适配，界面不会因此冻结，取消也能真正生效
 * （Worker 被 terminate 后不会有半成品回传）。
 */

import { adaptManifestAndChunk, parseChunkDto, parseManifestDto } from '../adapter'
import type { ReplayDataset } from '../types'
import { type PackageSchemaVersion, type PackageSource, validateWbrpackJson } from './contract'
import { asWbrpackError } from './errors'
import { decodeUtf8Strict, inflateGzipMember } from './gzip'
import { WBRPACK_LIMITS, type WbrpackLimits } from './limits'

export type DecodeStage = 'inflate' | 'contract' | 'adapt' | 'ready'

export interface DecodedAssetBytes {
  key: string
  bytes: Uint8Array
}

export interface DecodedPackage {
  /** 包合同版本：1 = 旧包（包内资源）；2 = 纯数据包（资源来自网站）。 */
  schemaVersion: PackageSchemaVersion
  packageId: string
  createdAt: string
  source: PackageSource
  /** 已适配的数据集：主线程不再重复解析或适配。 */
  dataset: ReplayDataset
  assets: DecodedAssetBytes[]
  stats: {
    compressedBytes: number
    jsonBytes: number
    manifestBytes: number
    chunkBytes: number
    assetCount: number
    assetBytes: number
  }
}

/** 解码一个 `.wbrpack` 缓冲区；失败一律抛 `WbrpackError`（含稳定分类）。 */
export async function decodeWbrpack(
  buffer: ArrayBuffer,
  limits: WbrpackLimits = WBRPACK_LIMITS,
  onStage?: (stage: DecodeStage) => void,
): Promise<DecodedPackage> {
  const compressedBytes = buffer.byteLength
  onStage?.('inflate')

  let jsonBytes: Uint8Array | null = null
  let validated: Awaited<ReturnType<typeof validateWbrpackJson>>
  try {
    const inflated = inflateGzipMember(new Uint8Array(buffer), limits)
    jsonBytes = inflated.bytes
    onStage?.('contract')
    validated = await validateWbrpackJson(jsonBytes, limits)
  } catch (error) {
    throw asWbrpackError(error, 'package')
  } finally {
    // 包 JSON 字节在校验后不再需要，显式释放（真实样本量级约 67 MB）。
    jsonBytes = null
  }

  onStage?.('adapt')
  const manifestText = decodeUtf8Strict(validated.manifestBytes, 'dataset.manifest')
  const chunkText = decodeUtf8Strict(validated.chunkBytes, 'dataset.chunk')
  let dataset: ReplayDataset
  try {
    dataset = adaptManifestAndChunk(parseManifestDto(JSON.parse(manifestText)), parseChunkDto(JSON.parse(chunkText)))
  } catch (error) {
    throw asWbrpackError(error, 'dataset')
  }
  onStage?.('ready')

  return {
    schemaVersion: validated.schemaVersion,
    packageId: validated.packageId,
    createdAt: validated.createdAt,
    source: validated.source,
    dataset,
    assets: validated.assets,
    stats: {
      compressedBytes,
      jsonBytes: validated.stats.jsonBytes,
      manifestBytes: validated.stats.manifestBytes,
      chunkBytes: validated.stats.chunkBytes,
      assetCount: validated.stats.assetCount,
      assetBytes: validated.stats.assetBytes,
    },
  }
}
