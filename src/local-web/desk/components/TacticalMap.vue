<script setup lang="ts">
import { replaySpeedKnots } from '../domain/deskPresentation'
import type { presentSettlementResultValue } from '../domain/settlementText'
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import type { BattleEvent, PlaneTrack, Point2D, QuerySnapshot, ReplayDataset, RosterEntry } from '../domain/types'
import { formatReplayTime, queryShipHeadingAtTime, queryShipPosition } from '../domain/history'
import { capturePointLabel, consumableIconColor, consumablePresentation, latestActivePlaneSample, movingShellTrace, shellShotEnd } from '../domain/mapPresentation'
import { isSupportedProjection, projectPosition } from '../domain/projection'
import { shouldDrawTrackRun, sliceBoundaryFlags, worldCoverageIntervals } from '../domain/trackCoverage'
import { useAssetResolver } from '../domain/assets/resolver'
import { matchPlaneTypeAsset } from '../domain/planeTypeAssets'
import { recordMapDraw } from '../domain/playbackDiagnostics'
import { presentConsumableKind, presentShipClass, strings } from '../strings'
import ShipSymbol from './ShipSymbol.vue'

const props = defineProps<{
  dataset: ReplayDataset
  snapshot: QuerySnapshot
  shipNames: boolean
  playerNames: boolean
  selectedObjectIds: string[]
  selectedEventId: string | null
  layers: Record<string, boolean>
  ended?: boolean
  battleResult?: ReturnType<typeof presentSettlementResultValue>
  /** 消耗品图标来源（D20.M3）；默认官方，缺资源逐项回退自绘。 */
  iconSource?: 'official' | 'vector'
}>()

const emit = defineEmits<{
  selectObject: [objectId: string]
  selectEvent: [event: BattleEvent]
  clearSelection: []
  settlement: []
  focusExpandTrigger: []
  ready: []
}>()

const surface = ref<HTMLElement | null>(null)
const canvas = ref<HTMLCanvasElement | null>(null)
const surfaceRevision = ref(0)
const terrainLoaded = ref(false)
const expanded = defineModel<boolean>('expanded', { default: false })
const expandButton = ref<HTMLButtonElement | null>(null)
let previousBodyOverflow = ''
let resizeObserver: ResizeObserver | undefined
let firstFrameDrawn = false

const PLOT_MARGIN = 22
const TRACK_CONTIGUOUS_GAP_SECONDS = 2
const TRACK_PATH_CHUNK_SIZE = 128

interface PlotBounds {
  left: number
  top: number
  size: number
}

interface ProjectedTrackPoint {
  tSeconds: number
  x: number
  y: number
}

interface ProjectedTrackChunk {
  path: Path2D
  startIndex: number
  endIndex: number
}

interface ProjectedTrackRun {
  objectId: string
  source: string
  points: ProjectedTrackPoint[]
  chunks: ProjectedTrackChunk[]
  speedTier?: number
  /** D22.M5：真实整段首末才画 round 端帽；速度切片内部交界用 butt。 */
  capStartRound: boolean
  capEndRound: boolean
  speedSlice: boolean
}

interface SunkMarker {
  event: BattleEvent
  roster: RosterEntry
  point: { x: number; y: number }
  lastObservedSeconds?: number
  positionSource?: string
  actorObjectId?: string
  actorPoint?: { x: number; y: number }
  actorRoster?: RosterEntry
  actorPositionSource?: string
  direction?: number
  headingSource?: string
}

const projectionValid = computed(() => {
  return isSupportedProjection(props.dataset.metadata.projection)
})

function toMapPoint(position: Point2D | undefined): { x: number; y: number } | undefined {
  if (!position) return undefined
  return projectPosition(position, props.dataset.mapDimensions, props.dataset.metadata.projection)
}

function surfaceSize(): { width: number; height: number } {
  const host = surface.value
  if (!host) return { width: 0, height: 0 }
  return { width: host.clientWidth, height: host.clientHeight }
}

function plotBounds(width: number, height: number): PlotBounds {
  const size = Math.max(1, Math.min(width, height) - PLOT_MARGIN * 2)
  return { left: (width - size) / 2, top: (height - size) / 2, size }
}

function upperBoundTime(points: readonly { tSeconds: number }[], tSeconds: number): number {
  let low = 0
  let high = points.length
  while (low < high) {
    const middle = low + Math.floor((high - low) / 2)
    if (points[middle].tSeconds <= tSeconds) low = middle + 1
    else high = middle
  }
  return low
}

function makeTrackChunks(points: ProjectedTrackPoint[]): ProjectedTrackChunk[] {
  if (typeof Path2D === 'undefined') return []
  const chunks: ProjectedTrackChunk[] = []
  for (let start = 0; start < points.length; start += TRACK_PATH_CHUNK_SIZE) {
    const end = Math.min(points.length, start + TRACK_PATH_CHUNK_SIZE)
    const path = new Path2D()
    const first = start === 0 ? 0 : start - 1
    path.moveTo(points[first].x, points[first].y)
    for (let index = first + 1; index < end; index++) path.lineTo(points[index].x, points[index].y)
    chunks.push({ path, startIndex: first, endIndex: end })
  }
  return chunks
}

