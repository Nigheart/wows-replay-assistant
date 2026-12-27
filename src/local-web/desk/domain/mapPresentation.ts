export interface MapPoint {
  x: number
  y: number
}

export interface MovingShellTrace {
  tail: MapPoint
  head: MapPoint
  progress: number
}

export interface TimedMapSample {
  tSeconds: number
}

export type ConsumableMapIconKind =
  | 'radar'
  | 'hydroacoustic'
  | 'speed'
  | 'smoke'
  | 'repair'
  | 'damage-control'
  | 'fighter'
  | 'spotter'
  | 'reload'
  | 'defensive-aa'
  | 'unknown'

export interface ConsumablePresentation {
  iconKind: ConsumableMapIconKind
  labelKind?: string
}

const consumablePresentations: Record<string, ConsumablePresentation> = {
  Radar: { iconKind: 'radar', labelKind: 'radar' },
  radar: { iconKind: 'radar', labelKind: 'radar' },
  HydroacousticSearch: { iconKind: 'hydroacoustic', labelKind: 'hydroacoustic_search' },
  hydroacoustic_search: { iconKind: 'hydroacoustic', labelKind: 'hydroacoustic_search' },
  SpeedBoost: { iconKind: 'speed', labelKind: 'engine_boost' },
  engine_boost: { iconKind: 'speed', labelKind: 'engine_boost' },
  Smoke: { iconKind: 'smoke', labelKind: 'smoke_generator' },
  smoke_generator: { iconKind: 'smoke', labelKind: 'smoke_generator' },
  RepairParty: { iconKind: 'repair', labelKind: 'repair_party' },
  repair_party: { iconKind: 'repair', labelKind: 'repair_party' },
  DamageControl: { iconKind: 'damage-control', labelKind: 'damage_control' },
  damage_control: { iconKind: 'damage-control', labelKind: 'damage_control' },
  CatapultFighter: { iconKind: 'fighter', labelKind: 'fighter' },
  Fighter: { iconKind: 'fighter', labelKind: 'fighter' },
  fighter: { iconKind: 'fighter', labelKind: 'fighter' },
  SpottingAircraft: { iconKind: 'spotter', labelKind: 'spotter' },
  spotter: { iconKind: 'spotter', labelKind: 'spotter' },
  MainBatteryReloadBooster: { iconKind: 'reload', labelKind: 'main_battery_reload_booster' },
  main_battery_reload_booster: { iconKind: 'reload', labelKind: 'main_battery_reload_booster' },
  DefensiveAAFire: { iconKind: 'defensive-aa', labelKind: 'defensive_aa_fire' },
  defensive_aa_fire: { iconKind: 'defensive-aa', labelKind: 'defensive_aa_fire' },
}

export function consumablePresentation(rawValue: string): ConsumablePresentation {
  const value = rawValue.trim()
  const knownValue = /^Known\(([^()]+)\)$/i.exec(value)?.[1] ?? value
  return consumablePresentations[knownValue] ?? { iconKind: 'unknown' }
}

/**
 * 消耗品类型的统一颜色（D20.S1／M3）。
 *
 * 数值沿用态势图消耗品图标既有的分类颜色，地图、本舰面板与状态历史的色带／图标
 * 共用同一份定义，避免同一类型在三处出现不同颜色。
 */
export const CONSUMABLE_ICON_COLORS: Record<ConsumableMapIconKind, string> = {
  radar: '#8fd1c6',
  hydroacoustic: '#91c6d3',
  speed: '#a8d7ba',
  smoke: '#c1cfc7',
  repair: '#d4dfd2',
  'damage-control': '#b9d1c8',
  fighter: '#a9c4db',
  spotter: '#a9c4db',
  reload: '#c4d5ce',
  'defensive-aa': '#a6cdd1',
  unknown: '#9fb3ab',
}

/** 未知类型返回中性色，不借用其它类型的颜色。 */
export function consumableIconColor(rawValue: string): string {
  return CONSUMABLE_ICON_COLORS[consumablePresentation(rawValue).iconKind]
}

