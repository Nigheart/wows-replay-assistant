/**
 * D26 TP11 本地数据包（`.wbrpack`）解码预算。
 *
 * 这些是**前端本地解码的自限**，不是后端配置，也不改变后端合同：
 * - 与后端默认逐项对齐的部分直接沿用同一数值；
 * - 唯一更严的一项是 `maxJsonBytes`：后端合同默认 256 MiB，浏览器本地解码取 128 MiB
 *   以控制峰值内存（工程保守值，不是用户定数）。
 *
 * 任何一项超限都返回 `package_too_large`，并引导用户改用服务器导入。
 */

export interface WbrpackLimits {
  /** 压缩后的 `.wbrpack` 字节上限（与 WBR_PACKAGE_MAX_BYTES 默认一致）。 */
  maxCompressedBytes: number
  /** 解压后的包 JSON 字节上限（严于后端默认 256 MiB）。 */
  maxJsonBytes: number
  /** 内嵌 manifest 原始字节上限。 */
  maxManifestBytes: number
  /** 内嵌 chunk 原始字节上限。 */
  maxChunkBytes: number
  /** 单条资源解码后字节上限。 */
  maxAssetBytes: number
  /** 全部资源解码后总字节上限。 */
  maxAssetTotalBytes: number
  /** 资源条目数上限。 */
  maxAssetEntries: number
  /** 包 JSON 与内嵌 dataset JSON 的最大嵌套深度。 */
  maxJsonDepth: number
  /** PNG 单边最大像素数。 */
  maxPngDimension: number
  /** PNG 宽 × 高像素预算。 */
  maxPngPixels: number
  /** `source.filename` 元信息最大字节数。 */
  maxSourceFilenameBytes: number
  /**
   * 解压总量与压缩输入量的比值上限（与后端 `GzipLimits::max_expansion_ratio` 同源）。
   * 只在解压总量超过 {@link expansionRatioGraceBytes} 后生效，避免把几十字节的正常小包误拒。
   */
  maxExpansionRatio: number
  /** 比例判定的豁免字节数（与后端 `ratio_grace_bytes` 同源）。 */
  expansionRatioGraceBytes: number
  /** gzip 头（含 FEXTRA／FNAME／FCOMMENT／FHCRC）允许的最大字节数（与后端 `max_header_bytes` 同源）。 */
  maxHeaderBytes: number
}

/** 工程保守默认值：与后端合同对齐，`maxJsonBytes` 更严。 */
export const WBRPACK_LIMITS: WbrpackLimits = {
  maxCompressedBytes: 64 * 1024 * 1024,
  maxJsonBytes: 128 * 1024 * 1024,
  maxManifestBytes: 4 * 1024 * 1024,
  maxChunkBytes: 128 * 1024 * 1024,
  maxAssetBytes: 8 * 1024 * 1024,
  maxAssetTotalBytes: 64 * 1024 * 1024,
  maxAssetEntries: 1024,
  maxJsonDepth: 64,
  maxPngDimension: 16_384,
  maxPngPixels: 64 * 1024 * 1024,
  maxSourceFilenameBytes: 255,
  // 与后端 `GzipLimits::engineering_defaults()` 同源：200:1、64 KiB 比例豁免、64 KiB 头上限。
  maxExpansionRatio: 200,
  expansionRatioGraceBytes: 64 * 1024,
  maxHeaderBytes: 64 * 1024,
}

/** pako 输出分块大小：64 KiB，与后端 `GzipLimits` 的分块口径一致。 */
export const WBRPACK_INFLATE_CHUNK_BYTES = 64 * 1024