const snapshotById = computed(() => new Map(props.snapshot.ships.map((ship) => [ship.objectId, ship])))
const rosterById = computed(() => new Map(props.dataset.roster.map((entry) => [entry.objectId, entry])))
const detectionLayerAvailable = computed(() => ['available', 'partial'].includes(props.dataset.visibilityCapability.availability))
const consumablesLayerAvailable = computed(() => ['available', 'partial'].includes(props.dataset.consumablesCapability.availability))
/** D26 TP11：底图来源按播放台实例的资源上下文解析（官方／导入私有／本地 object URL）。 */
const assets = useAssetResolver()
const terrainUrl = computed(() => assets.resolveTerrain(props.dataset.metadata.mapName))
/** 底图实际加载结果同步给私有资源汇总；官方／本地上下文没有该句柄，行为不变。 */
function onTerrainLoaded(): void {
  terrainLoaded.value = true
  assets.privateAssets?.markAttempted('terrain')
}
function onTerrainError(): void {
  terrainLoaded.value = false
  assets.privateAssets?.markFailed('terrain')
}
watch(terrainUrl, () => { terrainLoaded.value = false }, { immediate: true })
const terrainStyle = computed(() => {
  void surfaceRevision.value
  if (!terrainUrl.value) return undefined
  const { width, height } = surfaceSize()
  if (!width || !height) return undefined
  const plot = plotBounds(width, height)
  return { left: `${plot.left}px`, top: `${plot.top}px`, width: `${plot.size}px`, height: `${plot.size}px` }
})
const scaleDistanceMeters = computed(() => {
  const mapSizeMeters = props.dataset.mapDimensions.spaceSizeMeters
  if (!mapSizeMeters || !Number.isFinite(mapSizeMeters) || mapSizeMeters <= 0) return undefined
  const maximum = mapSizeMeters / 4
  const magnitude = 10 ** Math.floor(Math.log10(maximum))
  return [5, 2, 1].map((factor) => factor * magnitude).find((candidate) => candidate <= maximum) ?? maximum
})
const scaleBarStyle = computed(() => {
  void surfaceRevision.value
  const distance = scaleDistanceMeters.value
  const mapSizeMeters = props.dataset.mapDimensions.spaceSizeMeters
  if (!distance || !mapSizeMeters) return undefined
  const { width, height } = surfaceSize()
  if (!width || !height) return undefined
  const plot = plotBounds(width, height)
  return { width: `${plot.size * distance / mapSizeMeters}px` }
})
const scaleDistanceLabel = computed(() => {
  const distance = scaleDistanceMeters.value
  if (!distance) return strings.unknownValue
  if (distance >= 1000) return `${distance / 1000} km`
  return `${distance} m`
})
const projectedTracks = computed<ProjectedTrackRun[]>(() => {
  if (!projectionValid.value) return []
  const runs: ProjectedTrackRun[] = []
  for (const ship of props.dataset.ships) {
    const speeds = [...ship.speedRawSamples].sort((a, b) => a.tSeconds - b.tSeconds)
    // D22.M5：只有 minimap 段被 world 连续区间完整覆盖时才跳过；部分重叠／world 缺口保留。
    const coverage = worldCoverageIntervals(ship.tracks.map((track) => ({ source: track.source, samples: track.samples })))
    for (const segment of ship.tracks) {
      if (!shouldDrawTrackRun({ source: segment.source, samples: segment.samples }, coverage)) continue
      const sortedSamples = [...segment.samples].sort((a, b) => a.tSeconds - b.tSeconds)
      // 姿态更新可能在同一包钟重复附带位置。与 history 的二分查询一致，
      // 同段同刻只画最后样本，避免 <= 时间检查把一条轨迹拆成数万个微段。
      // 仅压缩绘制输入；原始位置与独立 heading 历史均保留。
      const samples = sortedSamples.filter((sample, index) => sample.tSeconds !== sortedSamples[index + 1]?.tSeconds)
      let points: ProjectedTrackPoint[] = []
      let speedTier: number | undefined
      const flush = () => {
        if (points.length > 0) runs.push({
          objectId: segment.objectId,
          source: segment.source,
          points,
          chunks: makeTrackChunks(points),
          speedTier,
          capStartRound: true,
          capEndRound: true,
          speedSlice: false,
        })
        points = []
      }
      for (const sample of samples) {
        const point = toMapPoint(sample.position)
        if (!point) {
          flush()
          continue
        }
        const previous = points.at(-1)
        if (previous && (sample.tSeconds <= previous.tSeconds || sample.tSeconds - previous.tSeconds > TRACK_CONTIGUOUS_GAP_SECONDS)) flush()
        if (ship.roster.isOwnShip && speeds.length) {
          const speed = speeds[upperBoundTime(speeds, sample.tSeconds) - 1]?.value
          const knots = replaySpeedKnots(speed)
          const tier = knots === undefined ? undefined : knots < 10 ? 0 : knots < 25 ? 1 : 2
          if (tier !== speedTier && points.length) {
            const boundary = points.at(-1)!
            flush()
            points.push(boundary)
          }
          speedTier = tier
        }
        points.push({ tSeconds: sample.tSeconds, x: point.x, y: point.y })
      }
      flush()
    }
  }
  // D22.M5：相邻速度切片共享同一端点时，交界两侧端帽改 butt；真实整段首末仍 round。
  const flags = sliceBoundaryFlags(runs.map((run) => ({ objectId: run.objectId, source: run.source, points: run.points })))
  for (let index = 0; index < runs.length; index += 1) {
    runs[index].capStartRound = flags[index].capStartRound
    runs[index].capEndRound = flags[index].capEndRound
    runs[index].speedSlice = flags[index].speedSlice
  }
  return runs
})
// 仅作缺少真实朝向时的降级。参考原样例向后寻找足够位移的点，
// 使用多个量化格与时间窗口抑制单格阶梯；不读取未来位置、不跨观测空档。
const directionSamples = computed(() => {
  const result = new Map<string, Array<ProjectedTrackPoint & { direction?: number }>>()
  const minimumDisplacement = 4 / 2047
  for (const run of projectedTracks.value) {
    // 世界坐标与小地图量化值不能交替相减，否则坐标精度差会伪造转向。
    const key = `${run.objectId}|${run.source}`
    const points = result.get(key) ?? []
    for (const point of run.points) points.push({ ...point })
    result.set(key, points)
  }
  for (const [objectId, samples] of result) {
    samples.sort((a, b) => a.tSeconds - b.tSeconds)
    // 速度档位共享的边界点只参与一次方向计算。
    const points = samples.filter((point, index) => point.tSeconds !== samples[index + 1]?.tSeconds)
    let previous: ProjectedTrackPoint | undefined
    let direction: number | undefined
    let runStart = 0
    for (let index = 0; index < points.length; index++) {
      const point = points[index]
      if (previous && point.tSeconds - previous.tSeconds > TRACK_CONTIGUOUS_GAP_SECONDS) {
        runStart = index
        direction = undefined
      }
      for (let earlier = index - 1; earlier >= runStart; earlier--) {
        const reference = points[earlier]
        if (point.tSeconds - reference.tSeconds > 30) break
        if (point.tSeconds - reference.tSeconds < 3) continue
        if (Math.hypot(point.x - reference.x, point.y - reference.y) <= minimumDisplacement) continue
        direction = Math.atan2(point.y - reference.y, point.x - reference.x) * 180 / Math.PI + 90
        break
      }
      point.direction = direction
      previous = point
    }
    result.set(objectId, points)
  }
  return result
})

function estimatedShipDirection(objectId: string, time = props.snapshot.tSeconds, source = snapshotById.value.get(objectId)?.position.source): number | undefined {
  const sourceKey = source === 'world_m' ? 'world_position' : source === 'minimap_11bit' ? 'minimap_vision' : undefined
  if (sourceKey) {
    const samples = directionSamples.value.get(`${objectId}|${sourceKey}`)
    return samples?.[upperBoundTime(samples, time) - 1]?.direction
  }
  const candidates = ['world_position', 'minimap_vision'].flatMap((key) => {
    const samples = directionSamples.value.get(`${objectId}|${key}`)
    const sample = samples?.[upperBoundTime(samples, time) - 1]
    return sample ? [sample] : []
  }).sort((a, b) => b.tSeconds - a.tSeconds)
  return candidates[0]?.direction
}

function shipDirection(objectId: string): number | undefined {
  const recorded = snapshotById.value.get(objectId)?.heading?.degrees
  // domain/history 已按原生 yaw／小地图 heading 统一成北 0、顺时针角度，此处只消费。
  return recorded !== undefined && Number.isFinite(recorded) ? recorded : estimatedShipDirection(objectId)
}

const deathMarkers = computed<SunkMarker[]>(() => {
  if (!projectionValid.value) return []
  const rosterById = new Map(props.dataset.roster.map((entry) => [entry.objectId, entry]))
  const historyById = new Map(props.dataset.ships.map((ship) => [ship.roster.objectId, ship]))
  const deaths = props.dataset.events
    .filter((event) => event.kind === 'ship_destroyed' && event.targetObjectId)
    .sort((a, b) => a.tSeconds - b.tSeconds || a.stableOrder - b.stableOrder)
  const seenTargets = new Set<string>()
  const markers: SunkMarker[] = []
  for (const event of deaths) {
    const targetId = event.targetObjectId
    if (!targetId || seenTargets.has(targetId)) continue
    seenTargets.add(targetId)
    const roster = rosterById.get(targetId)
    if (!roster) continue
    const targetHistory = historyById.get(targetId)
    if (!targetHistory) continue
    let targetSampleSeconds: number | undefined
    let targetPosition: Point2D | undefined
    for (const segment of targetHistory.tracks) {
      for (const sample of segment.samples) {
        if (sample.tSeconds <= event.tSeconds && (targetSampleSeconds === undefined || sample.tSeconds > targetSampleSeconds)) {
          targetSampleSeconds = sample.tSeconds
          targetPosition = sample.position
        }
      }
    }
    for (const observation of targetHistory.observations) {
      if (!observation.position || observation.tSeconds > event.tSeconds) continue
      const candidate = observation.lastObservedSeconds ?? observation.tSeconds
      if (candidate <= event.tSeconds && (targetSampleSeconds === undefined || candidate > targetSampleSeconds)) {
        targetSampleSeconds = candidate
        targetPosition = observation.position
      }
    }
    if (targetSampleSeconds === undefined || !targetPosition) continue
    const point = toMapPoint(targetPosition)
    if (!point) continue

    const actorId = event.actorObjectId
    const actorState = actorId ? queryShipPosition(props.dataset, event.tSeconds, actorId) : undefined
    const actorPoint = actorState?.position && ['observed', 'minimap_visible', 'interpolated'].includes(actorState.state)
      ? toMapPoint(actorState.position)
      : undefined
    const heading = queryShipHeadingAtTime(props.dataset, event.tSeconds, targetId)
    markers.push({
      event,
      roster,
      point,
      lastObservedSeconds: targetSampleSeconds,
      positionSource: targetPosition.source,
      actorObjectId: actorId,
      actorPoint,
      actorRoster: actorId ? rosterById.get(actorId) : undefined,
      actorPositionSource: actorPoint ? actorState?.source : undefined,
      direction: heading?.degrees ?? estimatedShipDirection(targetId, event.tSeconds, targetPosition.source),
      headingSource: heading?.source,
    })
  }
  return markers
})
const visibleSunkMarkers = computed(() => props.layers.kills
  ? deathMarkers.value.filter((marker) => marker.event.tSeconds <= props.snapshot.tSeconds)
  : [])
