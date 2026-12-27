import type {
  BattleEvent,
  CaptureZoneAtTime,
  Point2D,
  ReplayDataset,
  RosterEntry,
  TrackSample,
  TrackSegment,
} from './types'
import { querySnapshot } from './history'
import { isSupportedProjection, projectPosition } from './projection'

export interface LocalFigureInput {
  dataset: ReplayDataset
  tSeconds: number
  width: number
  height: number
  /** 与播放台图层开关同名的子集。 */
  layers: { tracks: boolean; kills: boolean; objectives: boolean; relations: boolean; captureZones: boolean }
  nameMode: 'ship' | 'player' | 'off'
  mapDisplayName: string
  /** 包内底图是否可用（不可用则画网格底并标注）。 */
  terrainAvailable: boolean
  /** 本舰 objectId，可选。 */
  ownObjectId?: string
}

export type FigurePrimitive =
  | { kind: 'rect'; x: number; y: number; width: number; height: number; fill: string; stroke?: string }
  | { kind: 'line'; x1: number; y1: number; x2: number; y2: number; stroke: string; width: number; dash?: number[] }
  | { kind: 'circle'; x: number; y: number; radius: number; stroke?: string; fill?: string; width?: number }
  | { kind: 'polygon'; points: Array<[number, number]>; fill?: string; stroke?: string; width?: number }
  | { kind: 'text'; x: number; y: number; text: string; fill: string; size: number; align?: 'left' | 'center' | 'right'; weight?: number }
  | { kind: 'image'; x: number; y: number; width: number; height: number; asset: 'terrain' }

export interface LocalFigure {
  width: number
  height: number
  /**
   * 供报告/断言使用的统计：
   * `tracks` 画出的航迹段数、`ships` 画出的舰位标记数、`sunk` 沉没 ✕ 数、
   * `events` 画出的击沉＋占点事件数、`zones` 画出的占点区数。
   */
  stats: { tracks: number; ships: number; sunk: number; events: number; zones: number }
  primitives: FigurePrimitive[]
}

interface FigureLayout {
  left: number
  top: number
  size: number
}

interface CanvasPoint {
  x: number
  y: number
}

/** 占点区归属；颜色与图例都按这四类区分。 */
type CaptureZoneOwnership = 'friendly' | 'enemy' | 'contested' | 'unowned'

/** 图例条目键；只在确实画出了对应图元时才列出。 */
type LegendKey = 'friendly' | 'enemy' | 'own' | 'lastKnown' | 'sunk'

/** 地图正方形四周的最小留边（像素）。 */
const MAP_MARGIN_PX = 24
/** 战术网格等分数：4×4。 */
const GRID_DIVISIONS = 4
/** 海面底色，与播放台深蓝黑保持一致。 */
const SEA_COLOR = '#0b1a22'
const GRID_COLOR = '#17333d'
const MAP_FRAME_COLOR = '#2c4f57'
const TRACK_COLOR = '#5d8387'
const FRIENDLY_COLOR = '#68aaa0'
const ENEMY_COLOR = '#c47769'
const OWN_SHIP_COLOR = '#d2b477'
const UNKNOWN_TEAM_COLOR = '#aab7b1'
const OBJECTIVE_COLOR = '#9fc7a8'
const LABEL_COLOR = '#d7e3e0'
const MUTED_TEXT_COLOR = '#8ea6aa'
const WARNING_COLOR = '#e0c07a'
const TERRAIN_MISSING_TEXT = '地图暂不可用，当前显示网格'
/**
 * D30 TP22.3／R1／D35：成品图脚注只保留「当前时刻简图 + 图示截至时刻」。
 *
 * 参数必须是 `querySnapshot` 钳制后的 `snapshot.tSeconds`：图上的航迹、事件与当前时刻
 * 都裁到该时刻，所以脚注只能写「图示截至」，不能把整段回放的 `recordedEndSeconds`
 * 写成图面覆盖范围，否则会暗示已经画出未来。D35 起不再写「回放记录者视角」来源标识。
 */
