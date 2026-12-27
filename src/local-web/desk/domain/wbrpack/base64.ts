/**
 * 严格 base64 解码（标准字母表，含 `=` 填充）。
 *
 * 合同要求先按**声明字节数**预检编码长度，再解码并复核长度，避免"声明与载荷脱钩"
 * 时先分配超大缓冲。
 *
 * 错误分类（与后端 `package.rs::decode_base64_declared` 的**拒绝集合**一致，
 * 前端按形状／内容细分，便于定位）：
 * - `invalid_package`（编码形状不合法）：编码长度与声明字节数脱钩、长度不是 4 的倍数、
 *   `=` 出现在非尾部、尾部存在**非零填充位**（非规范编码，Rust `STANDARD` 默认
 *   `decode_allow_trailing_bits = false` 同样拒绝）；
 * - `package_corrupt`（载荷内容不合法或与声明不符）：含字母表外字符、解码字节数与声明不一致。
 *
 * 后端把所有引擎错误统一映射为 `package_corrupt`；本模块把"形状"类细分出来，
 * 两者**拒绝的输入集合完全相同**（本轮 root 实测 vitest 指出 `AA=A` 的分类问题后修正）。
 */

import { corrupt, invalid, tooLarge } from './errors'

const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
const REVERSE = (() => {
  const table = new Int16Array(128).fill(-1)
  for (let index = 0; index < ALPHABET.length; index += 1) table[ALPHABET.charCodeAt(index)] = index
  return table
})()

const PAD = 0x3d

/** 标准 base64 编码长度：`ceil(n / 3) * 4`。 */
export function base64EncodedLength(decodedBytes: number): number {
  return Math.ceil(decodedBytes / 3) * 4
}

/**
 * 按声明长度解码 base64。
 *
 * @param data 编码字符串
 * @param declaredBytes 包内声明的解码后字节数
 * @param maxBytes 该段的字节上限
 * @param section 诊断用定位段名
 */
export function decodeBase64Strict(
  data: string,
  declaredBytes: number,
  maxBytes: number,
  section: string,
): Uint8Array {
  if (!Number.isSafeInteger(declaredBytes) || declaredBytes < 0) {
    throw invalid(section, '声明字节数不是非负整数')
  }
  if (declaredBytes > maxBytes) {
    throw tooLarge(section, '声明字节数超过上限')
  }
  const expected = base64EncodedLength(declaredBytes)
  if (data.length > base64EncodedLength(maxBytes)) {
    throw tooLarge(section, 'base64 编码长度超过上限')
  }
  if (data.length !== expected) {
    throw invalid(section, '声明字节数与 base64 编码长度不一致')
  }
  if (data.length % 4 !== 0) {
    throw invalid(section, 'base64 长度必须是 4 的倍数')
  }

  const padding = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0
  const bodyLength = data.length - padding

  // 非规范尾部：`XY==` 的第二字符低 4 位、`XYZ=` 的第三字符低 2 位必须为 0，
  // 否则是"未使用位非零"的非规范编码（Rust STANDARD 同样拒绝）。
  if (padding === 2 && bodyLength >= 1) {
    const second = REVERSE[data.charCodeAt(bodyLength - 1)]
    if (second >= 0 && (second & 0b1111) !== 0) {
      throw invalid(section, 'base64 尾部存在非零填充位（非规范编码）')
    }
  } else if (padding === 1 && bodyLength >= 2) {
    const third = REVERSE[data.charCodeAt(bodyLength - 1)]
    if (third >= 0 && (third & 0b11) !== 0) {
      throw invalid(section, 'base64 尾部存在非零填充位（非规范编码）')
    }
  }

  const output = new Uint8Array((data.length / 4) * 3 - padding)

  let outputIndex = 0
  for (let index = 0; index < data.length; index += 4) {
    const codes = [0, 0, 0, 0]
    for (let slot = 0; slot < 4; slot += 1) {
      const position = index + slot
      const charCode = data.charCodeAt(position)
      if (charCode === PAD) {
        // `=` 只能出现在尾部填充区；出现在其它位置属**形状**不符，不是"损坏"。
        if (position < bodyLength) throw invalid(section, 'base64 填充位置非法')
        codes[slot] = 0
        continue
      }
      if (position >= bodyLength) {
        throw invalid(section, 'base64 填充位置非法')
      }
      const value = charCode < 128 ? REVERSE[charCode] : -1
      if (value < 0) throw corrupt(section, 'base64 含非法字符')
      codes[slot] = value
    }
    const combined = (codes[0] << 18) | (codes[1] << 12) | (codes[2] << 6) | codes[3]
    if (outputIndex < output.length) output[outputIndex++] = (combined >> 16) & 0xff
    if (outputIndex < output.length) output[outputIndex++] = (combined >> 8) & 0xff
    if (outputIndex < output.length) output[outputIndex++] = combined & 0xff
  }

  if (output.length !== declaredBytes) {
    throw corrupt(section, '解码字节数与声明不一致')
  }
  return output
}