const plottedShips = computed(() => props.dataset.roster.flatMap((roster) => {
  const state = snapshotById.value.get(roster.objectId)
  if (!state || !['observed', 'minimap_visible', 'interpolated', 'last_known'].includes(state.position.state)) return []
  const point = toMapPoint(state.position.position)
  const activeConsumables = props.layers.consumables && consumablesLayerAvailable.value
    ? props.snapshot.activeConsumables.filter((item) => item.objectId === roster.objectId)
    : []
  return point ? [{ roster, state, point, activeConsumables }] : []
}))
const labelStyles = computed(() => {
  void surfaceRevision.value
  const { width, height } = surfaceSize()
  if (!width || !height || (!props.shipNames && !props.playerNames)) return new Map<string, Record<string, string>>()
  const plot = plotBounds(width, height)
  const styles = new Map<string, Record<string, string>>()
  const sunkIds = new Set(visibleSunkMarkers.value.map((marker) => marker.roster.objectId))
  const maxWidth = `${Math.max(48, Math.min(220, plot.size - 10))}px`
  for (const marker of plottedShips.value) {
    // Keep the label anchored at the same offset for every frame. Crowded names
    // may overlap; the own ship and selected marker are raised by pointStyle.
    // A sunk ship keeps its object/event tooltip but no longer has a map name.
    if (sunkIds.has(marker.roster.objectId)) continue
    styles.set(marker.roster.objectId, {
      left: '12.5px',
      top: '-6px',
      maxWidth,
    })
  }
  return styles
})
const mapNotice = computed(() => {
  if (!projectionValid.value) return strings.noPosition
  const hasCoordinates = props.dataset.ships.some((ship) => ship.tracks.some((segment) => segment.samples.length))
  if (hasCoordinates && !props.dataset.mapDimensions.spaceSizeMeters) return strings.noPosition
  return ''
})

function teamColor(entry: RosterEntry): string {
  if (entry.isOwnShip) return '#e7c577'
  if (entry.team === 'friendly') return '#66c0b8'
  if (entry.team === 'enemy') return '#ee8c77'
  return '#aab7b1'
}

function factionColor(entry: RosterEntry | undefined): string {
  if (entry?.team === 'friendly') return '#66c0b8'
  if (entry?.team === 'enemy') return '#ee8c77'
  return '#aab7b1'
}

function teamColorById(teamId: number | undefined): string {
  if (teamId === undefined) return '#aab7b1'
  const owner = props.dataset.roster.find((entry) => entry.teamId === teamId)
  if (owner?.team === 'friendly') return '#66c0b8'
  if (owner?.team === 'enemy') return '#ee8c77'
  return '#aab7b1'
}

function recordingDetection(state: QuerySnapshot['ships'][number]): QuerySnapshot['ships'][number]['detections'][number] | undefined {
  return state.detections.find((sample) => sample.scope === 'opposing_team_detection_reasons')
}

function shipDetected(entry: RosterEntry, state: QuerySnapshot['ships'][number]): boolean {
  if (!props.layers.detection) return false
  // 敌舰使用记录者视角的实际可见状态，不能用实体的对向探测原因替代。
  if (entry.team === 'enemy') return ['observed', 'minimap_visible', 'interpolated'].includes(state.position.state)
  // ALL_CLIENTS 的每船属性均表达被对向队伍探测；有效窗由 history 查询裁定。
  return (entry.team === 'friendly' || entry.isOwnShip) && detectionLayerAvailable.value && recordingDetection(state)?.status === 'detected'
}

function friendlyShipNotDetected(entry: RosterEntry, state: QuerySnapshot['ships'][number]): boolean {
  return props.layers.detection && (entry.team === 'friendly' || entry.isOwnShip) && detectionLayerAvailable.value && recordingDetection(state)?.status === 'not_detected'
}

function detectionLabel(entry: RosterEntry, state: QuerySnapshot['ships'][number]): string | undefined {
  if (entry.team === 'enemy') {
    return state.position.state === 'last_known' ? strings.mapEnemyLastKnown : strings.mapEnemyVisible
  }
  if (entry.team !== 'friendly' && !entry.isOwnShip) return undefined
  const status = detectionLayerAvailable.value ? recordingDetection(state)?.status : undefined
  return status === 'detected' ? strings.teammateDetected : status === 'not_detected' ? strings.teammateNotDetected : strings.teammateDetectionUnknown
}

function consumableLabel(kind: string): string {
  return presentConsumableKind(kind) ?? strings.unknownConsumableType
}

function consumableNames(items: Array<{ kind: string }>): string {
  return items.map((item) => consumableLabel(item.kind)).join('、')
}

function effectCountLabel(items: Array<{ kind: string }>): string | undefined {
  return items.length ? `${items.length}${strings.activeConsumables}：${consumableNames(items)}` : undefined
}

function consumableSummary(items: Array<{ kind: string }>): string {
  return items.length ? `${items.length}${strings.activeConsumables}：${consumableNames(items)}` : ''
}

/**
 * D30 TP22.3：悬停说明按「有内容才拼」生成，避免位置／状态缺失时出现连续分隔符。
 * 位置状态只有 last_known／interpolated 才写说明；其余状态由标记样式本身表达。
 * D35：不再附加舰首方向来源句，舰队箭头计算不变。
 */
function shipMarkerTitle(marker: (typeof plottedShips.value)[number]): string {
  const parts: string[] = [accessibleShipLabel(marker.roster)]
  const observedAt = marker.state.position.lastObservedSeconds
  if (marker.state.position.state === 'last_known') {
    parts.push(`${strings.lastObservedAt} ${lastObservedLabel(observedAt)}`)
  } else if (marker.state.position.state === 'interpolated') {
    parts.push(strings.interpolatedPosition, `${strings.lastObservedAt} ${lastObservedLabel(observedAt)}`)
  }
  if (props.layers.detection) {
    const detection = detectionLabel(marker.roster, marker.state)
    if (detection) parts.push(detection)
  }
  const effects = effectCountLabel(marker.activeConsumables)
  if (effects) parts.push(effects)
  return parts.filter((part) => !!part).join(' · ')
}

function visibleConsumables(items: Array<{ kind: string; startSeconds: number }>) {
  return items.filter((item) => consumablePresentation(item.kind).iconKind !== 'unknown')
}

/** 官方图标加载失败的类型；逐项记录后回落自绘，不影响其它类型。 */
const failedConsumableIcons = ref(new Set<string>())

/**
 * 地图消耗品图标的官方资源（D20.M3）。
 *
 * 仅在用户选择 official 且本机／服务端确实提供该文件时返回；GET 404 或图片解码失败
 * 都会记入 failed 集合并改走现有自绘分支，因此不存在“官方半成品图标”。
 */
function consumableOfficialIcon(kind: string) {
  if ((props.iconSource ?? 'official') !== 'official') return undefined
  if (failedConsumableIcons.value.has(kind)) return undefined
  return assets.resolve('consumable', kind)
}

function markConsumableIconFailed(kind: string): void {
  const next = new Set(failedConsumableIcons.value)
  next.add(kind)
  failedConsumableIcons.value = next
}

/**
 * D22.M6：官方飞机类别图标（共享表匹配）。
 *
 * 仅在 official 模式、共享表能匹配到 species／ammo／categories 且文件名可解析时返回；
 * 未映射、加载失败或 404 一律回退既有自绘机形，并且该类别不再被当作官方。
 */
const failedPlaneIcons = ref(new Set<string>())
const planeIconRevision = ref(0)
const planeIconCache = new Map<string, HTMLImageElement | null>()
const planeTintCache = new Map<string, HTMLCanvasElement>()
const PLANE_ICON_SIZE = 15

