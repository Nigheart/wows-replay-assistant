import type {
  BattleEvent,
  BurningFlagsSample,
  BurningFlagsSummary,
  CaptureZone,
  CaptureZoneAtTime,
  ConsumableActivation,
  DetectionAtTime,
  DetectionSample,
  ObservationMark,
  PositionAtTime,
  QuerySnapshot,
  LiveRibbonCount,
  HeadingSample,
  ReplayDataset,
  PlaneTrack,
  ActiveRadar,
  ScoreSample,
  ShipHistory,
  SmokeAtTime,
  SmokeInterval,
  ShellSalvo,
  TorpedoTrack,
  TrackSample,
  TrackSegment,
  ValueSample,
} from './types'
import { strings } from '../strings'
import { isPlaybackDiagnosticsEnabled, recordSnapshotQuery } from './playbackDiagnostics'

interface IndexedShipHistory {
  observations: ObservationMark[]
  tracks: TrackSegment[]
  trackPrefixMaxEnds: number[]
  positionSamples: TrackSample[]
  deathSeconds?: number
  hpSamples: ValueSample[]
  maxHpSamples: ValueSample[]
  staticMaxHp?: ValueSample
  speedRawSamples: ValueSample[]
  headingSamples: Array<HeadingSample & { tSeconds: number }>
  burningFlagsSamples: BurningFlagsSample[]
  detectionByScope: Map<string, DetectionSample[]>
  radarIntervals: StartedIndex<ShipHistory['radarIntervals'][number]>
}

interface HistoryIndex {
  ships: Map<string, IndexedShipHistory>
  shipObjectIds: string[]
  events: BattleEvent[]
  eventPrefixes: Map<number, BattleEvent[]>
  scoresByTeam: Map<number, ScoreSample[]>
  scoreSnapshots: Map<string, QuerySnapshot['scores']>
  selfEnemyDamageSamples: ValueSample[]
  selfRibbonCountsByKey: Map<string, Array<{ tSeconds: number; value: LiveRibbonCount }>>
  smokeIntervals: StartedIndex<SmokeInterval>
  consumables: StartedIndex<ConsumableActivation>
  consumablesByObject: Map<string, StartedIndex<ConsumableActivation>>
  captureZones: CaptureZone[]
  shellSalvos: StartedIndex<ShellSalvo>
  torpedoes: StartedIndex<TorpedoTrack>
  planes: Array<{
    track: PlaneTrack
    activeIntervals: StartedIndex<PlaneTrack['activeIntervals'][number]>
  }>
}

interface StartedIndex<T> {
  items: T[]
  prefixMaxEndSeconds: number[]
}

export interface SnapshotQueryOptions {
  /**
   * Current UI layer selection. Omitted keys retain the complete legacy snapshot.
   * Disabled map-only layers are omitted from the returned active arrays.
   */
  layers?: Partial<Record<'smoke' | 'consumables' | 'shellSalvos' | 'torpedoes' | 'planes', boolean>>
  /** Keep this ship's consumables in the snapshot when the map consumables layer is off. */
  ownObjectId?: string
}

const historyIndexes = new WeakMap<ReplayDataset, HistoryIndex>()

/**
 * 与 `wbr-core` 的 `POSITION_INTERPOLATION_MAX_GAP_S`（`dataset.rs:243`）保持一致：
 * 两侧真实世界坐标样本间隔超过该值就不插值。改动必须两侧同步。
 */
const POSITION_INTERPOLATION_MAX_GAP_S = 2

function upperBound<T extends { tSeconds: number }>(samples: readonly T[], tSeconds: number): number {
  let low = 0
  let high = samples.length
  while (low < high) {
    const mid = low + Math.floor((high - low) / 2)
    if (samples[mid].tSeconds <= tSeconds) low = mid + 1
    else high = mid
  }
  return low
}

function upperBoundByStart<T extends { startSeconds: number }>(segments: readonly T[], tSeconds: number): number {
  let low = 0
  let high = segments.length
  while (low < high) {
    const mid = low + Math.floor((high - low) / 2)
    if (segments[mid].startSeconds <= tSeconds) low = mid + 1
    else high = mid
  }
  return low
}

function sortedByTime<T extends { tSeconds: number }>(items: readonly T[]): T[] {
  return [...items].sort((a, b) => a.tSeconds - b.tSeconds)
}

function headingSourcePriority(source: string): number {
  switch (source) {
    case 'position_packet':
    case 'player_orientation': return 4
    case 'world_transform': return 3
    case 'entity_create': return 2
    case 'minimap_update': return 1
    default: return 0
  }
}