function captionText(tSeconds: number): string {
  return `当前时刻简图 · 图示截至 ${formatClock(tSeconds)}`
}
const CAPTURE_ZONE_COLORS: Record<CaptureZoneOwnership, string> = {
  friendly: FRIENDLY_COLOR,
  enemy: ENEMY_COLOR,
  contested: '#d2b477',
  unowned: MUTED_TEXT_COLOR,
}
/** 舰位三角尺寸（像素）。 */
const SHIP_NOSE_PX = 7
const SHIP_TAIL_PX = 4.5
const SHIP_HALF_WIDTH_PX = 4
/** 失去观测的空心圆半径（像素）。 */
const LAST_KNOWN_RADIUS_PX = 5
/** 沉没 ✕ 的半径（像素）。 */
const SUNK_CROSS_RADIUS_PX = 5
/** 已发生事件标记的半径／半边长（像素）。 */
const EVENT_MARKER_RADIUS_PX = 4
const OBJECTIVE_MARKER_SIZE_PX = 6
/** 占点区半径缺失或不可信时的最小标记半径（像素）；位置仍来自真实 center。 */
const CAPTURE_ZONE_FALLBACK_RADIUS_PX = 6

/**
 * 地图正方形区域：居中放置，四周至少留 `MAP_MARGIN_PX`。
 *
 * 画布不是正方形时正方形仍居中，长边两侧留白多于 24px；地图几何本身不变形。
 */
function figureLayout(width: number, height: number): FigureLayout {
  const size = Math.max(1, Math.min(width, height) - MAP_MARGIN_PX * 2)
  return { left: (width - size) / 2, top: (height - size) / 2, size }
}

/** 世界坐标 → 画布坐标；投影不支持或越界时返回 undefined，绝不回退到 (0, 0)。 */
function projectToCanvas(
  dataset: ReplayDataset,
  position: Point2D | undefined,
  layout: FigureLayout,
): CanvasPoint | undefined {
  if (!position) return undefined
  const normalized = projectPosition(position, dataset.mapDimensions, dataset.metadata.projection)
  if (!normalized) return undefined
  return {
    x: layout.left + normalized.x * layout.size,
    y: layout.top + normalized.y * layout.size,
  }
}

function isOwnShip(entry: RosterEntry, ownObjectId: string | undefined): boolean {
  return entry.isOwnShip || (ownObjectId !== undefined && entry.objectId === ownObjectId)
}

/** 阵营色；本舰优先于阵营色，未知阵营用中性色而不是猜测。 */
function shipColor(entry: RosterEntry, ownObjectId: string | undefined): string {
  if (isOwnShip(entry, ownObjectId)) return OWN_SHIP_COLOR
  if (entry.team === 'friendly') return FRIENDLY_COLOR
  if (entry.team === 'enemy') return ENEMY_COLOR
  return UNKNOWN_TEAM_COLOR
}

/** 按名称开关取舰名／玩家名；关闭或缺失即不画名称，不用 objectId 顶替。 */
function shipLabel(entry: RosterEntry, nameMode: LocalFigureInput['nameMode']): string | undefined {
  if (nameMode === 'off') return undefined
  const raw = nameMode === 'ship' ? entry.shipName : entry.playerName
  const name = raw?.trim()
  return name ? name : undefined
}

/** `mm:ss`；时间换算只用 Math.floor，不引入额外依赖。 */
function formatClock(tSeconds: number): string {
  const seconds = Math.max(0, Math.floor(tSeconds))
  const minutes = Math.floor(seconds / 60)
  return `${String(minutes).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`
}

/**
 * 每格公里数：地图边长除以 4。
 *
 * 只有投影受支持且 `spaceSizeMeters` 为正数时才给出比例尺；缺尺寸不猜、不写死。
 */
function gridCellKilometers(dataset: ReplayDataset): number | undefined {
  const meters = dataset.mapDimensions.spaceSizeMeters
  if (meters === undefined || !Number.isFinite(meters) || meters <= 0) return undefined
  if (!isSupportedProjection(dataset.metadata.projection)) return undefined
  const kilometers = meters / 1000 / GRID_DIVISIONS
  return Number.isFinite(kilometers) && kilometers > 0 ? kilometers : undefined
}

function kilometersLabel(kilometers: number): string {
  const rounded = Math.round(kilometers * 10) / 10
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1)
}

/**
 * 舰位三角：朝舰艏方向（罗盘角，0°=北=屏幕上方）；缺航向时固定朝上。
 *
 * 用一个三角形近似舰艏朝向，不引入额外图元类型；返回闭合前的三个顶点。
 */