function planeOfficialIcon(plane: PlaneTrack) {
  if ((props.iconSource ?? 'official') !== 'official') return undefined
  const matched = matchPlaneTypeAsset(plane.planeType)
  if (!matched || failedPlaneIcons.value.has(matched.filename)) return undefined
  const asset = assets.resolvePlaneType(matched.filename)
  if (!asset) return undefined
  return { filename: matched.filename, src: asset.src }
}

function planeIconImage(filename: string, src: string): HTMLImageElement | undefined {
  if (planeIconCache.has(src)) {
    const cached = planeIconCache.get(src)
    return cached ?? undefined
  }
  const image = new Image()
  image.decoding = 'async'
  image.onload = () => { planeIconRevision.value += 1 }
  image.onerror = () => {
    planeIconCache.set(src, null)
    const next = new Set(failedPlaneIcons.value)
    next.add(filename)
    failedPlaneIcons.value = next
    planeIconRevision.value += 1
  }
  planeIconCache.set(src, image)
  image.src = src
  return image.complete && image.naturalWidth > 0 ? image : undefined
}

/** 官方 PNG 以阵营色着色，保留既有阵营语义；着色结果按「资源 + 颜色」缓存。 */
function tintedPlaneIcon(image: HTMLImageElement, color: string): HTMLCanvasElement | undefined {
  if (!image.complete || !image.naturalWidth) return undefined
  const key = `${image.src}|${color}`
  const cached = planeTintCache.get(key)
  if (cached) return cached
  const canvas = document.createElement('canvas')
  canvas.width = PLANE_ICON_SIZE
  canvas.height = PLANE_ICON_SIZE
  const context = canvas.getContext('2d')
  if (!context) return undefined
  context.drawImage(image, 0, 0, PLANE_ICON_SIZE, PLANE_ICON_SIZE)
  context.globalCompositeOperation = 'source-in'
  context.fillStyle = color
  context.fillRect(0, 0, PLANE_ICON_SIZE, PLANE_ICON_SIZE)
  planeTintCache.set(key, canvas)
  return canvas
}

function labelText(entry: RosterEntry): string {
  const names: string[] = []
  if (props.shipNames) names.push(entry.shipName || strings.shipNameUnknown)
  if (props.playerNames) names.push(entry.playerName || strings.playerUnknown)
  return names.join(' · ')
}

function accessibleShipLabel(entry: RosterEntry): string {
  return labelText(entry) || presentShipClass(entry.shipClass)
}

function labelStyle(objectId: string): Record<string, string> | undefined {
  return labelStyles.value.get(objectId)
}

let backgroundCache: HTMLCanvasElement | undefined
let backgroundCacheKey = ''
let trackCache: HTMLCanvasElement | undefined
let trackCacheKey = ''
function drawBackground(context: CanvasRenderingContext2D, plot: PlotBounds) {
  // 陆地底图已经由地图 CSS 配色，不再叠加两层半透明深色遮罩压暗。
  context.strokeStyle = 'rgba(161, 190, 193, .20)'
  context.lineWidth = 1
  for (let index = 0; index <= 10; index++) {
    const x = plot.left + plot.size * index / 10
    const y = plot.top + plot.size * index / 10
    context.beginPath(); context.moveTo(x, plot.top); context.lineTo(x, plot.top + plot.size); context.stroke()
    context.beginPath(); context.moveTo(plot.left, y); context.lineTo(plot.left + plot.size, y); context.stroke()
  }
  context.strokeStyle = 'rgba(174, 204, 203, .30)'
  context.setLineDash([4, 5])
  context.beginPath(); context.moveTo(plot.left + plot.size / 2, plot.top); context.lineTo(plot.left + plot.size / 2, plot.top + plot.size); context.stroke()
  context.beginPath(); context.moveTo(plot.left, plot.top + plot.size / 2); context.lineTo(plot.left + plot.size, plot.top + plot.size / 2); context.stroke()
  context.setLineDash([])
  context.strokeStyle = 'rgba(190, 213, 208, .48)'
  context.strokeRect(plot.left, plot.top, plot.size, plot.size)
  context.fillStyle = 'rgba(205, 218, 206, .84)'
  context.font = '10px ui-monospace, "Cascadia Mono", monospace'
  context.textBaseline = 'middle'
  for (let index = 0; index < 10; index++) {
    const center = plot.size * (index + .5) / 10
    context.textAlign = 'center'
    context.fillText(String.fromCharCode(65 + index), plot.left + center, plot.top - 10)
    context.textAlign = 'right'
    context.fillText(String(index + 1), plot.left - 6, plot.top + center)
  }

}
function drawTracks(context: CanvasRenderingContext2D, plot: PlotBounds, tSeconds: number) {
  if (props.layers.tracks && projectionValid.value) {
    for (const run of projectedTracks.value) {
      const count = upperBoundTime(run.points, tSeconds)
      if (count < 2) continue
      const selected = props.selectedObjectIds.includes(run.objectId)
      const owner = rosterById.value.get(run.objectId)
      context.save()
      context.translate(plot.left, plot.top)
      context.scale(plot.size, plot.size)
      // D20.M4：非本舰、未选中航迹沿用原阵营色，但降低显眼度（alpha 88 → 55，线宽 1.25 → 1.0）。
      // 本舰速度分层与选中航迹的高亮不变。
      const trackColor = owner?.isOwnShip ? ['#f4e5c0', '#ecd49e', '#e3bd70'][run.speedTier ?? 1] : selected ? '#c6dce0' : owner ? `${teamColor(owner)}55` : '#84928b99'
      // D22.M5: only the own-ship speed slices need internal butt caps; every other run keeps round caps.
      const speedSlice = Boolean(owner?.isOwnShip && run.speedSlice)
      const mainWidth = (owner?.isOwnShip ? 3.4 : selected ? 2.5 : 1.0) / plot.size
      const underlayWidth = 5.8 / plot.size
      context.strokeStyle = trackColor
      context.lineCap = speedSlice ? 'butt' : 'round'
      context.lineJoin = 'round'
      context.lineWidth = mainWidth
      context.setLineDash([])
      if (run.chunks.length) {
        for (const chunk of run.chunks) {
          if (chunk.startIndex >= count) break
          if (chunk.endIndex <= count) {
            if (owner?.isOwnShip) {
              context.save(); context.strokeStyle = '#152d37'; context.lineWidth = underlayWidth
              context.stroke(chunk.path); context.restore()
            }
            context.stroke(chunk.path)
            continue
          }
          context.beginPath()
          context.moveTo(run.points[chunk.startIndex].x, run.points[chunk.startIndex].y)
          for (let index = chunk.startIndex + 1; index < count; index++) {
            context.lineTo(run.points[index].x, run.points[index].y)
          }
          if (owner?.isOwnShip) {
            context.save(); context.strokeStyle = '#152d37'; context.lineWidth = underlayWidth
            context.stroke(); context.restore()
          }
          context.stroke()
        }
      } else {
        context.beginPath()
        context.moveTo(run.points[0].x, run.points[0].y)
        for (let index = 1; index < count; index++) context.lineTo(run.points[index].x, run.points[index].y)
        context.stroke()
      }
      // Internal speed-tier boundaries use butt caps; real run ends (and the visible playback tip)
      // get a round cap with the same radius, so no geometry or sample data changes.
      if (speedSlice) {
        const drawCap = (point: ProjectedTrackPoint, color: string, width: number) => {
          context.beginPath()
          context.arc(point.x, point.y, width / 2, 0, Math.PI * 2)
          context.fillStyle = color
          context.fill()
        }
        const first = run.points[0]
        const visibleLast = run.points[count - 1]
        if (run.capStartRound) {
          drawCap(first, '#152d37', underlayWidth)
          drawCap(first, trackColor, mainWidth)
        }
        if (run.capEndRound || count < run.points.length) {
          drawCap(visibleLast, '#152d37', underlayWidth)
          drawCap(visibleLast, trackColor, mainWidth)
        }
      }
      context.restore()
    }
  }

}

