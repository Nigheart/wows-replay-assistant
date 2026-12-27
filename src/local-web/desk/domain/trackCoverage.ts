/**
 * D22.M5：航迹多源覆盖与速度切片端帽的纯函数。
 *
 * 背景（`track-proposal.md` 修正版 §4）：同一艘舰同时存在 world 与 minimap 两种位置源，
 * minimap 段常只有 2 个样点（<1px），被 round 端帽描成圆点形成「珠链」；本舰速度切片在
 * 内部交界处被两侧各画一个圆头，形成弧形凸起。
 *
 * 本模块只做**保守**判定，不裁剪、不插值、不改原始样点：
 * - world 连续区间：先按同刻保留最后一条（与绘制去重一致），再按 gap>2s 或时间不回退断段；
 *   只有 ≥2 个真实样点的时间跨度才形成区间（`end > start`）。
 * - minimap 段**仅当首末真实样点完整落在同一个 world 连续区间内**才可跳过；部分重叠、
 *   无 world 覆盖、minimap-only 一律保留。
 * - 速度切片：相邻两段共享同一端点（同舰、同源、同时刻同坐标）时，该交界两侧用 butt 端帽；
 *   真实整段首末仍为 round。
 */
export const WORLD_TRACK_SOURCE = 'world_position'
export const MINIMAP_TRACK_SOURCE = 'minimap_vision'
export const TRACK_CONTIGUOUS_GAP_SECONDS = 2

export interface TimedSample {
  tSeconds: number
}

export interface TrackRunSamples {
  source: string
  samples: readonly TimedSample[]
}

export interface TimeInterval {
  start: number
  end: number
}

/** world 位置源的连续覆盖区间（按原始样本顺序；同刻保留最后一条；gap>2s／时间回退断段；≥2 个真实样点）。 */
export function worldCoverageIntervals(
  runs: readonly TrackRunSamples[],
  gapSeconds = TRACK_CONTIGUOUS_GAP_SECONDS,
): TimeInterval[] {
  const intervals: TimeInterval[] = []
  for (const run of runs) {
    if (run.source !== WORLD_TRACK_SOURCE) continue
    const samples = run.samples.filter((sample) => Number.isFinite(sample.tSeconds))
    let start: number | undefined
    let last: number | undefined
    for (let index = 0; index < samples.length; index += 1) {
      const sample = samples[index]
      // 同刻只保留最后一条（与绘制去重一致）；保留原始顺序，时间回退才能被识别。
      if (samples[index + 1]?.tSeconds === sample.tSeconds) continue
      if (start === undefined || last === undefined) {
        start = sample.tSeconds
        last = sample.tSeconds
        continue
      }
      if (sample.tSeconds <= last || sample.tSeconds - last > gapSeconds) {
        if (last > start) intervals.push({ start, end: last })
        start = sample.tSeconds
      }
      last = sample.tSeconds
    }
    if (start !== undefined && last !== undefined && last > start) intervals.push({ start, end: last })
  }
  return intervals
}

/** minimap 段是否被某个 world 连续区间完整覆盖（首末真实样点同时落在同一区间内）。 */
export function minimapFullyCovered(samples: readonly TimedSample[], intervals: readonly TimeInterval[]): boolean {
  const times = samples.map((sample) => sample.tSeconds).filter((value) => Number.isFinite(value))
  if (!times.length || !intervals.length) return false
  let first = times[0]
  let last = times[0]
  for (const time of times) {
    if (time < first) first = time
    if (time > last) last = time
  }
  return intervals.some((interval) => interval.start <= first && last <= interval.end)
}

/** 该段是否仍需绘制：world 与非 minimap 段恒真；minimap 段仅在完整覆盖时跳过。 */
export function shouldDrawTrackRun(run: TrackRunSamples, intervals: readonly TimeInterval[]): boolean {
  if (run.source !== MINIMAP_TRACK_SOURCE) return true
  return !minimapFullyCovered(run.samples, intervals)
}

export interface SlicePoint {
  tSeconds: number
  x: number
  y: number
}

export interface SliceRun {
  objectId: string
  source: string
  points: readonly SlicePoint[]
}

export interface SliceFlags {
  capStartRound: boolean
  capEndRound: boolean
  speedSlice: boolean
}

/**
 * 标记相邻且共享同一端点的绘制段：交界两侧端帽改为 butt，并标记为速度切片。
 * 共享端点只可能来自速度档切换（真实观测缺口／时间回退会 flush 到新起点，不共享端点）。
 */
export function sliceBoundaryFlags(runs: readonly SliceRun[]): SliceFlags[] {
  const flags: SliceFlags[] = runs.map(() => ({ capStartRound: true, capEndRound: true, speedSlice: false }))
  for (let index = 1; index < runs.length; index += 1) {
    const previous = runs[index - 1]
    const current = runs[index]
    if (previous.objectId !== current.objectId || previous.source !== current.source) continue
    const previousEnd = previous.points[previous.points.length - 1]
    const currentStart = current.points[0]
    if (!previousEnd || !currentStart) continue
    if (
      previousEnd.tSeconds === currentStart.tSeconds
      && previousEnd.x === currentStart.x
      && previousEnd.y === currentStart.y
    ) {
      flags[index - 1].capEndRound = false
      flags[index].capStartRound = false
      flags[index - 1].speedSlice = true
      flags[index].speedSlice = true
    }
  }
  return flags
}