function sortedHeadingSamples(samples: readonly (HeadingSample & { tSeconds: number })[]): Array<HeadingSample & { tSeconds: number }> {
  return samples
    .filter((sample) => Number.isFinite(sample.observedAtSeconds) && Number.isFinite(sample.value))
    .sort((a, b) => a.observedAtSeconds - b.observedAtSeconds
      || headingSourcePriority(a.source) - headingSourcePriority(b.source))
}

function latestHeadingAtOrBefore(
  samples: readonly (HeadingSample & { tSeconds: number })[],
  tSeconds: number,
): (HeadingSample & { tSeconds: number }) | undefined {
  let low = 0
  let high = samples.length
  while (low < high) {
    const mid = low + Math.floor((high - low) / 2)
    if (samples[mid].observedAtSeconds <= tSeconds) low = mid + 1
    else high = mid
  }
  return samples[low - 1]
}

function sortedByStart<T extends { startSeconds: number }>(items: readonly T[]): T[] {
  return [...items].sort((a, b) => a.startSeconds - b.startSeconds)
}

function indexStartedItems<T>(
  items: readonly T[],
  startSeconds: (item: T) => number,
  endSeconds: (item: T) => number,
): StartedIndex<T> {
  const sortedItems = [...items].sort((a, b) => startSeconds(a) - startSeconds(b))
  let prefixMaxEndSeconds = Number.NEGATIVE_INFINITY
  return {
    items: sortedItems,
    prefixMaxEndSeconds: sortedItems.map((item) => {
      prefixMaxEndSeconds = Math.max(prefixMaxEndSeconds, endSeconds(item))
      return prefixMaxEndSeconds
    }),
  }
}

function activeStartedBy<T>(
  index: StartedIndex<T>,
  tSeconds: number,
  startSeconds: (item: T) => number,
  endSeconds: (item: T) => number,
): T[] {
  let low = 0
  let high = index.items.length
  while (low < high) {
    const mid = low + Math.floor((high - low) / 2)
    if (startSeconds(index.items[mid]) <= tSeconds) low = mid + 1
    else high = mid
  }
  const lastStarted = low - 1
  const active: T[] = []
  for (let itemIndex = lastStarted; itemIndex >= 0; itemIndex--) {
    // Sorted by start time, so the prefix maximum can skip all older intervals
    // once none of them can still be active.
    if (index.prefixMaxEndSeconds[itemIndex] <= tSeconds) break
    const item = index.items[itemIndex]
    if (endSeconds(item) > tSeconds) active.push(item)
  }
  active.reverse()
  return active
}

function detectionsByScope(items: readonly DetectionSample[]): Map<string, DetectionSample[]> {
  const groups = new Map<string, DetectionSample[]>()
  for (const item of items) {
    const group = groups.get(item.scope) ?? []
    group.push(item)
    groups.set(item.scope, group)
  }
  for (const [scope, group] of groups) groups.set(scope, sortedByTime(group))
  return groups
}

function latestAtOrBefore<T extends { tSeconds: number }>(samples: readonly T[], tSeconds: number): T | undefined {
  return samples[upperBound(samples, tSeconds) - 1]
}

function prefixAtOrBefore<T extends { tSeconds: number }>(samples: readonly T[], tSeconds: number): T[] {
  return samples.slice(0, upperBound(samples, tSeconds))
}

function compareEvents(a: BattleEvent, b: BattleEvent): number {
  return a.tSeconds - b.tSeconds || a.stableOrder - b.stableOrder
}

