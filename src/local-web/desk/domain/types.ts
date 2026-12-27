import type { AvailabilityDto, TeamRelationDto, TrackSourceDto } from '../api/replay-dto'
import type { AnalysisState } from './analysis'

export type TeamRelation = TeamRelationDto
export type CoordinateSource = 'world_m' | 'minimap_11bit'
export type ObservationKind = 'world_observed' | 'minimap_visible' | 'last_known' | 'never_observed' | 'dead' | 'unknown'
export type DataAvailability = AvailabilityDto

export interface MinimapCodec {
  name: string
  rawBits: number
  rawMin: number
  rawMax: number
  rawToWorldExtentBigWorld: number
  rawToWorldOffsetBigWorld: number
  bigWorldUnitMeters: number
  rawAxes: string
}

export interface Point2D {
  x: number
  y: number
  source: CoordinateSource
}

export interface ReplayMetadata {
  mapName: string
  mapDisplayName?: string
  gameMode?: string
  gameType?: string
  matchGroup?: string
  scenario?: string
  startTimeRaw?: string
  timezone?: string
  timezoneSource: string
  clientVersion: string
  version: string
  playersPerTeam: number
  teamsCount: number
  recordingView: string
  projection: { name: string; worldOrigin: string; worldXAxis: string; worldZAxis: string; minimapSizePx: number; minimapCodec?: MinimapCodec }
}

export interface ReplayTiming {
  timeUnit: string
  timeBasis: 'battle_start_clock' | 'replay_start_clock'
  timeBasisSource: string
  battleStartGameClockSeconds?: number
  startSeconds: number
  recordedEndSeconds: number
  battleEndSeconds?: number
  battleResultSeconds?: number
  metadataLimitSeconds?: number
  recordingEndReason: string
}

export interface MapDimensions {
  spaceSizeMeters?: number
  spaceSizeBigWorldUnits?: number
}

export interface RosterEntry {
  objectId: string
  playerName?: string
  shipName?: string
  shipNameSource: string
  /** GameParams 舰船条目的 `index`（实测 Maine = `PASB111`）；缺失为 undefined，不得由舰名或实体 id 反推。 */
  shipAssetKey?: string
  shipClass?: string
  /** D20.R1：GameParams `level`；缺失＝未知，不补 0、不按舰名推断。 */
  shipTier?: number
  /** D20.R1：GameParams `group == superShip`；缺失＝未知，`false`＝已确认不是超舰级。 */
  isSupership?: boolean
  teamId?: number
  team: TeamRelation
  isOwnShip: boolean
  isBot: boolean
  maxHp?: number
  maxHpSource?: string
  maxHpObservedAtSeconds?: number
}

export interface TrackSample {
  tSeconds: number
  position: Point2D
  heading?: HeadingSample
}

export interface HeadingSample {
  source: string
  value: number
  unit: 'radians' | 'degrees'
  observedAtSeconds: number
}

export interface TrackSegment {
  objectId: string
  source: TrackSourceDto
  startSeconds: number
  endSeconds: number
  samples: TrackSample[]
  endReason: string
}

export interface ObservationMark {
  objectId: string
  tSeconds: number
  source: TrackSourceDto
  kind: ObservationKind
  lastObservedSeconds?: number
  position?: Point2D
  reason?: string
}

export interface ValueSample {
  tSeconds: number
  value: number
  source: string
  validUntilSeconds?: number
}

export interface DetectionSample {
  objectId: string
  tSeconds: number
  scope: string
  status: string
  knownReasons: string[]
  visibilityFlags?: number
  visibilityFlagsObservedSeconds?: number
  visibilityFlagsValidUntilSeconds?: number
  unknownBits?: number
  isInvisible?: boolean
  isInvisibleObservedSeconds?: number
  isInvisibleValidUntilSeconds?: number
  reason?: string
  source: string
}

export interface DetectionAtTime extends Pick<DetectionSample,
  'scope' | 'status' | 'knownReasons' | 'visibilityFlags' | 'visibilityFlagsObservedSeconds' | 'visibilityFlagsValidUntilSeconds' | 'unknownBits' | 'isInvisible' | 'isInvisibleObservedSeconds' | 'isInvisibleValidUntilSeconds' | 'reason' | 'source'> {
  objectId: string
  tSeconds: number
}

export interface BattleEvent {
  eventId: string
  tSeconds: number
  stableOrder: number
  kind: string
  actorObjectId?: string
  targetObjectId?: string
  relatedObjectIds: string[]
  position?: Point2D
  cause?: string
  detail?: string
  source: string
  quality: string
}

export interface ScoreSample {
  teamIndex: number
  teamId?: number
  team: TeamRelation
  tSeconds: number
  value: number
  source: string
  mappingSource: string
}

export interface StateLayerAvailability {
  availability: DataAvailability
  source?: string
  reason?: string
}