function draw() {
  const startedAt = performance.now()
  const element = canvas.value
  const host = surface.value
  if (!element || !host) return
  const { width, height } = surfaceSize()
  if (!width || !height) return
  const ratio = window.devicePixelRatio || 1
  const physicalWidth = Math.round(width * ratio)
  const physicalHeight = Math.round(height * ratio)
  if (element.width !== physicalWidth || element.height !== physicalHeight) {
    element.width = physicalWidth
    element.height = physicalHeight
    surfaceRevision.value += 1
  }
  const context = element.getContext('2d')
  if (!context) return
  context.setTransform(ratio, 0, 0, ratio, 0, 0)
  const plot = plotBounds(width, height)
  const canvasPoint = (point: { x: number; y: number }) => ({
    x: plot.left + point.x * plot.size,
    y: plot.top + point.y * plot.size,
  })
  context.clearRect(0, 0, width, height)
  const backgroundKey = `${width}|${height}|${ratio}`
  if (backgroundCacheKey !== backgroundKey) {
    backgroundCacheKey = backgroundKey
    backgroundCache = document.createElement('canvas')
    backgroundCache.width = element.width
    backgroundCache.height = element.height
    const backgroundContext = backgroundCache.getContext('2d')!
    backgroundContext.setTransform(ratio, 0, 0, ratio, 0, 0)
    drawBackground(backgroundContext, plot)
  }
  if (backgroundCache) context.drawImage(backgroundCache, 0, 0, width, height)

  context.save()
  context.beginPath()
  context.rect(plot.left, plot.top, plot.size, plot.size)
  context.clip()

  const sizeMeters = props.dataset.mapDimensions.spaceSizeMeters
  if (props.layers.captureZones && sizeMeters && ['available', 'partial'].includes(props.dataset.captureZonesCapability.availability)) {
    const zoneLabels: Array<{ label: string; point: { x: number; y: number }; color: string }> = []
    for (const zone of props.snapshot.captureZones) {
      const point = toMapPoint(zone.center)
      if (!point || !zone.state.isEnabled || !Number.isFinite(zone.radiusMeters) || zone.radiusMeters <= 0) continue
      const center = canvasPoint(point)
      const radius = zone.radiusMeters / sizeMeters * plot.size
      if (radius <= 0 || !Number.isFinite(radius)) continue
      const ownerColor = teamColorById(zone.state.teamId)
      const invaderColor = teamColorById(zone.state.invaderTeamId)
      const occupied = zone.state.teamId !== undefined
      const capturing = zone.state.hasInvaders && !zone.state.bothInside
      context.beginPath()
      context.arc(center.x, center.y, radius, 0, Math.PI * 2)
      context.strokeStyle = `${ownerColor}${occupied ? 'd9' : '88'}`
      context.fillStyle = `${ownerColor}${occupied ? '27' : '0b'}`
      context.lineWidth = occupied ? 2 : 1.4
      context.setLineDash(occupied ? [] : [5, 4]); context.fill(); context.stroke(); context.setLineDash([])
      const progress = Math.max(0, Math.min(1, zone.state.captureProgressFraction))
      if (capturing && progress > 0) {
        context.beginPath()
        context.arc(center.x, center.y, Math.max(1, radius - 4), -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * progress)
        context.strokeStyle = invaderColor
        context.lineWidth = 3
        context.stroke()
      }
      const label = capturePointLabel(zone.objectId, zone.controlPointType)
      if (label) zoneLabels.push({ label, point: center, color: occupied ? ownerColor : '#dce5dc' })
    }
    // Draw labels after every zone shape so overlapping fills never cover them.
    context.save()
    context.font = '600 18px ui-monospace, "Cascadia Mono", monospace'
    context.textAlign = 'center'
    context.textBaseline = 'middle'
    context.lineJoin = 'round'
    for (const zone of zoneLabels) {
      context.lineWidth = 4
      context.strokeStyle = 'rgba(7, 18, 23, .95)'
      context.strokeText(zone.label, zone.point.x, zone.point.y)
      context.fillStyle = zone.color
      context.fillText(zone.label, zone.point.x, zone.point.y)
    }
    context.restore()
  }

  if (props.layers.tracks && projectionValid.value) {
    // 四分之一秒重建累计航迹；舰位、状态与其他动态图层仍逐帧更新。
    const key = `${backgroundCacheKey}|${Math.floor(props.snapshot.tSeconds * 4)}|${props.selectedObjectIds.join(',')}`
    if (trackCacheKey !== key) {
      trackCacheKey = key
      trackCache ??= document.createElement('canvas')
      if (trackCache.width !== element.width || trackCache.height !== element.height) {
        trackCache.width = element.width
        trackCache.height = element.height
      }
      const trackContext = trackCache.getContext('2d')!
      trackContext.setTransform(ratio, 0, 0, ratio, 0, 0)
      trackContext.clearRect(0, 0, width, height)
      trackContext.save()
      trackContext.beginPath(); trackContext.rect(plot.left, plot.top, plot.size, plot.size); trackContext.clip()
      drawTracks(trackContext, plot, Math.floor(props.snapshot.tSeconds * 4) / 4)
      trackContext.restore()
    }
    if (trackCache) context.drawImage(trackCache, 0, 0, width, height)
  }

  if (props.layers.relations) {
    for (const marker of deathMarkers.value) {
      if (marker.event.tSeconds > props.snapshot.tSeconds || !marker.actorPoint) continue
      const from = canvasPoint(marker.actorPoint)
      const to = canvasPoint(marker.point)
      const angle = Math.atan2(to.y - from.y, to.x - from.x)
      const headLength = 8
      context.beginPath()
      context.moveTo(from.x, from.y)
      context.lineTo(to.x, to.y)
      const ownInvolved = marker.actorRoster?.isOwnShip || marker.roster.isOwnShip
      context.strokeStyle = ownInvolved ? '#c5a0e8e8' : '#9e80b477'
      context.lineWidth = ownInvolved ? 1.8 : 1
      context.setLineDash([6, 4])
      context.stroke()
      context.setLineDash([])
      context.beginPath()
      context.moveTo(to.x, to.y)
      context.lineTo(to.x - headLength * Math.cos(angle - Math.PI / 6), to.y - headLength * Math.sin(angle - Math.PI / 6))
      context.lineTo(to.x - headLength * Math.cos(angle + Math.PI / 6), to.y - headLength * Math.sin(angle + Math.PI / 6))
      context.closePath()
      context.fillStyle = ownInvolved ? '#c5a0e8' : '#9e80b477'
      context.fill()
    }
  }

  if (props.layers.smoke && props.dataset.smokeCapability.availability !== 'unavailable' && props.dataset.smokeCapability.availability !== 'unknown') {
    for (const smoke of props.snapshot.activeSmoke) {
      const geometry = smoke.geometrySamples.at(-1)?.points
      const center = smoke.centerSamples.at(-1)?.position
      // 上游 renderer.rs 对 points 的每一真实烟团中心应用同一已观测半径。
      const centers = geometry?.length ? geometry : center ? [center] : []
      for (const position of centers) {
        const point = toMapPoint(position)
        if (!point) continue
        const mapped = canvasPoint(point)
        const radius = smoke.radiusMeters && sizeMeters ? smoke.radiusMeters / sizeMeters * plot.size : undefined
        if (!radius || radius <= 0) {
          context.beginPath(); context.arc(mapped.x, mapped.y, 2, 0, Math.PI * 2)
          context.fillStyle = '#b6c1b9'; context.fill()
          continue
        }
        const cloud = context.createRadialGradient(mapped.x, mapped.y, radius * .1, mapped.x, mapped.y, radius)
        cloud.addColorStop(0, 'rgba(237, 241, 231, .74)')
        cloud.addColorStop(.65, 'rgba(215, 226, 214, .56)')
        cloud.addColorStop(1, 'rgba(197, 216, 201, .16)')
        context.beginPath(); context.arc(mapped.x, mapped.y, radius, 0, Math.PI * 2)
        context.fillStyle = cloud; context.fill()
        context.strokeStyle = 'rgba(225, 237, 218, .78)'; context.lineWidth = 1; context.stroke()
      }
    }
  }

  if (props.layers.radar && sizeMeters && !['unavailable', 'unknown'].includes(props.dataset.radarCapability.availability)) {
    for (const ship of props.snapshot.ships) {
      if (!['observed', 'minimap_visible', 'interpolated'].includes(ship.position.state)) continue
      const point = toMapPoint(ship.position.position)
      if (!point) continue
      const mapped = canvasPoint(point)
      for (const radar of ship.activeRadars) {
        const kind = radar.kind.trim().replace(/^Known\((.+)\)$/i, '$1').toLowerCase()
        if (kind !== 'radar') continue
        const rangeSource = radar.rangeSource?.trim().toLowerCase()
        if (!Number.isFinite(radar.rangeMeters) || !radar.rangeMeters || radar.rangeMeters <= 0 || !rangeSource || rangeSource.startsWith('unknown') || rangeSource.startsWith('unavailable')) continue
        const owner = rosterById.value.get(ship.objectId)
        const color = factionColor(owner)
        const radius = radar.rangeMeters / sizeMeters * plot.size
        if (!Number.isFinite(radius) || radius <= 0) continue
        context.beginPath()
        context.arc(mapped.x, mapped.y, radius, 0, Math.PI * 2)
        context.save()
        context.globalAlpha = 0.1
        context.fillStyle = color
        context.fill()
        context.globalAlpha = 0.72
        context.strokeStyle = color
        context.lineWidth = 1.2
        context.stroke()
        context.restore()
      }
    }
  }

  if (props.layers.shellSalvos && ['available', 'partial'].includes(props.dataset.shellSalvosCapability.availability)) {
    // 逐发绘制：每发用自己的起点、终点与结束时刻（观测落弹或名义估算），
    // 不把整轮最晚命中时刻套给同轮全部炮弹。
    const drawSalvoTrace = (
      origin: ReturnType<typeof toMapPoint>,
      end: ReturnType<typeof toMapPoint>,
      startSeconds: number,
      endSeconds: number,
      traceColor: string,
      secondary: boolean,
    ) => {
      if (!origin || !end) return
      const mappedOrigin = canvasPoint(origin)
      const mappedEnd = canvasPoint(end)
      const trace = movingShellTrace(mappedOrigin, mappedEnd, startSeconds, endSeconds, props.snapshot.tSeconds)
      if (!trace || Math.hypot(trace.head.x - trace.tail.x, trace.head.y - trace.tail.y) < 0.25) return
      context.beginPath()
      context.moveTo(trace.tail.x, trace.tail.y)
      context.lineTo(trace.head.x, trace.head.y)
      context.strokeStyle = traceColor
      context.save()
      context.lineWidth = secondary ? 1 : 2
      if (secondary) context.setLineDash([2, 2])
      context.lineCap = 'round'
      context.shadowColor = traceColor
      context.shadowBlur = secondary ? 0 : 3
      context.stroke()
      context.shadowBlur = 0
      context.beginPath()
      context.arc(trace.head.x, trace.head.y, secondary ? 0.9 : 1.6, 0, Math.PI * 2)
      context.fillStyle = traceColor
      context.fill()
      context.restore()
    }
    for (const salvo of props.snapshot.activeShellSalvos) {
      const owner = props.dataset.roster.find((entry) => entry.objectId === salvo.ownerObjectId)
      const traceColor = owner ? teamColor(owner) : '#a5b5ad'
      if (salvo.shots && salvo.shots.length > 0) {
        for (const shot of salvo.shots) {
          const end = shellShotEnd({
            nominalEndSeconds: shot.nominalEndSeconds,
            aim: toMapPoint(shot.aim),
            observedImpactSeconds: shot.observedImpactSeconds,
            observedImpactPoint: toMapPoint(shot.observedImpactPoint),
            estimatedEndSeconds: shot.estimatedEndSeconds,
          })
          if (props.snapshot.tSeconds >= end.endSeconds) continue
          drawSalvoTrace(
            toMapPoint(shot.origin),
            end.point,
            salvo.startSeconds,
            end.endSeconds,
            traceColor,
            salvo.weaponKind === 'secondary',
          )
        }
        continue
      }
      // 旧数据集没有逐发字段：回退到整轮 origin → aim 的名义投影。
      drawSalvoTrace(
        toMapPoint(salvo.origin),
        toMapPoint(salvo.aim),
        salvo.startSeconds,
        salvo.nominalEndSeconds,
        traceColor,
        salvo.weaponKind === 'secondary',
      )
    }
  }

  if (props.layers.torpedoes && ['available', 'partial'].includes(props.dataset.torpedoesCapability.availability)) {
    for (const torpedo of props.snapshot.activeTorpedoes) {
      let previous: { point: { x: number; y: number }; tSeconds: number } | undefined
      for (const sample of torpedo.samples) {
        const point = toMapPoint(sample.position)
        if (!point) { previous = undefined; continue }
        const mapped = canvasPoint(point)
        if (previous && sample.tSeconds - previous.tSeconds <= 5) {
          context.beginPath()
          const previousMapped = canvasPoint(previous.point)
          context.moveTo(previousMapped.x, previousMapped.y)
          context.lineTo(mapped.x, mapped.y)
          context.strokeStyle = '#ae7442c0'
          context.lineWidth = 1.5
          context.setLineDash([2, 3]); context.stroke(); context.setLineDash([])
        }
        previous = { point, tSeconds: sample.tSeconds }
      }
      const last = torpedo.samples.at(-1)
      const point = last ? toMapPoint(last.position) : undefined
      if (point) {
        const mapped = canvasPoint(point)
        context.beginPath()
        context.arc(mapped.x, mapped.y, 2.8, 0, Math.PI * 2)
        context.fillStyle = '#ae7442'
        context.fill()
      }
    }
  }

  if (props.layers.planes && ['available', 'partial'].includes(props.dataset.planesCapability.availability)) {
    for (const plane of props.snapshot.activePlanes) {
      if (!plane.activeIntervals.length) continue
      const owner = props.dataset.roster.find((entry) => entry.objectId === plane.ownerObjectId)
      const color = factionColor(owner)
      for (const segment of plane.segments) {
        const points = segment.map((sample) => toMapPoint(sample.position))
        if (points.length < 2 || points.some((point) => !point)) continue
        context.beginPath()
        points.forEach((point, index) => {
          const mapped = canvasPoint(point!)
          if (index === 0) context.moveTo(mapped.x, mapped.y)
          else context.lineTo(mapped.x, mapped.y)
        })
        context.save()
        context.globalAlpha = 0.42
        context.strokeStyle = color
        context.lineWidth = 1
        context.setLineDash([4, 3]); context.stroke(); context.setLineDash([])
        context.restore()
      }

      // Mark only a position observed during the currently active interval.
      // A renewed activity period must not inherit a stale plane location.
      const latestSample = latestActivePlaneSample(plane.segments, plane.activeIntervals, props.snapshot.tSeconds)
      const latestPosition = latestSample ? toMapPoint(latestSample.position) : undefined
      if (latestPosition) {
        const mapped = canvasPoint(latestPosition)
        // D22.M6：官方类别图标优先；未映射／加载失败／vector 模式回退既有自绘机形。
        const officialIcon = planeOfficialIcon(plane)
        const iconImage = officialIcon ? planeIconImage(officialIcon.filename, officialIcon.src) : undefined
        const tintedIcon = iconImage ? tintedPlaneIcon(iconImage, color) : undefined
        if (tintedIcon) {
          context.save()
          context.drawImage(tintedIcon, mapped.x - PLANE_ICON_SIZE / 2, mapped.y - PLANE_ICON_SIZE / 2, PLANE_ICON_SIZE, PLANE_ICON_SIZE)
          context.restore()
        } else {
        context.save()
          context.fillStyle=color
          context.fillText('机',mapped.x,mapped.y)
          context.restore()
        }
      }
    }
  }

  context.restore()

  for (const score of props.snapshot.scores) {
    const index = props.snapshot.scores.indexOf(score)
    context.fillStyle = score.team === 'friendly' ? '#66c0b8' : score.team === 'enemy' ? '#ee8c77' : '#aab7b1'
    context.fillRect(plot.left + index * 8, Math.min(height - 7, plot.top + plot.size + 5), 5, 3)
  }
  recordMapDraw(performance.now() - startedAt, props.snapshot.tSeconds)
  if (!firstFrameDrawn) {
    firstFrameDrawn = true
    emit('ready')
  }
}