function buildHistoryIndex(dataset: ReplayDataset): HistoryIndex {
  const events = [...dataset.events].sort(compareEvents)
  const deathSecondsByObject = new Map<string, number>()
  for (const event of events) {
    if (event.kind !== 'ship_destroyed' || !event.targetObjectId) continue
    const previous = deathSecondsByObject.get(event.targetObjectId)
    if (previous === undefined || event.tSeconds < previous) deathSecondsByObject.set(event.targetObjectId, event.tSeconds)
  }

  const ships = new Map<string, IndexedShipHistory>()
  const shipObjectIds: string[] = []
  for (const ship of dataset.ships) {
    shipObjectIds.push(ship.roster.objectId)
    const tracks = sortedByStart(ship.tracks.map((segment) => ({
      ...segment,
      samples: sortedByTime(segment.samples),
    })))
    const positionSamples = tracks.flatMap((segment) => segment.samples).sort((a, b) => a.tSeconds - b.tSeconds)
    const trackDeathSeconds = tracks
      .filter((segment) => segment.endReason === 'death')
      .reduce<number | undefined>((latest, segment) => latest === undefined ? segment.endSeconds : Math.min(latest, segment.endSeconds), undefined)
    const observedDeathSeconds = ship.observations
      .filter((mark) => mark.kind === 'dead')
      .reduce<number | undefined>((earliest, mark) => earliest === undefined ? mark.tSeconds : Math.min(earliest, mark.tSeconds), undefined)
    const eventDeathSeconds = deathSecondsByObject.get(ship.roster.objectId)
    const deathBoundaries = [trackDeathSeconds, observedDeathSeconds, eventDeathSeconds].filter((value): value is number => value !== undefined)
    const deathSeconds = deathBoundaries.length ? Math.min(...deathBoundaries) : undefined
    let prefixMaxEnd = Number.NEGATIVE_INFINITY
    const trackPrefixMaxEnds = tracks.map((segment) => {
      prefixMaxEnd = Math.max(prefixMaxEnd, segment.endSeconds)
      return prefixMaxEnd
    })

    ships.set(ship.roster.objectId, {
      observations: sortedByTime(ship.observations),
      tracks,
      trackPrefixMaxEnds,
      positionSamples,
      deathSeconds,
      hpSamples: sortedByTime(ship.hpSamples),
      maxHpSamples: sortedByTime(ship.maxHpSamples),
      staticMaxHp: ship.roster.maxHp !== undefined
        && Number.isFinite(ship.roster.maxHp)
        && ship.roster.maxHp > 0
        && ship.roster.maxHpSource !== undefined
        && ship.roster.maxHpObservedAtSeconds !== undefined
        && Number.isFinite(ship.roster.maxHpObservedAtSeconds)
        ? {
          tSeconds: ship.roster.maxHpObservedAtSeconds,
          value: ship.roster.maxHp,
          source: ship.roster.maxHpSource,
        }
        : undefined,
      speedRawSamples: sortedByTime(ship.speedRawSamples),
      headingSamples: sortedHeadingSamples(ship.headingSamples ?? []),
      burningFlagsSamples: sortedByTime(ship.burningFlagsSamples ?? []),
      detectionByScope: detectionsByScope(ship.detectionSamples),
      radarIntervals: indexStartedItems(
        ship.radarIntervals,
        (interval) => interval.startSeconds,
        (interval) => interval.effectiveEndSeconds ?? interval.nominalEndSeconds,
      ),
    })
  }

  const scoresByTeam = new Map<number, ScoreSample[]>()
  for (const sample of dataset.scoreSamples) {
    const samples = scoresByTeam.get(sample.teamIndex) ?? []
    samples.push(sample)
    scoresByTeam.set(sample.teamIndex, samples)
  }
  for (const [team, samples] of scoresByTeam) scoresByTeam.set(team, sortedByTime(samples))

  const selfEnemyDamageSamples = sortedByTime(dataset.selfEnemyDamageSamples ?? [])
  const selfRibbonCountsByKey = new Map<string, Array<{ tSeconds: number; value: LiveRibbonCount }>>()
  const ribbonTotals = new Map<string, number>()
  for (const event of sortedByTime(dataset.selfRibbonEvents ?? [])) {
    const count = (ribbonTotals.get(event.ribbonKey) ?? 0) + event.count
    ribbonTotals.set(event.ribbonKey, count)
    const samples = selfRibbonCountsByKey.get(event.ribbonKey) ?? []
    samples.push({
      tSeconds: event.tSeconds,
      value: { ribbonKey: event.ribbonKey, count, lastObservedSeconds: event.tSeconds, source: event.source },
    })
    selfRibbonCountsByKey.set(event.ribbonKey, samples)
  }

  const smokeItems = [...dataset.smokeIntervals]
    .map((smoke) => ({
      ...smoke,
      centerSamples: sortedByTime(smoke.centerSamples),
      geometrySamples: sortedByTime(smoke.geometrySamples),
    }))
    .sort((a, b) => a.observedStartSeconds - b.observedStartSeconds)

  const captureZones = dataset.captureZones.map((zone) => ({ ...zone, states: sortedByTime(zone.states) }))
  const consumablesByObject = new Map<string, ConsumableActivation[]>()
  for (const item of dataset.consumables) {
    const items = consumablesByObject.get(item.objectId) ?? []
    items.push(item)
    consumablesByObject.set(item.objectId, items)
  }
  const consumables = indexStartedItems(
    dataset.consumables,
    (item) => item.startSeconds,
    (item) => item.effectiveEndSeconds ?? item.nominalEndSeconds,
  )
  const consumableIndexesByObject = new Map<string, StartedIndex<ConsumableActivation>>()
  for (const [objectId, items] of consumablesByObject) {
    consumableIndexesByObject.set(objectId, indexStartedItems(
      items,
      (item) => item.startSeconds,
      (item) => item.effectiveEndSeconds ?? item.nominalEndSeconds,
    ))
  }
  const shellSalvos = indexStartedItems(
    dataset.shellSalvos,
    (item) => item.startSeconds,
    (item) => item.effectiveEndSeconds ?? item.nominalEndSeconds,
  )
  const torpedoes = indexStartedItems(
    dataset.torpedoes.map((torpedo) => ({ ...torpedo, samples: sortedByTime(torpedo.samples) })),
    (item) => item.startSeconds,
    (item) => item.endSeconds ?? Number.POSITIVE_INFINITY,
  )
  const planes = dataset.planes.map((plane) => {
    const track: PlaneTrack = {
      ...plane,
      activeIntervals: [...plane.activeIntervals].sort((a, b) => a.startSeconds - b.startSeconds),
      segments: plane.segments.map(sortedByTime),
    }
    return {
      track,
      activeIntervals: indexStartedItems(
        track.activeIntervals,
        (interval) => interval.startSeconds,
        (interval) => interval.endSeconds ?? Number.POSITIVE_INFINITY,
      ),
    }
  })

  return {
    ships,
    shipObjectIds,
    events,
    eventPrefixes: new Map([[0, []]]),
    scoresByTeam,
    scoreSnapshots: new Map([['', []]]),
    selfEnemyDamageSamples,
    selfRibbonCountsByKey,
    smokeIntervals: indexStartedItems(
      smokeItems,
      (smoke) => smoke.observedStartSeconds,
      (smoke) => smoke.observedEndSeconds ?? Number.POSITIVE_INFINITY,
    ),
    consumables,
    consumablesByObject: consumableIndexesByObject,
    captureZones,
    shellSalvos,
    torpedoes,
    planes,
  }
}

