/**
 * CRC-32（IEEE 802.3，多项式 0xEDB88320）表驱动实现。
 *
 * 只用于 gzip 合同校验（trailer 的 CRC32 与可选 FHCRC 的低 16 位），不用于安全用途。
 */

const TABLE = (() => {
  const table = new Uint32Array(256)
  for (let index = 0; index < 256; index += 1) {
    let value = index
    for (let bit = 0; bit < 8; bit += 1) {
      value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1
    }
    table[index] = value >>> 0
  }
  return table
})()

/** 计算字节序列的 CRC-32（无符号 32 位）。 */
export function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff
  for (let index = 0; index < bytes.length; index += 1) {
    crc = TABLE[(crc ^ bytes[index]) & 0xff] ^ (crc >>> 8)
  }
  return (crc ^ 0xffffffff) >>> 0
}
