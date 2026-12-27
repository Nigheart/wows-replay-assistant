/**
 * 原始字节级 JSON 扫描（D26 TP11 本地包合同）。
 *
 * 为什么不能只 `JSON.parse`：`JSON.parse` 会让同名键的后值覆盖前值，
 * 于是"重复键里藏着敏感字段"或"重复键掩盖真实结构"都会被静默吞掉。
 * 本模块在解析前对原始 UTF-8 字节做一遍结构扫描，输出：
 * - `duplicateKey`：同一对象内的重复键（**解码后键名精确区分大小写**，与后端 serde 一致）；
 * - `sensitiveKey`：命中禁止键表的键（键名**大小写归一化**后精确匹配，与后端 `sensitive_key` 一致）；
 * - `maxDepth`／`trailingData`／`topLevel`／`rootKeys`：深度、尾随数据、顶层类型与顶层键集合；
 * - `rootValues`：顶层每个键的轻量值信息（数组长度、字符串值等），供合同层做"空壳拒绝"与
 *   `schema_version` 值校验——**不构造对象**，因此 128 MiB 级 chunk 也不会被解析成 Value。
 *
 * 大小写语义刻意分开：`Foo` 与 `foo` 是两个合法键，不得判为重复；
 * 而 `DB_ID` 与 `db_id` 都必须命中敏感键表。
 */

import { corrupt, invalid } from './errors'

/** 包内不得出现的服务端内部／私密键（与后端 `FORBIDDEN_DATASET_KEYS` 同源，精确键名）。 */
export const FORBIDDEN_DATASET_KEYS: readonly string[] = [
  'db_id',
  'chat',
  'chat_message',
  'chat_messages',
  'scope_id',
  'owner',
  'owner_id',
  'account',
  'account_id',
  'principal',
  'principal_id',
  'passcode',
  'passcode_id',
  'secret',
  'api_key',
  'apikey',
  'session',
  'session_id',
  'cookie',
  'authorization',
  'access_token',
  'refresh_token',
]

const FORBIDDEN_SET = new Set(FORBIDDEN_DATASET_KEYS)

export type RootValueInfo =
  | { kind: 'array'; length: number }
  | { kind: 'string'; value: string }
  | { kind: 'object' }
  | { kind: 'number' }
  | { kind: 'boolean' }
  | { kind: 'null' }

export interface JsonScanOptions {
  maxDepth: number
  /** 诊断定位段名，例如 `package`、`dataset.chunk`。 */
  section: string
  /** 是否收集顶层键与顶层值信息（chunk 的必需键、空壳与版本检查用）。 */
  collectRootKeys?: boolean
}

export interface JsonScanResult {
  duplicateKey?: string
  sensitiveKey?: string
  maxDepth: number
  trailingData: boolean
  topLevel: 'object' | 'array' | 'other'
  rootKeys: string[]
  /** 顶层键 → 轻量值信息；未开启 `collectRootKeys` 时为空。 */
  rootValues: Map<string, RootValueInfo>
}

const QUOTE = 0x22
const BACKSLASH = 0x5c
const COLON = 0x3a
const COMMA = 0x2c
const OPEN_OBJECT = 0x7b
const CLOSE_OBJECT = 0x7d
const OPEN_ARRAY = 0x5b
const CLOSE_ARRAY = 0x5d

const decoder = new TextDecoder('utf-8', { fatal: true })

class JsonScanner {
  private index = 0
  private depth = 0
  private duplicateKey: string | undefined
  private sensitiveKey: string | undefined
  private readonly rootKeys: string[] = []
  private readonly rootValues = new Map<string, RootValueInfo>()

  constructor(
    private readonly bytes: Uint8Array,
    private readonly options: JsonScanOptions,
  ) {}

  scan(): JsonScanResult {
    this.skipWhitespace()
    if (this.index >= this.bytes.length) throw corrupt(this.options.section, 'JSON 内容为空')
    let topLevel: 'object' | 'array' | 'other' = 'other'
    const first = this.bytes[this.index]
    if (first === OPEN_OBJECT) {
      topLevel = 'object'
      this.scanObject(true)
    } else if (first === OPEN_ARRAY) {
      topLevel = 'array'
      this.scanArray()
    } else {
      this.scanValue()
    }
    this.skipWhitespace()
    return {
      duplicateKey: this.duplicateKey,
      sensitiveKey: this.sensitiveKey,
      maxDepth: this.depth,
      trailingData: this.index < this.bytes.length,
      topLevel,
      rootKeys: this.rootKeys,
      rootValues: this.rootValues,
    }
  }