function historyIndex(dataset: ReplayDataset): HistoryIndex {
  const cached = historyIndexes.get(dataset)
  if (cached) return cached
  const index = buildHistoryIndex(dataset)
  historyIndexes.set(dataset, index)
  return index
}

function occurredEvents(index: HistoryIndex, tSeconds: number): BattleEvent[] {
  const count = upperBound(index.events, tSeconds)
  const cached = index.eventPrefixes.get(count)
  if (cached) return cached
  const prefix = index.events.slice(0, count)
  index.eventPrefixes.set(count, prefix)
  return prefix
}

function atSample(sample: TrackSample): PositionAtTime {
  return {
    state: sample.position.source === 'world_m' ? 'observed' : 'minimap_visible',
    position: sample.position,
    source: sample.position.source,
    lastObservedSeconds: sample.tSeconds,
  }
}

/**
 * 段内取值结束时给出的降级原因；映射口径与 `wbr-core` 的 `sample_position_in_segment` 一致
 * （段未结束即落在观测缺口内 → `observation_gap`；否则取段自身的结束原因）。
 */
function segmentFallbackReason(segment: TrackSegment, tSeconds: number): string | undefined {
  if (tSeconds < segment.endSeconds) return 'observation_gap'
  switch (segment.endReason) {
    case 'entity_leave':
      return 'entity_leave'
    case 'observation_gap':
      return 'observation_gap'
    case 'death':
      return 'ship_destroyed'
    case 'recorded_end':
      return 'recorded_end'
    default:
      return undefined
  }
}

function positionWithinSegment(segment: TrackSegment, tSeconds: number): PositionAtTime | undefined {
  if (segment.startSeconds > tSeconds || segment.endSeconds < tSeconds) return undefined
  if (segment.endReason === 'death' && tSeconds >= segment.endSeconds) return undefined

  const nextIndex = upperBound(segment.samples, tSeconds)
  const previous = segment.samples[nextIndex - 1]
  if (!previous) return undefined
  if (previous.tSeconds === tSeconds) return atSample(previous)
  const next = segment.samples[nextIndex]
  // 与 core 对齐：仅当同一段内两侧样本都是世界坐标、且间隔不超过上限时才插值。
  // 小地图 11-bit 是量化坐标，一律退回左样本，绝不按量化值外推或平滑。
  if (next && previous.position.source === 'world_m' && next.position.source === 'world_m') {
    const width = next.tSeconds - previous.tSeconds
    if (width > 0 && width <= POSITION_INTERPOLATION_MAX_GAP_S) {
      const ratio = (tSeconds - previous.tSeconds) / width
      return {
        state: 'interpolated',
        position: {
          x: previous.position.x + (next.position.x - previous.position.x) * ratio,
          y: previous.position.y + (next.position.y - previous.position.y) * ratio,
          source: 'world_m',
        },
        source: 'world_m',
        lastObservedSeconds: previous.tSeconds,
      }
    }
  }
  // 小地图坐标是量化采样，不能插值；但 segment 尚未结束时，采样间隔不代表失去观测。
  // 保持最近一次坐标，并保留它真实到达的时刻。越过 segment.endSeconds 后由 positionAt
  // 降级为 last_known，避免把采样频率误当作可见性边界。
  if (previous.position.source === 'minimap_11bit') {
    return {
      state: 'minimap_visible',
      position: previous.position,
      source: previous.position.source,
      lastObservedSeconds: previous.tSeconds,
    }
  }
  // 落在观测缺口内或间隔过大：只回退到最后一次真实观测，并带上降级原因。
  return {
    state: 'last_known',
    position: previous.position,
    source: previous.position.source,
    lastObservedSeconds: previous.tSeconds,
    reason: segmentFallbackReason(segment, tSeconds),
  }
}