function trianglePoints(center: CanvasPoint, headingDegrees: number | undefined): Array<[number, number]> {
  const radians = headingDegrees !== undefined && Number.isFinite(headingDegrees)
    ? headingDegrees * Math.PI / 180
    : 0
  const forwardX = Math.sin(radians)
  const forwardY = -Math.cos(radians)
  const rightX = Math.cos(radians)
  const rightY = Math.sin(radians)
  return [
    [center.x + forwardX * SHIP_NOSE_PX, center.y + forwardY * SHIP_NOSE_PX],
    [
      center.x - forwardX * SHIP_TAIL_PX + rightX * SHIP_HALF_WIDTH_PX,
      center.y - forwardY * SHIP_TAIL_PX + rightY * SHIP_HALF_WIDTH_PX,
    ],
    [
      center.x - forwardX * SHIP_TAIL_PX - rightX * SHIP_HALF_WIDTH_PX,
      center.y - forwardY * SHIP_TAIL_PX - rightY * SHIP_HALF_WIDTH_PX,
    ],
  ]
}

/**
 * 单段航迹：只取 `tSeconds` 及之前的采样，逐对相邻采样画 `line`。
 *
 * 采样先按时间排序；无法投影的采样会**切断**航迹，不跨越缺口连线（不补 0、不落到原点）。
 * 任何连续可投影段不足 2 点就不画。
 */
function trackPrimitives(
  dataset: ReplayDataset,
  segment: TrackSegment,
  layout: FigureLayout,
  tSeconds: number,
): FigurePrimitive[] {
  const samples = segment.samples
    .filter((sample) => sample.tSeconds <= tSeconds)
    .sort((left, right) => left.tSeconds - right.tSeconds)
  const runs: CanvasPoint[][] = []
  let run: CanvasPoint[] = []
  for (const sample of samples) {
    const point = projectToCanvas(dataset, sample.position, layout)
    if (!point) {
      if (run.length) runs.push(run)
      run = []
      continue
    }
    run.push(point)
  }
  if (run.length) runs.push(run)

  // TrackSourceDto 只有 world_position / minimap_vision：世界观测画实线，其余（小地图观测）虚线。
  const dash = segment.source === 'world_position' ? undefined : [6, 6]
  const primitives: FigurePrimitive[] = []
  for (const points of runs) {
    if (points.length < 2) continue
    for (let index = 1; index < points.length; index += 1) {
      const from = points[index - 1]
      const to = points[index]
      primitives.push({
        kind: 'line',
        x1: from.x,
        y1: from.y,
        x2: to.x,
        y2: to.y,
        stroke: TRACK_COLOR,
        width: 1,
        ...(dash ? { dash } : {}),
      })
    }
  }
  return primitives
}

/**
 * 沉没舰的 ✕ 锚点：当前时刻已无位置，只能取截至 `tSeconds` 的最后一次航迹采样。
 *
 * 没有可用采样就返回 undefined（不伪造沉没位置）。
 */
function lastObservedTrackPoint(
  dataset: ReplayDataset,
  objectId: string,
  tSeconds: number,
  layout: FigureLayout,
): CanvasPoint | undefined {
  const history = dataset.ships.find((ship) => ship.roster.objectId === objectId)
  if (!history) return undefined
  let latest: TrackSample | undefined
  for (const segment of history.tracks) {
    for (const sample of segment.samples) {
      if (sample.tSeconds > tSeconds) continue
      if (!latest || sample.tSeconds > latest.tSeconds) latest = sample
    }
  }
  return latest ? projectToCanvas(dataset, latest.position, layout) : undefined
}

/**
 * 占点区归属：争夺优先（双方进入或存在入侵者），否则按已占方 teamId 对照名单阵营。
 * 对不上任何已知阵营时按中立处理，不从颜色或标签反推。
 */
function captureZoneOwnership(zone: CaptureZoneAtTime, dataset: ReplayDataset): CaptureZoneOwnership {
  const state = zone.state
  if (state.bothInside || state.hasInvaders) return 'contested'
  if (state.teamId === undefined) return 'unowned'
  const owner = dataset.roster.find((entry) => entry.teamId === state.teamId)
  if (owner?.team === 'friendly') return 'friendly'
  if (owner?.team === 'enemy') return 'enemy'
  return 'unowned'
}

