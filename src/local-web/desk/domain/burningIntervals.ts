import type { BurningFlagsSample } from './types'
import { formatReplayTime } from './history'
import { burningSectionCount } from './deskPresentation'

export type BurningKind = 'fire' | 'flood'

export interface BurningInterval {
  key: string
  kind: BurningKind
  start: number
  end: number
  count: number
  color: string
  source: string
  unknownBits: number
  title: string
}

/**
 * 按样本有效窗生成起火／进水数量区间。
 * 缺少 validUntil 时只保留观测时刻，不向下一样本或回放末尾推断；有效窗之间的空档也不连接。
 */
export function buildBurningIntervals(
  kind: BurningKind,
  samples: readonly BurningFlagsSample[] | undefined,
  timeEnd: number,
): BurningInterval[] {
  const sorted = (samples ?? [])
    .filter((sample) => Number.isFinite(sample.tSeconds))
    .slice()
    .sort((left, right) => left.tSeconds - right.tSeconds)
  const color = kind === 'fire' ? '#d1765e' : '#68a3c9'
  const intervals: BurningInterval[] = []

  for (let index = 0; index < sorted.length; index += 1) {
    const sample = sorted[index]
    if (sample.tSeconds > timeEnd) continue
    if (sample.validUntilSeconds !== undefined && sample.validUntilSeconds < sample.tSeconds) continue

    const mask = kind === 'fire' ? sample.fireSections : sample.floodSections
    const count = burningSectionCount(mask)
    if (count === undefined || count === 0) continue

    const next = sorted[index + 1]
    const validityEnd = sample.validUntilSeconds ?? sample.tSeconds
    const end = Math.max(sample.tSeconds, Math.min(validityEnd, next?.tSeconds ?? timeEnd, timeEnd))
    const unknownBits = sample.rawFlags & 0xfc00
    const previous = intervals[intervals.length - 1]
    const contiguous = previous !== undefined && Math.abs(sample.tSeconds - previous.end) < 1e-6

    if (
      contiguous
      && previous.count === count
      && previous.source === sample.source
      && previous.unknownBits === unknownBits
    ) {
      previous.end = Math.max(previous.end, end)
      previous.title = intervalTitle(kind, previous.count, previous.start, previous.end, previous.source, previous.unknownBits)
      continue
    }

    intervals.push({
      key: `${kind}-${sample.tSeconds}-${index}`,
      kind,
      start: sample.tSeconds,
      end,
      count,
      color,
      source: sample.source,
      unknownBits,
      title: intervalTitle(kind, count, sample.tSeconds, end, sample.source, unknownBits),
    })
  }

  return intervals
}

function intervalTitle(
  kind: BurningKind,
  count: number,
  start: number,
  end: number,
  _source: string,
  _unknownBits: number,
): string {
  const label = kind === 'fire' ? '起火' : '进水'
  // D35：悬停只保留时间与数量；内部来源标记与未定义位掩码不再显示。
  return `${label} ×${count}：${formatReplayTime(start)} 至 ${formatReplayTime(end)}`
}
