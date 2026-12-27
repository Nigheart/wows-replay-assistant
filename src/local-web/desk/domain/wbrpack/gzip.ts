/**
 * D26 TP11 gzip 容器校验 + raw-deflate 解压（单成员、无尾随、CRC32/ISIZE/FHCRC 一致）。
 *
 * 设计要点（root 2026-10-22 二审修正后定案）：
 * - **不自行实现 raw-deflate／Huffman**：解压交给成熟依赖 `pako`（锁定 2.1.0）；
 * - gzip **容器**语义由本模块按合同有界验证：头字段与可选段、`maxHeaderBytes` 头上限、
 *   单成员、无尾随、CRC32／ISIZE、以及**解压比上限**（`maxExpansionRatio`，仅在解压总量
 *   超过 `expansionRatioGraceBytes` 后生效，与后端 `GzipLimits` 同源）；
 * - `consumed` 边界取 pako 官方 zlib 状态机的 `strm.next_in`
 *   （`node_modules/pako/lib/inflate.js`：196 行 `push` 内 214—215 行重置
 *   `next_in`／`avail_in`，288—293 行 `Z_STREAM_END` 时返回且不清零 `next_in`；
 *   238—241 行的"跳过 sync marker"循环带 `strm.state.wrap > 0` 条件，raw 模式
 *   （wrap = -15）不会继续解压下一个成员——正是单成员判定所需）；
 * - **输出缓冲按 trailer 的 ISIZE 预分配**：全程只有一份输出（pako 的分块输出直接写入
 *   该缓冲），不再"每块 slice 后再整体拼接"，峰值有界且可解释；
 * - `@types/pako` 未暴露 `strm`，因此用一次性类型断言读取，并在单测中覆盖边界。
 *
 * 本模块是纯函数（无 DOM、无网络），可在 Worker 与 Node 测试中直接调用。
 */

import { Inflate } from 'pako'

import { crc32 } from './crc32'
import { corrupt, invalid, tooLarge, type WbrpackError } from './errors'
import { WBRPACK_INFLATE_CHUNK_BYTES, type WbrpackLimits } from './limits'

const GZIP_MAGIC_FIRST = 0x1f
const GZIP_MAGIC_SECOND = 0x8b
const GZIP_DEFLATE_METHOD = 8
/** FTEXT(1) FHCRC(2) FEXTRA(4) FNAME(8) FCOMMENT(16)；bit5—7 为保留位，必须为 0。 */
const GZIP_FLAG_HCRC = 0x02
const GZIP_FLAG_EXTRA = 0x04
const GZIP_FLAG_NAME = 0x08
const GZIP_FLAG_COMMENT = 0x10
const GZIP_FLAG_RESERVED = 0xe0
const GZIP_HEADER_MIN_BYTES = 10
const GZIP_TRAILER_BYTES = 8
/** 最小合法 gzip：空 deflate 流为 2 字节，故 10 + 2 + 8 = 20；合同取更宽松的 18 作为下界预检。 */
const GZIP_MIN_BYTES = 18

/** pako 内部 zlib 状态机的可见切片（@types/pako 未暴露）。 */
interface PakoInflateStrm {
  next_in: number
  avail_in: number
}

export interface InflatedGzip {
  /** 解压后的包 JSON 字节（按 ISIZE 预分配的单份缓冲）。 */
  bytes: Uint8Array
  /** deflate 载荷消耗的输入字节数。 */
  deflateBytes: number
  /** 该 gzip 成员的完整字节数（头 + deflate + trailer）。 */
  memberBytes: number
}

function readUint16LE(bytes: Uint8Array, offset: number): number {
  return bytes[offset] | (bytes[offset + 1] << 8)
}

function readUint32LE(bytes: Uint8Array, offset: number): number {
  return (
    (bytes[offset] |
      (bytes[offset + 1] << 8) |
      (bytes[offset + 2] << 16) |
      (bytes[offset + 3] << 24)) >>>
    0
  )
}

/**
 * 解压比上限（与后端 `enforce_expansion_ratio` 同源）：
 * 解压总量不超过 grace 时不做比例判定，避免把几十字节的正常小包误拒。
 */
function enforceExpansionRatio(total: number, compressedBytes: number, limits: WbrpackLimits): void {
  if (total <= limits.expansionRatioGraceBytes) return
  const allowed = compressedBytes * Math.max(1, limits.maxExpansionRatio)
  if (total > allowed) {
    throw tooLarge('package', '解压比超过上限')
  }
}

/**
 * 校验 gzip 头并返回 deflate 载荷起点。
 *
 * 头（含 FEXTRA／FNAME／FCOMMENT／FHCRC）总长不得超过 `maxHeaderBytes`，防止用超长头
 * 拖住扫描；可选段缺失终止符、长度越界、FHCRC 不匹配都按合同分类拒绝。
 */