function positionAt(ship: IndexedShipHistory, tSeconds: number): PositionAtTime {
  const lastMark = latestAtOrBefore(ship.observations, tSeconds)
  if (lastMark?.kind === 'dead') {
    return { state: 'dead', lastObservedSeconds: lastMark.lastObservedSeconds, reason: lastMark.reason }
  }

  if (ship.deathSeconds !== undefined && ship.deathSeconds <= tSeconds) {
    return { state: 'dead', lastObservedSeconds: lastMark?.lastObservedSeconds, reason: lastMark?.reason }
  }

  const startedCount = upperBoundByStart(ship.tracks, tSeconds)
  let activePosition: PositionAtTime | undefined
  for (let index = startedCount - 1; index >= 0; index--) {
    if (ship.trackPrefixMaxEnds[index] < tSeconds) break
    const segment = ship.tracks[index]
    if (segment.endSeconds < tSeconds) continue
    const candidate = positionWithinSegment(segment, tSeconds)
    if (!candidate) continue
    // 并行来源覆盖时优先使用世界坐标；同来源则保留开始较晚的活动段。
    if (!activePosition || (activePosition.source !== 'world_m' && candidate.source === 'world_m')) activePosition = candidate
  }

  if (activePosition) return activePosition

  const lastSample = latestAtOrBefore(ship.positionSamples, tSeconds)
  const markPosition = lastMark?.position
  if (markPosition || lastSample) {
    const position = markPosition ?? lastSample?.position
    const lastObservedSeconds = lastMark?.lastObservedSeconds ?? lastSample?.tSeconds
    if (!position) return { state: 'unknown', reason: lastMark?.reason }
    return {
      state: 'last_known',
      position,
      source: position.source,
      lastObservedSeconds,
      reason: lastMark?.reason,
    }
  }

  if (lastMark?.kind === 'never_observed') return { state: 'never_observed', reason: lastMark.reason }
  if (lastMark?.kind === 'unknown') return { state: 'unknown', reason: lastMark.reason }
  if (!lastMark) return { state: 'never_observed' }
  return { state: 'unknown', reason: lastMark.reason }
}

function valueAt(samples: readonly ValueSample[], tSeconds: number): ValueSample | undefined {
  return latestAtOrBefore(samples, tSeconds)
}

function telemetryValueAt(samples: readonly ValueSample[], tSeconds: number): ValueSample | undefined {
  const sample = latestAtOrBefore(samples, tSeconds)
  if (!sample) return undefined
  if (sample.tSeconds === tSeconds) return sample
  return sample.validUntilSeconds !== undefined && tSeconds <= sample.validUntilSeconds ? sample : undefined
}

function headingAt(ship: IndexedShipHistory, tSeconds: number): ShipSnapshotHeading | undefined {
  const sample = latestHeadingAtOrBefore(ship.headingSamples, tSeconds)
  if (!sample) return undefined
  const degrees = sample.unit === 'radians'
    ? sample.value * 180 / Math.PI
    : sample.value
  const normalized = ((degrees % 360) + 360) % 360
  return Number.isFinite(normalized)
    ? { degrees: normalized, source: sample.source, observedAtSeconds: sample.observedAtSeconds }
    : undefined
}

type ShipSnapshotHeading = NonNullable<QuerySnapshot['ships'][number]['heading']>