/** 占点区像素半径：米制半径按地图边长缩放；半径不可信时用最小标记半径，不改变圆心。 */
function captureZoneRadiusPixels(
  zone: CaptureZoneAtTime,
  dataset: ReplayDataset,
  layout: FigureLayout,
): number {
  const meters = zone.radiusMeters
  const mapMeters = dataset.mapDimensions.spaceSizeMeters
  if (
    Number.isFinite(meters)
    && meters > 0
    && mapMeters !== undefined
    && Number.isFinite(mapMeters)
    && mapMeters > 0
  ) {
    const radius = meters / mapMeters * layout.size
    if (Number.isFinite(radius) && radius > 0) return radius
  }
  return CAPTURE_ZONE_FALLBACK_RADIUS_PX
}

/** 击沉事件的阵营色与名称都取自目标舰；目标缺失时退回实施者，不猜舰名。 */
function eventRoster(rosterById: Map<string, RosterEntry>, event: BattleEvent): RosterEntry | undefined {
  const objectId = event.targetObjectId ?? event.actorObjectId
  return objectId ? rosterById.get(objectId) : undefined
}

/**
 * 构建「本地播放 · 保存当前时刻」的简化图图元。
 *
 * 硬约束：
 * 1. 只读 `querySnapshot(dataset, tSeconds)` 的当前时刻值，以及截至该时刻的航迹采样与已发生事件；
 *    航迹、事件都以快照钳制后的 `tSeconds` 为上限，不读未来采样、不画未来航段。
 * 2. 未知位置不伪造：没有位置的舰不画，不补 0、不落到原点 (0, 0)。
 * 3. 纯函数：无 DOM、无网络、无时间/随机来源，可在 node 环境逐字节复现。
 */