/**
 * 顶部积分进度条的目标分（取胜分）真值。
 *
 * `teamWinScore` 只在回放包 `BattleLogic.state.missions.teamWinScore` 真实存在时有值；
 * 未读到即为 `undefined`，**不得**按 1000 或终局最大值倒推量程。
 */
export interface ScoreTarget {
  teamWinScore?: number
  source?: string
}

/** 起火／进水位掩码汇总；数量由 4 位 popcount 得出，不推断具体位置。 */
export interface BurningFlagsSummary {
  fireCount: number
  floodCount: number
  acid: boolean
  wildfire: boolean
  /** bits 10-15 未定义位的原始掩码。 */
  unknownBits: number
  hasUnknownBits: boolean
}

export interface BurningFlagsSample {
  objectId: string
  tSeconds: number
  rawFlags: number
  fireSections: number
  floodSections: number
  acid: boolean
  wildfire: boolean
  validUntilSeconds?: number
  source: string
}

export interface LiveRibbonEvent {
  tSeconds: number
  ribbonKey: string
  count: number
  source: string
}

export interface LiveRibbonCount {
  ribbonKey: string
  count: number
  lastObservedSeconds: number
  source: string
}

export interface LiveStatsAtTime {
  selfEnemyDamage?: ValueSample
  selfEnemyDamageAvailability: DataAvailability
  ribbons: LiveRibbonCount[]
  ribbonsAvailability: DataAvailability
}

export interface SmokeInterval {
  smokeId: string
  observedStartSeconds: number
  observedEndSeconds?: number
  endReason?: string
  radiusMeters?: number
  radiusObservedSeconds?: number
  source: string
  centerSamples: TrackSample[]
  geometrySamples: Array<{ tSeconds: number; points: Point2D[] }>
}

export interface RadarInterval {
  objectId: string
  kind: string
  startSeconds: number
  nominalEndSeconds: number
  effectiveEndSeconds?: number
  endReason?: 'ship_destroyed' | 'recorded_end' | 'nominal_duration_elapsed'
  rangeMeters?: number
  rangeSource?: string
  source: string
  observationScope: string
}

export interface ConsumableActivation {
  objectId: string
  kind: string
  startSeconds: number
  nominalEndSeconds: number
  effectiveEndSeconds?: number
  endReason?: string
  source: string
}

export interface CaptureZoneState {
  tSeconds: number
  teamId?: number
  invaderTeamId?: number
  captureProgressFraction: number
  captureTimeRemainingSeconds: number
  hasInvaders: boolean
  bothInside: boolean
  isEnabled: boolean
}

export interface CaptureZone {
  objectId: string
  /** 包内控制点索引；不是快照数组下标。 */
  index?: number
  /** core 派生的字母标签（A=0）；基地类、未知类型或越界为 undefined，不得按数组序补字母。 */
  label?: string
  center?: Point2D
  radiusMeters: number
  controlPointType?: string
  states: CaptureZoneState[]
  source: string
}

export type CaptureZoneAtTime = Omit<CaptureZone, 'states'> & { state: CaptureZoneState }

export interface ShellSalvoShot {
  shotId: number
  origin?: Point2D
  aim?: Point2D
  nominalEndSeconds: number
  /** 该发命中记录给出的真实落弹时刻；没有命中记录时不出现。 */
  observedImpactSeconds?: number
  observedImpactFlightSeconds?: number
  /** 该发真实落点；与 observedImpactSeconds 同时出现。 */
  observedImpactPoint?: Point2D
  observedImpactHitType?: string
  /** 上游 ballistic 求解的估算落弹时刻（非实测）；无命中记录且参数完整时才有。 */
  estimatedEndSeconds?: number
  /** `shot_hit_history_owner_shot_id`、`game_params_ballistics_estimate` 或
   * `packet_salvo_shot_nominal`。 */
  source: string
}

export interface ShellSalvo {
  objectId: string
  ownerObjectId: string
  salvoId: number
  startSeconds: number
  nominalEndSeconds: number
  effectiveEndSeconds?: number
  endReason?: string
  weaponKind: string
  shotCount: number
  origin?: Point2D
  aim?: Point2D
  source: string
  trajectoryKind: string
  /** 逐发投影；旧数据集为空时回退到整轮 origin／aim／nominalEndSeconds。 */
  shots?: ShellSalvoShot[]
}

export interface TorpedoTrack {
  objectId: string
  ownerObjectId: string
  salvoId: number
  startSeconds: number
  endSeconds?: number
  endReason?: string
  updates: Array<{ tSeconds: number; origin?: Point2D; directionWorld: [number, number, number]; hasManeuver: boolean; hasAcousticGuidance: boolean }>
  samples: TrackSample[]
  source: string
}

export interface ActivityInterval {
  startSeconds: number
  endSeconds?: number
  endReason?: string
}

/**
 * D22.M6：飞机类别信息（来自 core 的 scalar `category` / `species` / `ammo_type`）。
 * `ammo` 空串在 core 表示「显式无弹药」，adapter 会归一成 undefined。
 */
export interface PlaneTypeInfo {
  species?: string
  ammo?: string
  category?: string
}