function burningFlagsAt(ship: IndexedShipHistory, tSeconds: number): BurningFlagsSample | undefined {
  const sample = latestAtOrBefore(ship.burningFlagsSamples, tSeconds)
  if (!sample) return undefined
  if (sample.tSeconds === tSeconds) return sample
  return sample.validUntilSeconds !== undefined && tSeconds <= sample.validUntilSeconds ? sample : undefined
}

function popcountSections(mask: number): number {
  let count = 0
  for (let bit = 0; bit < 4; bit += 1) {
    if (mask & (1 << bit)) count += 1
  }
  return count
}

/**
 * 起火／进水位掩码汇总（纯数据，不涉及位置）。
 *
 * bits 0-3 = 四个起火段、bits 4-7 = 四个进水段、bit 8 = acid、bit 9 = wildfire
 * （上游 `wows-core/src/game_types.rs:622-696`）；bits 10-15 未定义，单独报出，
 * 绝不当成起火或进水。数量是位计数，**不代表位置**：上游只有 4 个进水位且没有
 * 进水位置几何，不得把进水位映射成“两个进水点”。
 */
export function burningFlagsSummary(
  sample: Pick<BurningFlagsSample, 'rawFlags' | 'fireSections' | 'floodSections' | 'acid' | 'wildfire'>,
): BurningFlagsSummary {
  const unknownBits = sample.rawFlags & 0xfc00
  return {
    fireCount: popcountSections(sample.fireSections & 0x0f),
    floodCount: popcountSections(sample.floodSections & 0x0f),
    acid: sample.acid,
    wildfire: sample.wildfire,
    unknownBits,
    hasUnknownBits: unknownBits !== 0,
  }
}

/** 该起火／进水样本在 `tSeconds` 是否仍可信（超过 `validUntilSeconds` 即失效）。 */
export function burningFlagsValidAt(
  sample: Pick<BurningFlagsSample, 'tSeconds' | 'validUntilSeconds'>,
  tSeconds: number,
): boolean {
  if (tSeconds < sample.tSeconds) return false
  return sample.validUntilSeconds === undefined || tSeconds <= sample.validUntilSeconds
}

function mapDetection(sample: DetectionSample, tSeconds: number): DetectionAtTime {
  const clipped: DetectionAtTime = { ...sample, status: 'unknown', knownReasons: [] }
  const flagsObserved = clipped.visibilityFlagsObservedSeconds
  const flagsInWindow = clipped.visibilityFlags !== undefined
    && flagsObserved !== undefined
    && flagsObserved <= tSeconds
    && (tSeconds === flagsObserved || (clipped.visibilityFlagsValidUntilSeconds !== undefined && tSeconds <= clipped.visibilityFlagsValidUntilSeconds))
  if (flagsInWindow) {
    clipped.status = clipped.visibilityFlags! > 0 ? 'detected' : 'not_detected'
    clipped.knownReasons = sample.knownReasons
  } else {
    delete clipped.visibilityFlags
    delete clipped.visibilityFlagsObservedSeconds
    delete clipped.visibilityFlagsValidUntilSeconds
    delete clipped.unknownBits
  }
  const invisibleObserved = clipped.isInvisibleObservedSeconds
  const invisibleInWindow = clipped.isInvisible !== undefined
    && invisibleObserved !== undefined
    && invisibleObserved <= tSeconds
    && (tSeconds === invisibleObserved || (clipped.isInvisibleValidUntilSeconds !== undefined && tSeconds <= clipped.isInvisibleValidUntilSeconds))
  if (!invisibleInWindow) {
    delete clipped.isInvisible
    delete clipped.isInvisibleObservedSeconds
    delete clipped.isInvisibleValidUntilSeconds
  }
  return clipped
}

function clampTime(dataset: ReplayDataset, requestedSeconds: number): number {
  if (!Number.isFinite(requestedSeconds)) return dataset.timing.startSeconds
  return Math.min(dataset.timing.recordedEndSeconds, Math.max(dataset.timing.startSeconds, requestedSeconds))
}