function selectBackground(event: MouseEvent) {
  if (event.target === canvas.value || event.target === surface.value) emit('clearSelection')
}

/**
 * 舰位标记定位样式。
 *
 * 沉船（`sunk`）一律不参与本舰／选中的层级抬升：内联 z-index 在 DOM 里优先于
 * 样式表，因此必须在这里钳制，才能保证任何状态下沉船都低于全部活舰（D20.M1）。
 */
function pointStyle(point: { x: number; y: number }, roster?: RosterEntry, options: { sunk?: boolean } = {}) {
  const { width, height } = surfaceSize()
  const plot = plotBounds(width, height)
  const selected = roster ? props.selectedObjectIds.includes(roster.objectId) : false
  const zIndex = options.sunk
    ? undefined
    : selected ? (roster?.isOwnShip ? 50 : 40) : roster?.isOwnShip ? 30 : undefined
  return {
    left: `${plot.left + point.x * plot.size}px`,
    top: `${plot.top + point.y * plot.size}px`,
    ...(zIndex === undefined ? {} : { zIndex: String(zIndex) }),
  }
}

function sunkTitle(marker: SunkMarker): string {
  const lastKnown = marker.lastObservedSeconds === undefined
    ? ''
    : ` · ${strings.lastObservedAt} ${formatReplayTime(marker.lastObservedSeconds)}`
  return `${accessibleShipLabel(marker.roster)} · ${strings.eventKindKill} ${formatReplayTime(marker.event.tSeconds)}${lastKnown}`
}