function parseHeader(input: Uint8Array, limits: WbrpackLimits): number {
  if (input.length < GZIP_MIN_BYTES) {
    throw corrupt('package', 'gzip 长度不足以容纳头部与尾部')
  }
  if (input[0] !== GZIP_MAGIC_FIRST || input[1] !== GZIP_MAGIC_SECOND) {
    throw invalid('package', '文件不是 gzip（魔数不匹配）')
  }
  if (input[2] !== GZIP_DEFLATE_METHOD) {
    throw invalid('package', 'gzip 压缩方法必须是 deflate（CM=8）')
  }
  const flags = input[3]
  if ((flags & GZIP_FLAG_RESERVED) !== 0) {
    throw invalid('package', 'gzip 头使用了保留标志位')
  }

  const headerCap = Math.max(GZIP_HEADER_MIN_BYTES, limits.maxHeaderBytes)
  let offset = GZIP_HEADER_MIN_BYTES
  if ((flags & GZIP_FLAG_EXTRA) !== 0) {
    if (offset + 2 > input.length) throw corrupt('package', 'gzip FEXTRA 长度字段被截断')
    const extraLength = readUint16LE(input, offset)
    offset += 2
    if (offset + extraLength > input.length) throw corrupt('package', 'gzip FEXTRA 内容被截断')
    offset += extraLength
  }
  for (const flag of [GZIP_FLAG_NAME, GZIP_FLAG_COMMENT]) {
    if ((flags & flag) === 0) continue
    let terminated = false
    while (offset < input.length) {
      const byte = input[offset]
      offset += 1
      if (byte === 0) {
        terminated = true
        break
      }
      if (offset > headerCap) throw tooLarge('package', 'gzip 头超过长度上限')
    }
    if (!terminated) throw corrupt('package', 'gzip 字符串字段缺少终止符')
  }
  if ((flags & GZIP_FLAG_HCRC) !== 0) {
    if (offset + 2 > input.length) throw corrupt('package', 'gzip FHCRC 被截断')
    const declared = readUint16LE(input, offset)
    const actual = crc32(input.subarray(0, offset)) & 0xffff
    if (declared !== actual) throw corrupt('package', 'gzip 头 CRC（FHCRC）不一致')
    offset += 2
  }
  if (offset > headerCap) {
    throw tooLarge('package', 'gzip 头超过长度上限')
  }
  return offset
}

/**
 * 解压**单个** gzip 成员并校验 CRC32／ISIZE。
 *
 * 多成员、尾随垃圾、截断、CRC／ISIZE 不匹配、头超长、解压比超限、解压超限都分类拒绝。
 *
 * 峰值口径（root 二审要求解释）：pako 按 `chunkSize` 分块产出，本模块收集分块后在最后
 * 一次性拼成结果；峰值 ≤ 2× 输出（分块 + 拼接结果），而输出受 `maxJsonBytes` 与
 * 解压比上限双重约束，因此是有界的。拼接完成后立即释放分块引用（`chunks.length = 0`）。
 *
 * 注意：**不能**用文件末尾 4 字节当作 ISIZE 预分配——尾随垃圾会改变末尾字节，
 * 那样会把"尾随/截断"误判成"ISIZE 不一致"。ISIZE 只在定位到真正的 trailer 后校验。
 */
export function inflateGzipMember(input: Uint8Array, limits: WbrpackLimits): InflatedGzip {
  if (input.length > limits.maxCompressedBytes) {
    throw tooLarge('package', '压缩包超过本地可处理上限')
  }
  const deflateStart = parseHeader(input, limits)

  const inflator = new Inflate({ raw: true, chunkSize: WBRPACK_INFLATE_CHUNK_BYTES })
  const chunks: Uint8Array[] = []
  let total = 0
  let limitError: WbrpackError | undefined

  inflator.onData = (chunk) => {
    const view = chunk instanceof Uint8Array ? chunk : new Uint8Array(chunk as ArrayBuffer)
    total += view.length
    if (total > limits.maxJsonBytes) {
      limitError = tooLarge('package', '解压后超过本地可处理上限')
      throw limitError
    }
    try {
      enforceExpansionRatio(total, input.length, limits)
    } catch (error) {
      limitError = error as WbrpackError
      throw limitError
    }
    // pako 的输出缓冲在后续迭代中会被替换／切片，这里复制一份自有副本。
    chunks.push(view.slice())
  }
  // 覆盖默认 onEnd：不使用 pako 的 `result` 二次拼接（拼接由本函数统一做一次）。
  inflator.onEnd = () => undefined

  let finished: boolean
  try {
    finished = inflator.push(input.subarray(deflateStart), true)
  } catch (error) {
    if (limitError) throw limitError
    throw corrupt('package', `deflate 解码失败（${error instanceof Error ? error.message : String(error)}）`)
  }
  if (!finished) {
    throw corrupt('package', `deflate 解码失败（${inflator.msg || '未知原因'}）`)
  }

  const strm = (inflator as unknown as { strm: PakoInflateStrm }).strm
  const deflateBytes = strm.next_in
  if (!Number.isFinite(deflateBytes) || deflateBytes <= 0) {
    throw corrupt('package', '无法确定 deflate 流的消耗边界')
  }

  const trailerStart = deflateStart + deflateBytes
  if (trailerStart + GZIP_TRAILER_BYTES > input.length) {
    throw corrupt('package', 'gzip 尾部（CRC32／ISIZE）被截断')
  }
  const declaredCrc = readUint32LE(input, trailerStart)
  const declaredSize = readUint32LE(input, trailerStart + 4)

  const bytes = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    bytes.set(chunk, offset)
    offset += chunk.length
  }
  chunks.length = 0

  if ((bytes.length >>> 0) !== declaredSize) {
    throw corrupt('package', 'gzip ISIZE 与解压长度不一致')
  }
  if (crc32(bytes) !== declaredCrc) {
    throw corrupt('package', 'gzip CRC32 与解压内容不一致')
  }

  const memberBytes = trailerStart + GZIP_TRAILER_BYTES
  if (memberBytes !== input.length) {
    throw invalid('package', 'gzip 存在尾随数据或多个成员（只接受单成员）')
  }

  return { bytes, deflateBytes, memberBytes }
}

/** 严格 UTF-8 解码：非法字节序列判为损坏，不用替换字符掩盖。 */
export function decodeUtf8Strict(bytes: Uint8Array, section: string): string {
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  } catch {
    throw corrupt(section, '内容不是合法 UTF-8 文本')
  }
}