  private fail(detail: string): never {
    throw corrupt(this.options.section, detail)
  }

  private skipWhitespace(): void {
    while (this.index < this.bytes.length) {
      const byte = this.bytes[this.index]
      if (byte === 0x20 || byte === 0x09 || byte === 0x0a || byte === 0x0d) {
        this.index += 1
        continue
      }
      break
    }
  }

  private enter(): void {
    this.depth += 1
    if (this.depth > this.options.maxDepth) {
      throw invalid(this.options.section, 'JSON 嵌套深度超过上限')
    }
  }

  private scanObject(isRoot: boolean): void {
    this.enter()
    const seen = new Set<string>()
    this.index += 1
    this.skipWhitespace()
    if (this.bytes[this.index] === CLOSE_OBJECT) {
      this.index += 1
      this.depth -= 1
      return
    }
    for (;;) {
      this.skipWhitespace()
      if (this.bytes[this.index] !== QUOTE) this.fail('对象键必须是字符串')
      const key = this.readString()
      if (this.duplicateKey === undefined && seen.has(key)) this.duplicateKey = key
      seen.add(key)
      if (this.sensitiveKey === undefined && FORBIDDEN_SET.has(key.toLowerCase())) {
        this.sensitiveKey = key
      }
      const collecting = isRoot && this.options.collectRootKeys === true
      if (collecting) this.rootKeys.push(key)
      this.skipWhitespace()
      if (this.bytes[this.index] !== COLON) this.fail('对象键后缺少冒号')
      this.index += 1
      this.skipWhitespace()
      const info = this.scanValue()
      if (collecting) this.rootValues.set(key, info)
      this.skipWhitespace()
      const next = this.bytes[this.index]
      if (next === COMMA) {
        this.index += 1
        continue
      }
      if (next === CLOSE_OBJECT) {
        this.index += 1
        this.depth -= 1
        return
      }
      this.fail('对象成员之间缺少逗号或右花括号')
    }
  }

  /** 返回数组元素个数（供顶层数组长度检查）。 */
  private scanArray(): number {
    this.enter()
    this.index += 1
    this.skipWhitespace()
    let length = 0
    if (this.bytes[this.index] === CLOSE_ARRAY) {
      this.index += 1
      this.depth -= 1
      return 0
    }
    for (;;) {
      this.skipWhitespace()
      this.scanValue()
      length += 1
      this.skipWhitespace()
      const next = this.bytes[this.index]
      if (next === COMMA) {
        this.index += 1
        continue
      }
      if (next === CLOSE_ARRAY) {
        this.index += 1
        this.depth -= 1
        return length
      }
      this.fail('数组元素之间缺少逗号或右方括号')
    }
  }

  private scanValue(): RootValueInfo {
    const byte = this.index < this.bytes.length ? this.bytes[this.index] : -1
    if (byte < 0) this.fail('JSON 值被截断')
    if (byte === OPEN_OBJECT) {
      this.scanObject(false)
      return { kind: 'object' }
    }
    if (byte === OPEN_ARRAY) {
      return { kind: 'array', length: this.scanArray() }
    }
    if (byte === QUOTE) {
      return { kind: 'string', value: this.readString() }
    }
    if (byte === 0x74 || byte === 0x66) {
      this.readLiteral()
      return { kind: 'boolean' }
    }
    if (byte === 0x6e) {
      this.readLiteral()
      return { kind: 'null' }
    }
    if (byte === 0x2d || (byte >= 0x30 && byte <= 0x39)) {
      this.readNumber()
      return { kind: 'number' }
    }
    this.fail('JSON 值不是合法的对象、数组、字符串、数字或字面量')
  }

  private readLiteral(): void {
    for (const literal of ['true', 'false', 'null']) {
      const end = this.index + literal.length
      if (end > this.bytes.length) continue
      let matches = true
      for (let offset = 0; offset < literal.length; offset += 1) {
        if (this.bytes[this.index + offset] !== literal.charCodeAt(offset)) {
          matches = false
          break
        }
      }
      if (matches) {
        this.index = end
        return
      }
    }
    this.fail('JSON 字面量不合法')
  }