export interface PlaneTrack {
  objectId: string
  ownerObjectId: string
  packetReceiverObjectId?: string
  teamId?: number
  paramsId: number
  planeType?: PlaneTypeInfo
  activeIntervals: ActivityInterval[]
  segments: TrackSample[][]
  source: string
}

export interface SettlementField<T> {
  availability: DataAvailability
  source: string
  value?: T
  reason?: string
}

export interface SettlementItem {
  key: string
  label: string
  count: number
  description?: string
  isSubribbon?: boolean
}

export interface SettlementPlayer {
  objectId: string
  damage: SettlementField<number>
  kills: SettlementField<number>
  ribbons: SettlementField<SettlementItem[]>
  achievements: SettlementField<SettlementItem[]>
  survived?: boolean
}

export interface SettlementData {
  availability: DataAvailability
  source: string
  finalResult?: string
  winningTeamId?: number
  finishReason?: string
  players: SettlementPlayer[]
  selfRewards: {
    baseXp: SettlementField<number>
    totalXp: SettlementField<number>
    credits: SettlementField<number>
  }
}

export interface DataCapability {
  feature: string
  availability: DataAvailability
  source?: string
  reason?: string
}

export interface ReplayDataset {
  schemaVersion: string
  analysisState?: AnalysisState
  metadata: ReplayMetadata
  timing: ReplayTiming
  mapDimensions: MapDimensions
  roster: RosterEntry[]
  ships: ShipHistory[]
  scoreSamples: ScoreSample[]
  /** 顶部积分进度条量程真值；缺失表示回放包未提供，不得用兜底值替代。 */
  scoreTarget?: ScoreTarget
  events: BattleEvent[]
  smokeIntervals: SmokeInterval[]
  smokeCapability: StateLayerAvailability
  radarCapability: StateLayerAvailability
  consumables: ConsumableActivation[]
  consumablesCapability: StateLayerAvailability
  captureZones: CaptureZone[]
  captureZonesCapability: StateLayerAvailability
  shellSalvos: ShellSalvo[]
  shellSalvosCapability: StateLayerAvailability
  torpedoes: TorpedoTrack[]
  torpedoesCapability: StateLayerAvailability
  planes: PlaneTrack[]
  planesCapability: StateLayerAvailability
  visibilityCapability: StateLayerAvailability
  burningFlagsSamples?: BurningFlagsSample[]
  burningFlagsCapability?: StateLayerAvailability
  selfEnemyDamageSamples?: ValueSample[]
  selfEnemyDamageCapability?: StateLayerAvailability
  selfRibbonEvents?: LiveRibbonEvent[]
  selfRibbonsCapability?: StateLayerAvailability
  capabilities: DataCapability[]
  settlement: SettlementData
}

export interface ShipHistory {
  roster: RosterEntry
  observations: ObservationMark[]
  tracks: TrackSegment[]
  hpSamples: ValueSample[]
  maxHpSamples: ValueSample[]
  speedRawSamples: ValueSample[]
  healthAvailability: DataAvailability
  speedAvailability: DataAvailability
  detectionSamples: DetectionSample[]
  burningFlagsSamples?: BurningFlagsSample[]
  headingSamples?: Array<HeadingSample & { tSeconds: number }>
  radarIntervals: RadarInterval[]
}

export interface PositionAtTime {
  state: 'observed' | 'minimap_visible' | 'interpolated' | 'last_known' | 'never_observed' | 'dead' | 'unknown'
  position?: Point2D
  lastObservedSeconds?: number
  source?: CoordinateSource
  reason?: string
}

export interface ShipSnapshot {
  objectId: string
  position: PositionAtTime
  hp?: ValueSample
  maxHp?: ValueSample
  speedRaw?: ValueSample
  heading?: { degrees: number; source: string; observedAtSeconds: number }
  burningFlags?: BurningFlagsSample
  detections: DetectionAtTime[]
  activeRadars: ActiveRadar[]
}

export interface ActiveRadar {
  objectId: string
  kind: string
  rangeMeters?: number
  rangeSource?: string
  source: string
  observationScope: string
}

export interface SmokeAtTime extends Omit<SmokeInterval, 'observedEndSeconds' | 'endReason' | 'radiusObservedSeconds' | 'centerSamples' | 'geometrySamples'> {
  radiusObservedSeconds?: number
  centerSamples: TrackSample[]
  geometrySamples: Array<{ tSeconds: number; points: Point2D[] }>
}

export interface QuerySnapshot {
  tSeconds: number
  ships: ShipSnapshot[]
  scores: Array<ScoreSample & { lastObservedSeconds: number }>
  occurredEvents: BattleEvent[]
  activeSmoke: SmokeAtTime[]
  activeConsumables: ConsumableActivation[]
  captureZones: CaptureZoneAtTime[]
  activeShellSalvos: ShellSalvo[]
  activeTorpedoes: TorpedoTrack[]
  activePlanes: PlaneTrack[]
  liveStats: LiveStatsAtTime
}
