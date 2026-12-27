/**
 * PNG 容器校验（与后端 `package.rs::validate_png` 等价的最小充分集）。
 *
 * 只检查容器结构与关键字段组合，不解码像素；资源只允许白名单分类的 PNG，
 * 因此这里同时承担"不是 PNG 就被拒绝"的职责（不伪造 MIME）。
 */

import { corrupt, tooLarge } from './errors'
import type { WbrpackLimits } from './limits'

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]

function isAsciiAlpha(byte: number): boolean {
  return (byte >= 0x41 && byte <= 0x5a) || (byte >= 0x61 && byte <= 0x7a)
}

/** 校验 PNG 容器：签名、IHDR、IDAT、IEND、尺寸与位深组合。 */
export function validatePng(bytes: Uint8Array, limits: WbrpackLimits, section: string): void {
  if (bytes.length < PNG_SIGNATURE.length) {
    throw corrupt(section, '资源内容不是 PNG（长度不足）')
  }
  for (let index = 0; index < PNG_SIGNATURE.length; index += 1) {
    if (bytes[index] !== PNG_SIGNATURE[index]) {
      throw corrupt(section, '资源内容不是 PNG（签名不匹配）')
    }
  }

  let offset = PNG_SIGNATURE.length
  let first = true
  let sawIdat = false
  let sawIend = false
  while (offset < bytes.length) {
    if (sawIend) {
      throw corrupt(section, 'PNG IEND 之后存在多余数据')
    }
    const headerEnd = offset + 8
    if (headerEnd > bytes.length) {
      throw corrupt(section, 'PNG 块头被截断')
    }
    const length =
      ((bytes[offset] << 24) | (bytes[offset + 1] << 16) | (bytes[offset + 2] << 8) | bytes[offset + 3]) >>> 0
    const typeStart = offset + 4
    for (let index = typeStart; index < typeStart + 4; index += 1) {
      if (!isAsciiAlpha(bytes[index])) {
        throw corrupt(section, 'PNG 块类型不是 ASCII 字母')
      }
    }
    const isIhdr = bytes[typeStart] === 0x49 && bytes[typeStart + 1] === 0x48 && bytes[typeStart + 2] === 0x44 && bytes[typeStart + 3] === 0x52
    const isIdat = bytes[typeStart] === 0x49 && bytes[typeStart + 1] === 0x44 && bytes[typeStart + 2] === 0x41 && bytes[typeStart + 3] === 0x54
    const isIend = bytes[typeStart] === 0x49 && bytes[typeStart + 1] === 0x45 && bytes[typeStart + 2] === 0x4e && bytes[typeStart + 3] === 0x44

    const dataStart = headerEnd
    const dataEnd = dataStart + length
    const chunkEnd = dataEnd + 4
    if (chunkEnd > bytes.length) {
      throw corrupt(section, 'PNG 块长度越过文件末尾')
    }

    if (first) {
      if (!isIhdr || length !== 13) {
        throw corrupt(section, 'PNG 首块必须是 13 字节 IHDR')
      }
      const width = ((bytes[dataStart] << 24) | (bytes[dataStart + 1] << 16) | (bytes[dataStart + 2] << 8) | bytes[dataStart + 3]) >>> 0
      const height = ((bytes[dataStart + 4] << 24) | (bytes[dataStart + 5] << 16) | (bytes[dataStart + 6] << 8) | bytes[dataStart + 7]) >>> 0
      if (width === 0 || height === 0) {
        throw corrupt(section, 'PNG 宽高不能为 0')
      }
      if (width > limits.maxPngDimension || height > limits.maxPngDimension) {
        throw tooLarge(section, 'PNG 单边像素超过上限')
      }
      if (width * height > limits.maxPngPixels) {
        throw tooLarge(section, 'PNG 像素数超过上限')
      }
      const bitDepth = bytes[dataStart + 8]
      const colorType = bytes[dataStart + 9]
      const compression = bytes[dataStart + 10]
      const filter = bytes[dataStart + 11]
      const interlace = bytes[dataStart + 12]
      const allowedDepths =
        colorType === 0 ? [1, 2, 4, 8, 16]
          : colorType === 2 ? [8, 16]
            : colorType === 3 ? [1, 2, 4, 8]
              : colorType === 4 || colorType === 6 ? [8, 16]
                : []
      if (allowedDepths.length === 0) {
        throw corrupt(section, 'PNG 颜色类型非法')
      }
      if (!allowedDepths.includes(bitDepth)) {
        throw corrupt(section, 'PNG 位深与颜色类型组合非法')
      }
      if (compression !== 0) throw corrupt(section, 'PNG 压缩方法必须为 0')
      if (filter !== 0) throw corrupt(section, 'PNG 过滤方法必须为 0')
      if (interlace > 1) throw corrupt(section, 'PNG 交错方法必须为 0 或 1')
      first = false
    } else if (isIhdr) {
      throw corrupt(section, 'PNG IHDR 只能出现一次')
    }

    if (isIdat) sawIdat = true
    if (isIend) {
      if (length !== 0) throw corrupt(section, 'PNG IEND 块长度必须为 0')
      sawIend = true
    }
    offset = chunkEnd
  }

  if (first || !sawIend || !sawIdat) {
    throw corrupt(section, 'PNG 缺少 IHDR、IDAT 或 IEND')
  }
}