/** Find the newest plane sample from the currently active period, never an older appearance. */
export function latestActivePlaneSample<T extends TimedMapSample>(
  segments: readonly (readonly T[])[],
  activeIntervals: readonly { startSeconds: number }[],
  tSeconds: number,
): T | undefined {
  if (!Number.isFinite(tSeconds) || activeIntervals.length === 0) return undefined
  const latestIntervalStart = Math.max(...activeIntervals.map((interval) => interval.startSeconds))
  if (!Number.isFinite(latestIntervalStart)) return undefined

  let latest: T | undefined
  for (const segment of segments) {
    for (const sample of segment) {
      if (!Number.isFinite(sample.tSeconds) || sample.tSeconds < latestIntervalStart || sample.tSeconds > tSeconds) continue
      if (!latest || sample.tSeconds > latest.tSeconds) latest = sample
    }
  }
  return latest
}

/** Map a verified control-point index to the label convention used upstream. */
export function capturePointLabel(objectId: string, controlPointType?: string): string | undefined {
  if (controlPointType !== 'Known(Control)') return undefined
  const match = /^capture_zone:(\d+)$/.exec(objectId)
  if (!match) return undefined

  const index = Number(match[1])
  if (!Number.isSafeInteger(index) || index < 0 || index > 25) return undefined
  return String.fromCharCode('A'.charCodeAt(0) + index)
}

/** Return the current short tracer segment along the verified salvo projection. */
export function movingShellTrace(
  origin: MapPoint,
  aim: MapPoint,
  startSeconds: number,
  endSeconds: number,
  tSeconds: number,
  maxLengthPixels = 16,
): MovingShellTrace | undefined {
  if (![origin.x, origin.y, aim.x, aim.y, startSeconds, endSeconds, tSeconds, maxLengthPixels].every(Number.isFinite)) return undefined

  const duration = endSeconds - startSeconds
  const dx = aim.x - origin.x
  const dy = aim.y - origin.y
  const distance = Math.hypot(dx, dy)
  if (duration <= 0 || distance <= 0 || maxLengthPixels <= 0) return undefined

  const progress = Math.max(0, Math.min(1, (tSeconds - startSeconds) / duration))
  if (progress <= 0) return undefined
  const head = { x: origin.x + dx * progress, y: origin.y + dy * progress }
  const segmentLength = Math.min(maxLengthPixels, distance * progress)
  const unitX = dx / distance
  const unitY = dy / distance
  const tail = { x: head.x - unitX * segmentLength, y: head.y - unitY * segmentLength }
  return { tail, head, progress }
}

/** 单发投影的终点与结束时刻：观测落弹优先，否则用该发自身名义终点。 */
export interface ShellShotTiming {
  nominalEndSeconds: number
  aim?: MapPoint
  observedImpactSeconds?: number
  observedImpactPoint?: MapPoint
  estimatedEndSeconds?: number
}

export interface ShellShotEnd {
  endSeconds: number
  point?: MapPoint
  observed: boolean
  estimated: boolean
}

/** 单发投影的终点与结束时刻：观测落弹 > 上游弹道估算 > 该发名义估算。 */
export function shellShotEnd(shot: ShellShotTiming): ShellShotEnd {
  const observed = shot.observedImpactSeconds !== undefined && Number.isFinite(shot.observedImpactSeconds)
  if (observed) {
    return {
      endSeconds: shot.observedImpactSeconds as number,
      point: shot.observedImpactPoint ?? shot.aim,
      observed: true,
      estimated: false,
    }
  }
  const estimated = shot.estimatedEndSeconds !== undefined && Number.isFinite(shot.estimatedEndSeconds)
  if (estimated) {
    return { endSeconds: shot.estimatedEndSeconds as number, point: shot.aim, observed: false, estimated: true }
  }
  return { endSeconds: shot.nominalEndSeconds, point: shot.aim, observed: false, estimated: false }
}