  private readNumber(): void {
    const start = this.index
    if (this.bytes[this.index] === 0x2d) this.index += 1
    let digits = 0
    while (this.index < this.bytes.length && this.bytes[this.index] >= 0x30 && this.bytes[this.index] <= 0x39) {
      this.index += 1
      digits += 1
    }
    if (digits === 0) this.fail('JSON 数字缺少整数部分')
    if (this.bytes[this.index] === 0x2e) {
      this.index += 1
      let fraction = 0
      while (this.index < this.bytes.length && this.bytes[this.index] >= 0x30 && this.bytes[this.index] <= 0x39) {
        this.index += 1
        fraction += 1
      }
      if (fraction === 0) this.fail('JSON 数字缺少小数部分')
    }
    const exponent = this.bytes[this.index]
    if (exponent === 0x65 || exponent === 0x45) {
      this.index += 1
      const sign = this.bytes[this.index]
      if (sign === 0x2b || sign === 0x2d) this.index += 1
      let exponentDigits = 0
      while (this.index < this.bytes.length && this.bytes[this.index] >= 0x30 && this.bytes[this.index] <= 0x39) {
        this.index += 1
        exponentDigits += 1
      }
      if (exponentDigits === 0) this.fail('JSON 数字指数部分不合法')
    }
    if (this.index === start) this.fail('JSON 数字不合法')
  }

  /** 读取字符串（值或键），返回解码后的内容；指针停在闭合引号之后。 */
  private readString(): string {
    this.index += 1
    const contentStart = this.index
    let hasEscape = false
    while (this.index < this.bytes.length) {
      const byte = this.bytes[this.index]
      if (byte === BACKSLASH) {
        hasEscape = true
        this.index += 2
        continue
      }
      if (byte === QUOTE) break
      if (byte < 0x20) this.fail('JSON 字符串含未转义控制字符')
      this.index += 1
    }
    if (this.index >= this.bytes.length) this.fail('JSON 字符串缺少闭合引号')
    const contentEnd = this.index
    this.index += 1
    if (!hasEscape) {
      try {
        return decoder.decode(this.bytes.subarray(contentStart, contentEnd))
      } catch {
        this.fail('JSON 字符串不是合法 UTF-8')
      }
    }
    return this.decodeEscaped(contentStart, contentEnd)
  }

  /** 含转义的字符串：按 JSON 规则解码（含 `\uXXXX` 与代理对）。 */
  private decodeEscaped(contentStart: number, contentEnd: number): string {
    let output = ''
    let pendingStart = -1
    const flush = (end: number): void => {
      if (pendingStart < 0) return
      try {
        output += decoder.decode(this.bytes.subarray(pendingStart, end))
      } catch {
        this.fail('JSON 字符串不是合法 UTF-8')
      }
      pendingStart = -1
    }
    let index = contentStart
    while (index < contentEnd) {
      const byte = this.bytes[index]
      if (byte !== BACKSLASH) {
        if (pendingStart < 0) pendingStart = index
        index += 1
        continue
      }
      flush(index)
      index += 1
      const escape = this.bytes[index]
      index += 1
      switch (escape) {
        case QUOTE: output += '"'; break
        case BACKSLASH: output += '\\'; break
        case 0x2f: output += '/'; break
        case 0x62: output += '\b'; break
        case 0x66: output += '\f'; break
        case 0x6e: output += '\n'; break
        case 0x72: output += '\r'; break
        case 0x74: output += '\t'; break
        case 0x75: {
          const code = this.readHex4(index)
          index += 4
          output += String.fromCharCode(code)
          break
        }
        default:
          this.fail('JSON 字符串含非法转义序列')
      }
    }
    flush(contentEnd)
    return output
  }

  private readHex4(index: number): number {
    if (index + 4 > this.bytes.length) this.fail('JSON 转义序列被截断')
    let value = 0
    for (let offset = 0; offset < 4; offset += 1) {
      const byte = this.bytes[index + offset]
      const digit =
        byte >= 0x30 && byte <= 0x39 ? byte - 0x30
          : byte >= 0x61 && byte <= 0x66 ? byte - 0x61 + 10
            : byte >= 0x41 && byte <= 0x46 ? byte - 0x41 + 10
              : -1
      if (digit < 0) this.fail('JSON 转义序列不是十六进制')
      value = (value << 4) | digit
    }
    return value
  }
}

/** 扫描原始 JSON 字节，返回重复键／敏感键／深度／尾随／顶层键与顶层值信息。 */
export function scanJsonKeys(bytes: Uint8Array, options: JsonScanOptions): JsonScanResult {
  return new JsonScanner(bytes, options).scan()
}