/** 按预建的时间索引重建快照；位置只在同一连续观测段内插值，不跨观测间隙。 */
export function querySnapshot(
  dataset: ReplayDataset,
  requestedSeconds: number,
  options: SnapshotQueryOptions = {},
): QuerySnapshot {
  const queryStartedAt = isPlaybackDiagnosticsEnabled ? performance.now() : 0
  const tSeconds = clampTime(dataset, requestedSeconds)
  const index = historyIndex(dataset)
  const ships = index.shipObjectIds.map((objectId) => {
    const indexed = index.ships.get(objectId)
    if (!indexed) throw new Error(strings.historyIndexIncomplete)
    const detections = [...indexed.detectionByScope.values()]
      .map((samples) => latestAtOrBefore(samples, tSeconds))
      .filter((sample): sample is DetectionSample => !!sample)
      .map((sample) => mapDetection(sample, tSeconds))
    const position = positionAt(indexed, tSeconds)
    const latestHp = valueAt(indexed.hpSamples, tSeconds)
    const hp = position.state === 'dead'
      ? {
        tSeconds: indexed.deathSeconds ?? tSeconds,
        value: 0,
        source: 'domain_rule_sunk_zero_health',
      }
      : latestHp
    return {
      objectId,
      position,
      hp,
      maxHp: indexed.staticMaxHp ?? valueAt(indexed.maxHpSamples, tSeconds),
      speedRaw: telemetryValueAt(indexed.speedRawSamples, tSeconds),
      heading: headingAt(indexed, tSeconds),
      burningFlags: burningFlagsAt(indexed, tSeconds),
      detections,
      activeRadars: indexed.deathSeconds !== undefined && tSeconds >= indexed.deathSeconds
        ? []
        : activeStartedBy(
          indexed.radarIntervals,
          tSeconds,
          (interval) => interval.startSeconds,
          (interval) => interval.effectiveEndSeconds ?? interval.nominalEndSeconds,
        ).map((interval): ActiveRadar => ({
          objectId: interval.objectId,
          kind: interval.kind,
          rangeMeters: interval.rangeMeters,
          rangeSource: interval.rangeSource,
          source: interval.source,
          observationScope: interval.observationScope,
        })),
    }
  })

  const scores: QuerySnapshot['scores'] = []
  for (const samples of index.scoresByTeam.values()) {
    const sample = latestAtOrBefore(samples, tSeconds)
    if (sample) scores.push({ ...sample, lastObservedSeconds: sample.tSeconds })
  }
  scores.sort((a, b) => a.teamIndex - b.teamIndex)
  const scoreKey = scores.map((score) => `${score.teamIndex}:${score.tSeconds}`).join('|')
  const stableScores = index.scoreSnapshots.get(scoreKey) ?? scores
  index.scoreSnapshots.set(scoreKey, stableScores)

  const activeSmoke: SmokeAtTime[] = (options.layers?.smoke ?? true)
    ? activeStartedBy(
      index.smokeIntervals,
      tSeconds,
      (smoke) => smoke.observedStartSeconds,
      (smoke) => smoke.observedEndSeconds ?? Number.POSITIVE_INFINITY,
    )
    .map((smoke) => {
      const radiusKnown = smoke.radiusObservedSeconds === undefined || smoke.radiusObservedSeconds <= tSeconds
      return {
        smokeId: smoke.smokeId,
        observedStartSeconds: smoke.observedStartSeconds,
        source: smoke.source,
        ...(radiusKnown && smoke.radiusMeters !== undefined ? { radiusMeters: smoke.radiusMeters } : {}),
        ...(smoke.radiusObservedSeconds !== undefined && smoke.radiusObservedSeconds <= tSeconds ? { radiusObservedSeconds: smoke.radiusObservedSeconds } : {}),
        centerSamples: prefixAtOrBefore(smoke.centerSamples, tSeconds),
        geometrySamples: prefixAtOrBefore(smoke.geometrySamples, tSeconds).map((sample) => ({ ...sample, points: [...sample.points] })),
      }
    })
    : []

  const consumableIndex = options.layers?.consumables === false
    ? (options.ownObjectId ? index.consumablesByObject.get(options.ownObjectId) : undefined)
    : index.consumables
  const activeConsumables = (consumableIndex
    ? activeStartedBy(
      consumableIndex,
      tSeconds,
      (item) => item.startSeconds,
      (item) => item.effectiveEndSeconds ?? item.nominalEndSeconds,
    )
    : [])
    .filter((item) => {
      const deathSeconds = index.ships.get(item.objectId)?.deathSeconds
      return deathSeconds === undefined || tSeconds < deathSeconds
    })
    .map((item) => {
      if (item.effectiveEndSeconds === undefined || item.effectiveEndSeconds <= tSeconds) return item
      const clipped = { ...item }
      delete clipped.effectiveEndSeconds
      delete clipped.endReason
      return clipped
    })

  const captureZones: CaptureZoneAtTime[] = index.captureZones.flatMap((zone) => {
    const state = latestAtOrBefore(zone.states, tSeconds)
    return state ? [{ ...zone, state }] : []
  })
  const activeShellSalvos = (options.layers?.shellSalvos ?? true)
    ? activeStartedBy(
      index.shellSalvos,
      tSeconds,
      (item) => item.startSeconds,
      (item) => item.effectiveEndSeconds ?? item.nominalEndSeconds,
    )
    .map((item) => {
      if (item.effectiveEndSeconds === undefined || item.effectiveEndSeconds <= tSeconds) return item
      const clipped = { ...item }
      delete clipped.effectiveEndSeconds
      delete clipped.endReason
      return clipped
    })
    : []
  const activeTorpedoes = (options.layers?.torpedoes ?? true)
    ? activeStartedBy(
      index.torpedoes,
      tSeconds,
      (item) => item.startSeconds,
      (item) => item.endSeconds ?? Number.POSITIVE_INFINITY,
    )
    .map((item) => {
      const clipped = { ...item, samples: prefixAtOrBefore(item.samples, tSeconds) }
      if (clipped.endSeconds !== undefined && clipped.endSeconds > tSeconds) {
        delete clipped.endSeconds
        delete clipped.endReason
      }
      return clipped
    })
    : []
  const activePlanes = (options.layers?.planes ?? true)
    ? index.planes.flatMap(({ track, activeIntervals: activeIntervalIndex }) => {
    const activeIntervals = activeStartedBy(
      activeIntervalIndex,
      tSeconds,
      (interval) => interval.startSeconds,
      (interval) => interval.endSeconds ?? Number.POSITIVE_INFINITY,
    )
      .map((interval) => {
        if (interval.endSeconds === undefined || interval.endSeconds <= tSeconds) return interval
        const clipped = { ...interval }
        delete clipped.endSeconds
        delete clipped.endReason
        return clipped
      })
    if (!activeIntervals.length) return []
    return [{
      ...track,
      activeIntervals,
      segments: track.segments.map((segment) => prefixAtOrBefore(segment, tSeconds)).filter((segment) => segment.length > 0),
    }]
  })
    : []

  // Damage samples are cumulative client reports. Once observed, the latest
  // total remains the replay's known running total until another packet arrives.
  const selfEnemyDamage = latestAtOrBefore(index.selfEnemyDamageSamples, tSeconds)
  const ribbons: LiveRibbonCount[] = []
  for (const samples of index.selfRibbonCountsByKey.values()) {
    const latest = latestAtOrBefore(samples, tSeconds)
    if (latest) ribbons.push(latest.value)
  }

  const snapshot: QuerySnapshot = {
    tSeconds,
    ships,
    scores: stableScores,
    occurredEvents: occurredEvents(index, tSeconds),
    activeSmoke,
    activeConsumables,
    captureZones,
    activeShellSalvos,
    activeTorpedoes,
    activePlanes,
    liveStats: {
      selfEnemyDamage,
      selfEnemyDamageAvailability: dataset.selfEnemyDamageCapability?.availability ?? 'unknown',
      ribbons,
      ribbonsAvailability: dataset.selfRibbonsCapability?.availability ?? 'unknown',
    },
  }
  if (isPlaybackDiagnosticsEnabled) recordSnapshotQuery(performance.now() - queryStartedAt)
  return snapshot
}