export function buildLocalSnapshotFigure(input: LocalFigureInput): LocalFigure {
  const { dataset, width, height } = input
  const snapshot = querySnapshot(dataset, input.tSeconds)
  // 快照已把请求时刻钳制到回放区间；之后所有过滤都以它为准。
  const tSeconds = snapshot.tSeconds
  const layout = figureLayout(width, height)
  const mapLeft = layout.left
  const mapTop = layout.top
  const mapRight = layout.left + layout.size
  const mapBottom = layout.top + layout.size
  const primitives: FigurePrimitive[] = []
  const stats: LocalFigure['stats'] = { tracks: 0, ships: 0, sunk: 0, events: 0, zones: 0 }
  const legendKeys = new Set<LegendKey>()
  const zoneOwnerships = new Set<CaptureZoneOwnership>()

  // 1. 底：整幅海面底色；底图可用时追加 terrain image，否则在图下方标注不可用。
  primitives.push({ kind: 'rect', x: 0, y: 0, width, height, fill: SEA_COLOR })
  if (input.terrainAvailable) {
    primitives.push({
      kind: 'image',
      x: mapLeft,
      y: mapTop,
      width: layout.size,
      height: layout.size,
      asset: 'terrain',
    })
  } else {
    primitives.push({
      kind: 'text',
      x: mapLeft,
      y: mapBottom + 16,
      text: TERRAIN_MISSING_TEXT,
      fill: WARNING_COLOR,
      size: 12,
      align: 'left',
    })
  }

  // 2. 地图正方形区域外的留边由布局保证（居中，四周至少 24px），不需要额外图元。

  // 3. 地图框、4×4 战术网格与比例尺；缺 spaceSizeMeters 时不写比例尺文字。
  for (let index = 1; index < GRID_DIVISIONS; index += 1) {
    const offset = layout.size * index / GRID_DIVISIONS
    primitives.push({
      kind: 'line',
      x1: mapLeft + offset,
      y1: mapTop,
      x2: mapLeft + offset,
      y2: mapBottom,
      stroke: GRID_COLOR,
      width: 1,
    })
    primitives.push({
      kind: 'line',
      x1: mapLeft,
      y1: mapTop + offset,
      x2: mapRight,
      y2: mapTop + offset,
      stroke: GRID_COLOR,
      width: 1,
    })
  }
  primitives.push(
    { kind: 'line', x1: mapLeft, y1: mapTop, x2: mapRight, y2: mapTop, stroke: MAP_FRAME_COLOR, width: 1 },
    { kind: 'line', x1: mapLeft, y1: mapBottom, x2: mapRight, y2: mapBottom, stroke: MAP_FRAME_COLOR, width: 1 },
    { kind: 'line', x1: mapLeft, y1: mapTop, x2: mapLeft, y2: mapBottom, stroke: MAP_FRAME_COLOR, width: 1 },
    { kind: 'line', x1: mapRight, y1: mapTop, x2: mapRight, y2: mapBottom, stroke: MAP_FRAME_COLOR, width: 1 },
  )
  const cellKilometers = gridCellKilometers(dataset)
  if (cellKilometers !== undefined) {
    primitives.push({
      kind: 'text',
      x: mapLeft + 10,
      y: mapBottom - 12,
      text: `网格 ${GRID_DIVISIONS}×${GRID_DIVISIONS} · 每格 ${kilometersLabel(cellKilometers)} km`,
      fill: MUTED_TEXT_COLOR,
      size: 10,
      align: 'left',
    })
  }

  // 4. 航迹：逐段只取截至当前时刻的采样。
  if (input.layers.tracks) {
    for (const ship of dataset.ships) {
      const segments = [...ship.tracks].sort((left, right) => left.startSeconds - right.startSeconds)
      for (const segment of segments) {
        const lines = trackPrimitives(dataset, segment, layout, tSeconds)
        if (!lines.length) continue
        primitives.push(...lines)
        stats.tracks += 1
      }
    }
  }

  // 5. 当前舰位：三角／空心圆／沉没 ✕，颜色按本舰与阵营区分。
  const snapshotByObjectId = new Map(snapshot.ships.map((ship) => [ship.objectId, ship] as const))
  const rosterById = new Map(dataset.roster.map((entry) => [entry.objectId, entry] as const))
  const ownObjectId = input.ownObjectId
  for (const entry of dataset.roster) {
    const state = snapshotByObjectId.get(entry.objectId)
    if (!state) continue
    const color = shipColor(entry, ownObjectId)

    if (state.position.state === 'dead') {
      const anchor = projectToCanvas(dataset, state.position.position, layout)
        ?? lastObservedTrackPoint(dataset, entry.objectId, tSeconds, layout)
      if (!anchor) continue
      primitives.push(
        {
          kind: 'line',
          x1: anchor.x - SUNK_CROSS_RADIUS_PX,
          y1: anchor.y - SUNK_CROSS_RADIUS_PX,
          x2: anchor.x + SUNK_CROSS_RADIUS_PX,
          y2: anchor.y + SUNK_CROSS_RADIUS_PX,
          stroke: color,
          width: 1.6,
        },
        {
          kind: 'line',
          x1: anchor.x - SUNK_CROSS_RADIUS_PX,
          y1: anchor.y + SUNK_CROSS_RADIUS_PX,
          x2: anchor.x + SUNK_CROSS_RADIUS_PX,
          y2: anchor.y - SUNK_CROSS_RADIUS_PX,
          stroke: color,
          width: 1.6,
        },
      )
      stats.sunk += 1
      legendKeys.add('sunk')
      continue
    }

    const point = projectToCanvas(dataset, state.position.position, layout)
    if (!point) continue
    if (state.position.state === 'last_known') {
      // 失去观测：当前位置只是最后已知点，用空心圆区分，不叠加三角。
      primitives.push({
        kind: 'circle',
        x: point.x,
        y: point.y,
        radius: LAST_KNOWN_RADIUS_PX,
        stroke: color,
        width: 1.5,
      })
      legendKeys.add('lastKnown')
    } else {
      primitives.push({ kind: 'polygon', points: trianglePoints(point, state.heading?.degrees), fill: color })
      if (isOwnShip(entry, ownObjectId)) legendKeys.add('own')
      else if (entry.team === 'friendly') legendKeys.add('friendly')
      else if (entry.team === 'enemy') legendKeys.add('enemy')
    }

    const name = shipLabel(entry, input.nameMode)
    if (name) {
      primitives.push({
        kind: 'text',
        x: point.x + 9,
        y: point.y + 4,
        text: name,
        fill: LABEL_COLOR,
        size: 10,
        align: 'left',
      })
    }
    stats.ships += 1
  }

  // 6. 已发生事件：击沉（layers.kills）与占点（layers.objectives），都以快照时刻为上限。
  for (const event of snapshot.occurredEvents) {
    if (event.tSeconds > tSeconds) continue
    const kind = event.kind.toLowerCase()
    const point = projectToCanvas(dataset, event.position, layout)
    if (!point) continue

    if (input.layers.kills && kind.includes('destroy')) {
      const target = eventRoster(rosterById, event)
      primitives.push({
        kind: 'circle',
        x: point.x,
        y: point.y,
        radius: EVENT_MARKER_RADIUS_PX,
        fill: target ? shipColor(target, ownObjectId) : MUTED_TEXT_COLOR,
      })
      const name = target ? shipLabel(target, input.nameMode) : undefined
      if (name) {
        primitives.push({
          kind: 'text',
          x: point.x + 8,
          y: point.y - 6,
          text: name,
          fill: LABEL_COLOR,
          size: 9,
          align: 'left',
        })
      }
      stats.events += 1
    }

    if (input.layers.objectives && kind.includes('capture')) {
      primitives.push({
        kind: 'rect',
        x: point.x - OBJECTIVE_MARKER_SIZE_PX / 2,
        y: point.y - OBJECTIVE_MARKER_SIZE_PX / 2,
        width: OBJECTIVE_MARKER_SIZE_PX,
        height: OBJECTIVE_MARKER_SIZE_PX,
        fill: OBJECTIVE_COLOR,
      })
      stats.events += 1
    }
  }

  // 7. 占点区：启用且有位置才画；归属色四类，并在图例中说明。
  if (input.layers.captureZones) {
    for (const zone of snapshot.captureZones) {
      if (!zone.state.isEnabled) continue
      const center = projectToCanvas(dataset, zone.center, layout)
      if (!center) continue
      const ownership = captureZoneOwnership(zone, dataset)
      const color = CAPTURE_ZONE_COLORS[ownership]
      primitives.push({
        kind: 'circle',
        x: center.x,
        y: center.y,
        radius: captureZoneRadiusPixels(zone, dataset, layout),
        stroke: color,
        width: 2,
      })
      if (zone.label) {
        primitives.push({
          kind: 'text',
          x: center.x,
          y: center.y + 4,
          text: zone.label,
          fill: color,
          size: 12,
          align: 'center',
        })
      }
      zoneOwnerships.add(ownership)
      stats.zones += 1
    }
  }

  // 8. 标题带与图例：只列出确实画出了对应图元的条目。
  const legendEntries: Array<{ text: string; color: string }> = []
  if (legendKeys.has('friendly')) legendEntries.push({ text: '我方', color: FRIENDLY_COLOR })
  if (legendKeys.has('enemy')) legendEntries.push({ text: '敌方', color: ENEMY_COLOR })
  if (legendKeys.has('own')) legendEntries.push({ text: '本舰', color: OWN_SHIP_COLOR })
  if (legendKeys.has('lastKnown')) legendEntries.push({ text: '最后已知位置', color: MUTED_TEXT_COLOR })
  if (legendKeys.has('sunk')) legendEntries.push({ text: '已击沉', color: MUTED_TEXT_COLOR })
  if (zoneOwnerships.has('friendly')) legendEntries.push({ text: '占点区·我方', color: CAPTURE_ZONE_COLORS.friendly })
  if (zoneOwnerships.has('enemy')) legendEntries.push({ text: '占点区·敌方', color: CAPTURE_ZONE_COLORS.enemy })
  if (zoneOwnerships.has('contested')) legendEntries.push({ text: '占点区·争夺', color: CAPTURE_ZONE_COLORS.contested })
  if (zoneOwnerships.has('unowned')) legendEntries.push({ text: '占点区·中立', color: CAPTURE_ZONE_COLORS.unowned })

  const title = input.mapDisplayName.trim()
  if (title) {
    primitives.push({
      kind: 'text',
      x: mapLeft + 12,
      y: mapTop + 24,
      text: title,
      fill: LABEL_COLOR,
      size: 14,
      align: 'left',
    })
  }
  primitives.push({
    kind: 'text',
    x: mapRight - 12,
    y: mapTop + 24,
    text: formatClock(tSeconds),
    fill: LABEL_COLOR,
    size: 14,
    align: 'right',
  })
  primitives.push({
    kind: 'text',
    x: width / 2,
    y: height - 8,
    text: captionText(tSeconds),
    fill: MUTED_TEXT_COLOR,
    size: 11,
    align: 'center',
  })

  const legendRight = mapRight - 10
  const legendBottom = mapBottom - 12
  legendEntries.forEach((entry, index) => {
    primitives.push({
      kind: 'text',
      x: legendRight,
      y: legendBottom - (legendEntries.length - 1 - index) * 14,
      text: entry.text,
      fill: entry.color,
      size: 10,
      align: 'right',
    })
  })

  // `layers.relations` 本轮不产出图元：本地简化图不含击沉关系／弹道箭头，保留签名以对齐播放台开关。
  return { width, height, stats, primitives }
}