function lastObservedLabel(seconds: number | undefined): string {
  return seconds === undefined ? strings.unknownValue : formatReplayTime(seconds)
}

function toggleExpanded() {
  expanded.value = !expanded.value
}

function handleExpandedKey(event: KeyboardEvent) {
  if (event.key === 'Escape' && expanded.value) {
    event.preventDefault()
    toggleExpanded()
  }
}

watch(() => props.snapshot, draw, { flush: 'post' })
watch(() => [Object.values(props.layers).join(','), props.selectedObjectIds.join(',')], draw, { flush: 'post' })
// D22.M6：官方飞机图标异步加载完成后补画一次（加载失败同样触发，以便回退自绘）。
watch(planeIconRevision, () => draw(), { flush: 'post' })
watch(() => props.dataset, () => {
  trackCacheKey = ''; backgroundCacheKey = ''
  draw()
}, { flush: 'post' })
watch(expanded, async (isExpanded, wasExpanded) => {
  if (isExpanded) {
    previousBodyOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    await nextTick()
    expandButton.value?.focus()
  } else if (wasExpanded) {
    document.body.style.overflow = previousBodyOverflow
    await nextTick()
    emit('focusExpandTrigger')
  }
}, { flush: 'post' })
onMounted(() => {
  draw()
  window.addEventListener('keydown', handleExpandedKey)
  if (surface.value && 'ResizeObserver' in window) {
    resizeObserver = new ResizeObserver(draw)
    resizeObserver.observe(surface.value)
  } else {
    window.addEventListener('resize', draw)
  }
})
onUnmounted(() => {
  resizeObserver?.disconnect()
  window.removeEventListener('resize', draw)
  window.removeEventListener('keydown', handleExpandedKey)
  if (expanded.value) document.body.style.overflow = previousBodyOverflow
})
</script>

