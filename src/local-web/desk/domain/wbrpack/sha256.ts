/**
 * SHA-256 摘要（优先 WebCrypto；不安全上下文中回退到纯 JavaScript）。
 *
 * 合同要求：manifest／chunk 的哈希针对**原始字节**，`integrity.dataset_sha256`
 * 针对 `manifest || chunk` 的拼接字节；消费端不得解析成对象后重序列化再哈希。
 * 拼接摘要会临时分配 `manifest.length + chunk.length` 的缓冲（真实样本约 50 MB），
 * 调用方需保证已在预算内并尽快释放。
 */

const HEX = '0123456789abcdef'

function toHex(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer)
  let output = ''
  for (let index = 0; index < bytes.length; index += 1) {
    output += HEX[bytes[index] >> 4] + HEX[bytes[index] & 0x0f]
  }
  return output
}

function subtle(): SubtleCrypto | undefined {
  const cryptoApi = globalThis.crypto
  return cryptoApi?.subtle
}

// FIPS 180-4 SHA-256 initial hash values and round constants.
const INITIAL_HASH = new Uint32Array([
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
])

const ROUND_CONSTANTS = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
  0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
  0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
  0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
  0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
  0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
  0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
  0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
  0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
])

function rotateRight(value: number, amount: number): number {
  return (value >>> amount) | (value << (32 - amount))
}

function compressBlock(state: Uint32Array, input: DataView, offset: number, schedule: Uint32Array): void {
  for (let index = 0; index < 16; index += 1) {
    schedule[index] = input.getUint32(offset + index * 4, false)
  }
  for (let index = 16; index < 64; index += 1) {
    const previous15 = schedule[index - 15]
    const previous2 = schedule[index - 2]
    const smallSigma0 = rotateRight(previous15, 7) ^ rotateRight(previous15, 18) ^ (previous15 >>> 3)
    const smallSigma1 = rotateRight(previous2, 17) ^ rotateRight(previous2, 19) ^ (previous2 >>> 10)
    schedule[index] = (
      schedule[index - 16] + smallSigma0 + schedule[index - 7] + smallSigma1
    ) >>> 0
  }

  let a = state[0]
  let b = state[1]
  let c = state[2]
  let d = state[3]
  let e = state[4]
  let f = state[5]
  let g = state[6]
  let h = state[7]

  for (let index = 0; index < 64; index += 1) {
    const largeSigma1 = rotateRight(e, 6) ^ rotateRight(e, 11) ^ rotateRight(e, 25)
    const choose = (e & f) ^ (~e & g)
    const temp1 = (h + largeSigma1 + choose + ROUND_CONSTANTS[index] + schedule[index]) >>> 0
    const largeSigma0 = rotateRight(a, 2) ^ rotateRight(a, 13) ^ rotateRight(a, 22)
    const majority = (a & b) ^ (a & c) ^ (b & c)
    const temp2 = (largeSigma0 + majority) >>> 0

    h = g
    g = f
    f = e
    e = (d + temp1) >>> 0
    d = c
    c = b
    b = a
    a = (temp1 + temp2) >>> 0
  }

  state[0] = (state[0] + a) >>> 0
  state[1] = (state[1] + b) >>> 0
  state[2] = (state[2] + c) >>> 0
  state[3] = (state[3] + d) >>> 0
  state[4] = (state[4] + e) >>> 0
  state[5] = (state[5] + f) >>> 0
  state[6] = (state[6] + g) >>> 0
  state[7] = (state[7] + h) >>> 0
}

/** FIPS 180-4 fallback for browsers/Workers without WebCrypto in insecure contexts. */
function sha256Fallback(bytes: Uint8Array): ArrayBuffer {
  const state = new Uint32Array(INITIAL_HASH)
  const schedule = new Uint32Array(64)
  const fullBlocks = Math.floor(bytes.length / 64)
  const input = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)

  for (let block = 0; block < fullBlocks; block += 1) {
    compressBlock(state, input, block * 64, schedule)
  }

  const remainder = bytes.length - fullBlocks * 64
  const finalLength = remainder < 56 ? 64 : 128
  const finalBlocks = new Uint8Array(finalLength)
  finalBlocks.set(bytes.subarray(fullBlocks * 64))
  finalBlocks[remainder] = 0x80

  // JavaScript typed arrays are bounded far below 2^64 bytes, so this computes
  // the 64-bit bit length exactly without BigInt (which keeps older Workers usable).
  const bitLengthHigh = Math.floor(bytes.length / 0x20000000) >>> 0
  const bitLengthLow = (bytes.length * 8) >>> 0
  const finalView = new DataView(finalBlocks.buffer)
  finalView.setUint32(finalLength - 8, bitLengthHigh, false)
  finalView.setUint32(finalLength - 4, bitLengthLow, false)

  for (let offset = 0; offset < finalLength; offset += 64) {
    compressBlock(state, finalView, offset, schedule)
  }

  const digest = new Uint8Array(32)
  for (let index = 0; index < state.length; index += 1) {
    digest[index * 4] = state[index] >>> 24
    digest[index * 4 + 1] = state[index] >>> 16
    digest[index * 4 + 2] = state[index] >>> 8
    digest[index * 4 + 3] = state[index]
  }
  return digest.buffer
}

/** 计算字节序列的 SHA-256 十六进制摘要（小写）。 */
export async function sha256Hex(bytes: Uint8Array): Promise<string> {
  const cryptoSubtle = subtle()
  if (!cryptoSubtle) return toHex(sha256Fallback(bytes))

  // TS 5.9 的 `Uint8Array<ArrayBufferLike>` 与 `BufferSource` 存在泛型不兼容；
  // 运行时 `Uint8Array` 本来就是合法 BufferSource，这里只做类型断言，不复制数据。
  const digest = await cryptoSubtle.digest('SHA-256', bytes as unknown as BufferSource)
  return toHex(digest)
}

/** 计算多段字节按给定顺序拼接后的 SHA-256 摘要（不重序列化 JSON）。 */
export async function sha256HexConcat(parts: Uint8Array[]): Promise<string> {
  const total = parts.reduce((sum, part) => sum + part.length, 0)
  const joined = new Uint8Array(total)
  let offset = 0
  for (const part of parts) {
    joined.set(part, offset)
    offset += part.length
  }
  return sha256Hex(joined)
}