/** Query one ship's position without allocating the rest of a full replay snapshot. */
export function queryShipPosition(
  dataset: ReplayDataset,
  requestedSeconds: number,
  objectId: string,
): PositionAtTime | undefined {
  const indexed = historyIndex(dataset).ships.get(objectId)
  return indexed ? positionAt(indexed, clampTime(dataset, requestedSeconds)) : undefined
}

/** Query one ship's last observed real heading using the same normalized degrees as snapshots. */
export function queryShipHeadingAtTime(
  dataset: ReplayDataset,
  requestedSeconds: number,
  objectId: string,
): ShipSnapshotHeading | undefined {
  const indexed = historyIndex(dataset).ships.get(objectId)
  return indexed ? headingAt(indexed, clampTime(dataset, requestedSeconds)) : undefined
}

export function happenedBy(event: BattleEvent, tSeconds: number): boolean {
  return event.tSeconds <= tSeconds
}

export function formatReplayTime(tSeconds: number): string {
  const safe = Math.max(0, Math.floor(tSeconds))
  return `${String(Math.floor(safe / 60)).padStart(2, '0')}:${String(safe % 60).padStart(2, '0')}`
}

export function observedValuesAt<T extends { tSeconds: number }>(samples: readonly T[], tSeconds: number): T | undefined {
  return latestAtOrBefore(samples, tSeconds)
}

/** Canvas 只接收截至当前时刻的轨迹前缀；底层索引为二分查询。 */
export function samplesAtOrBefore(samples: readonly TrackSample[], tSeconds: number): TrackSample[] {
  return prefixAtOrBefore(samples, tSeconds)
}