<template>
  <Teleport to="body" :disabled="!expanded">
  <div class="map-shell" :class="{ 'map-shell--expanded': expanded }">
    <div v-if="expanded" class="map-meta-line">
      <span class="map-expanded-clock">{{ formatReplayTime(snapshot.tSeconds) }} <small>{{ strings.mapExpandedHint }}</small></span>
    </div>
    <button v-if="expanded" ref="expandButton" type="button" class="map-expand-button map-expand-button--overlay" :aria-label="strings.mapCollapse" :aria-pressed="true" @click="toggleExpanded">
      <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 6h4V2m8 4h-4V2M6 14v-4H2m8 4v-4h4" /></svg>
      {{ strings.mapCollapse }}
    </button>
    <div ref="surface" class="map-surface" @click="selectBackground">
      <img v-if="terrainUrl" class="map-terrain" :src="terrainUrl" :style="terrainStyle" alt="" aria-hidden="true" @load="onTerrainLoaded" @error="onTerrainError" />
      <canvas ref="canvas" class="map-canvas" :aria-label="terrainLoaded ? strings.mapTerrainLoaded : strings.mapFallback"></canvas>
      <div v-if="mapNotice" class="map-notice">{{ mapNotice }}</div>
      <button
        v-for="marker in plottedShips"
        :key="marker.roster.objectId"
        class="map-vessel"
        :class="[`map-vessel--${marker.state.position.state}`, `map-vessel--${marker.roster.team}`, { 'map-vessel--selected': selectedObjectIds.includes(marker.roster.objectId), 'map-vessel--own': marker.roster.isOwnShip, 'map-vessel--detected': shipDetected(marker.roster, marker.state), 'map-vessel--not-detected': friendlyShipNotDetected(marker.roster, marker.state) }]"
        :style="pointStyle(marker.point, marker.roster)"
        :data-heading-source="marker.state.heading?.source"
        :data-heading-degrees="shipDirection(marker.roster.objectId)"
        :title="shipMarkerTitle(marker)"
        :aria-label="`${accessibleShipLabel(marker.roster)} · ${marker.roster.team === 'friendly' ? strings.friendly : marker.roster.team === 'enemy' ? strings.enemy : strings.unknownTeam}${marker.activeConsumables.length ? ` · ${consumableSummary(marker.activeConsumables)}` : ''}`"
        @click.stop="emit('selectObject', marker.roster.objectId)"
      >
        <ShipSymbol :ship-class="marker.roster.shipClass" :team="marker.roster.team" :selected="selectedObjectIds.includes(marker.roster.objectId)" :own="marker.roster.isOwnShip" :direction="shipDirection(marker.roster.objectId)" :last-known="marker.state.position.state === 'last_known'" :detected="shipDetected(marker.roster, marker.state)" />
        <span v-if="visibleConsumables(marker.activeConsumables).length" class="map-vessel__consumables" aria-hidden="true">
          <span
            v-for="consumable in visibleConsumables(marker.activeConsumables)"
            :key="`${consumable.kind}-${consumable.startSeconds}`"
            class="map-consumable-icon"
            :class="`map-consumable-icon--${consumablePresentation(consumable.kind).iconKind}`"
            :style="{ color: consumableIconColor(consumable.kind) }"
            :title="consumableLabel(consumable.kind)"
          >
            <img
              v-if="consumableOfficialIcon(consumable.kind)"
              class="map-consumable-icon__image"
              :src="consumableOfficialIcon(consumable.kind)!.src"
              :alt="consumableLabel(consumable.kind)"
              @error="markConsumableIconFailed(consumable.kind)"
            />
            <svg v-else viewBox="0 0 16 16" focusable="false">
              <g v-if="consumablePresentation(consumable.kind).iconKind === 'radar'" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round">
                <circle cx="8" cy="8" r="5.7" /><path d="M8 2.3V8l4.1-3.8M3.2 11.3a5.7 5.7 0 0 0 9.6 0" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'hydroacoustic'" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round">
                <path d="M3 5.2a4.2 4.2 0 0 1 0 5.6M5.7 3.3a7 7 0 0 1 0 9.4M8.4 1.8a9.3 9.3 0 0 1 0 12.4M11.2 4.2a5.2 5.2 0 0 1 0 7.6" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'speed'" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
                <path d="M2.5 4.2h6M1.5 8h8M2.5 11.8h6M9.4 3.2 14 8l-4.6 4.8" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'smoke'" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round">
                <path d="M3 11.8h9a2 2 0 0 0 .2-4 3.4 3.4 0 0 0-6.4-1.2A2.6 2.6 0 0 0 3 11.8Z" /><path d="M5 3.1c.6.6.6 1.2 0 1.8M9 2.2c.6.7.6 1.4 0 2.1" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'repair'" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round">
                <circle cx="8" cy="8" r="6" /><path d="M8 4.4v7.2M4.4 8h7.2" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'damage-control'" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round">
                <path d="M8 1.8 13 3.7v3.7c0 3.1-2 5.3-5 6.8-3-1.5-5-3.7-5-6.8V3.7L8 1.8Z" /><path d="m5.1 8.1 1.8 1.8 4-4" />
              </g>
              <g v-else-if="['fighter', 'spotter'].includes(consumablePresentation(consumable.kind).iconKind)" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round" stroke-linecap="round">
                <path d="m8 1.6 1.1 4.1 5 2.3v1.2l-5-.7v3.1l1.9 1.2v.9L8 13l-3  .7v-.9l1.9-1.2V8.5l-5 .7V8l5-2.3L8 1.6Z" />
                <path v-if="consumablePresentation(consumable.kind).iconKind === 'spotter'" d="M2 3.1 4.4 4M14 3.1 11.6 4" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'reload'" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round">
                <path d="M12.8 6A5.2 5.2 0 0 0 3.6 4.2L2.2 5.5M2.2 2.8v2.7h2.7M3.2 10a5.2 5.2 0 0 0 9.2 1.8l1.4-1.3m0 2.7v-2.7h-2.7" />
              </g>
              <g v-else-if="consumablePresentation(consumable.kind).iconKind === 'defensive-aa'" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round">
                <circle cx="8" cy="8" r="2" /><path d="M8 1.6v2M8 12.4v2M1.6 8h2M12.4 8h2M3.5 3.5l1.4 1.4m4.2 4.2 1.4 1.4m2-7-1.4 1.4m-4.2 4.2-1.4 1.4" />
              </g>
            </svg>
          </span>
        </span>
        <span v-if="labelStyle(marker.roster.objectId)" class="map-vessel__label" :class="{ 'map-vessel__label--empty': !shipNames && !playerNames }" :style="labelStyle(marker.roster.objectId)">
          <span v-if="shipNames" class="map-vessel__name map-vessel__name--ship">{{ marker.roster.shipName || strings.shipNameUnknown }}</span>
          <span v-if="playerNames" class="map-vessel__name map-vessel__name--player">{{ marker.roster.playerName || strings.playerUnknown }}</span>
        </span>
      </button>
      <button
        v-for="marker in visibleSunkMarkers"
        :key="`sunk-${marker.event.eventId}`"
        class="map-vessel map-vessel--sunk"
        :class="[`map-vessel--${marker.roster.team}`, { 'map-vessel--selected': selectedObjectIds.includes(marker.roster.objectId), 'map-vessel--own': marker.roster.isOwnShip, 'map-vessel--own-kill': marker.actorRoster?.isOwnShip || marker.roster.isOwnShip }]"
        :style="pointStyle(marker.point, marker.roster, { sunk: true })"
        :data-position-source="marker.positionSource"
        :data-related-position-source="marker.actorPositionSource"
        :data-heading-source="marker.headingSource"
        :data-heading-degrees="marker.direction"
        :title="sunkTitle(marker)"
        :aria-label="sunkTitle(marker)"
        @click.stop="emit('selectObject', marker.roster.objectId)"
      >
        <ShipSymbol :ship-class="marker.roster.shipClass" :team="marker.roster.team" :selected="selectedObjectIds.includes(marker.roster.objectId)" :own="marker.roster.isOwnShip" :direction="marker.direction" sunk />
        <span v-if="labelStyle(marker.roster.objectId)" class="map-vessel__label" :class="{ 'map-vessel__label--empty': !shipNames && !playerNames }" :style="labelStyle(marker.roster.objectId)">
          <span v-if="shipNames" class="map-vessel__name map-vessel__name--ship">{{ marker.roster.shipName || strings.shipNameUnknown }}</span>
          <span v-if="playerNames" class="map-vessel__name map-vessel__name--player">{{ marker.roster.playerName || strings.playerUnknown }}</span>
        </span>
      </button>

      <div v-if="battleResult" class="map-battle-result" :class="`map-battle-result--${battleResult.tone}`" role="status">{{ battleResult.text }}</div>
      <button v-if="ended" type="button" class="own-review__settlement-link map-settlement" @click.stop="emit('settlement')">{{ strings.ownReviewGoSettlement }}</button>
    </div>
    <div class="map-footline">
      <div class="map-legend" role="group" :aria-label="strings.mapLegend">
        <span><i class="map-legend__marker map-legend__marker--friendly"></i>{{ strings.friendly }}</span>
        <span><i class="map-legend__marker map-legend__marker--enemy"></i>{{ strings.enemy }}</span>
        <span><i class="map-legend__marker map-legend__marker--own"></i>{{ strings.mapOwnTrack }}</span>
      </div>
      <div v-if="scaleBarStyle" class="map-scale" :aria-label="`${strings.mapScale} ${scaleDistanceLabel}`">
        <span>{{ scaleDistanceLabel }}</span><i :style="scaleBarStyle"></i>
      </div>
      <span>{{ strings.mapOwnTrackSpeedHint }}</span>
      <template v-if="layers.shellSalvos">
        <span class="map-shell-key"><i />{{ strings.mapMainBattery }}</span>
        <span class="map-shell-key map-shell-key--secondary"><i />{{ strings.mapSecondaryBattery }}</span>
      </template>
      <span v-if="!terrainLoaded">{{ strings.mapFallback }}</span>
    </div>
  </div>
  </Teleport>
</template>

<style scoped>
.map-settlement {
  position: absolute;
  z-index: 31;
  left: 50%;
  top: min(calc(50% + clamp(36px, 7vh, 78px)), 100% - 40px);
  transform: translateX(-50%);
  white-space: nowrap;
}
.map-battle-result {
  position: absolute;
  inset: 0;
  z-index: 30;
  display: grid;
  place-items: center;
  pointer-events: none;
  color: #ebddd0;
  font-family: "Microsoft YaHei UI", "PingFang SC", sans-serif;
  font-size: clamp(44px, min(9vw, 11vh), 116px);
  font-weight: 900;
  letter-spacing: .14em;
  padding-left: .14em;
  text-shadow: 0 2px 3px #09171c, 0 0 24px #09171c;
}
.map-battle-result--win { color: #f6d783; }
.map-battle-result--loss { color: #ff8d7d; }
.map-shell-key { display: inline-flex; gap: 5px; align-items: center; }
.map-shell-key i { width: 14px; border-top: 2px solid currentColor; }
.map-shell-key--secondary i { border-top: 1px dashed currentColor; }

.map-vessel__consumables { position: absolute; z-index: 2; top: calc(100% - 1px); left: 50%; display: flex; gap: 1px; transform: translateX(-50%); pointer-events: none; }
/* D22.M4：官方／自绘消耗品图标去掉圆底与边框，图标本体放大到 18px。 */
.map-consumable-icon { display: grid; width: 18px; height: 18px; flex: 0 0 18px; place-items: center; border: 0; border-radius: 0; background: none; box-shadow: none; color: #c8ddd3; }
.map-consumable-icon svg { display: block; width: 18px; height: 18px; overflow: visible; }
/* 官方消耗品 PNG 与自绘图标同尺寸；具体类型颜色由 consumableIconColor() 以内联样式给出。 */
.map-consumable-icon__image { display: block; width: 18px; height: 18px; object-fit: contain; }
.map-shell--expanded { position: fixed; z-index: 1000; inset: 0; display: grid; grid-template-rows: 42px minmax(0, 1fr) auto; align-content: stretch; gap: 4px; padding: 6px 16px 10px; min-height: 0; background: #0b1c25; }
.map-shell--expanded .map-meta-line { width: 100%; min-height: 36px; justify-content: flex-start; margin: 0; border-bottom: 1px solid #29434c; font-size: 12px; }
.map-shell--expanded .map-expand-button--overlay { position: absolute; top: 6px; right: 16px; z-index: 1; }
.map-shell--expanded .map-surface { width: min(calc(100dvh - 112px), calc(100vw - 32px)); height: auto; max-width: 100%; max-height: 100%; min-height: 0; }
.map-shell--expanded .map-footline { justify-self: center; width: min(1100px, 100%); margin: 0; padding-top: 4px; }
.map-expanded-clock { color: #d5c28f; font: 14px var(--mono); }
.map-expanded-clock small { margin-left: 14px; color: #92a9a0; font: 10px var(--sans); }
</style>
