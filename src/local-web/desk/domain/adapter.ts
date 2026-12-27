import { api } from '../api/client'
import {
  getGuestChunk,
  getGuestManifest,
  getPublicSampleChunk,
  getPublicSampleManifest,
} from '../api/guestClient'
import { decodeAnalysisPayload } from './analysisPublished'
import { mapDisplayNameForBuild, usesChineseMapCatalog } from './mapDisplayName'
import type {
  BattleEventDto,
  CaptureZoneDto,
  ConsumableActivationDto,
  DatasetChunkDto,
  DataCapabilityDto,
  BurningFlagsSampleDto,
  LiveDamageSampleDto,
  LiveRibbonIncrementDto,
  ObservationSampleDto,
  PlaneTrackDto,
  PlaneTypeDto,
  PositionDto,
  ReplayManifestDto,
  ShellSalvoDto,
  ShellSalvoShotDto,
  ShipTelemetryDto,
  SmokeObservationDto,
  TrackSegmentDto,
  StateLayerDto,
  TorpedoTrackDto,
  VisibilitySampleDto,
} from '../api/replay-dto'
import type {
  ActivityInterval,
  BattleEvent,
  CaptureZone,
  CaptureZoneState,
  ConsumableActivation,
  DataCapability,
  DetectionSample,
  ObservationMark,
  Point2D,
  RadarInterval,
  ReplayDataset,
  ReplayTiming,
  RosterEntry,
  ScoreSample,
  ScoreTarget,
  ShellSalvo,
  ShellSalvoShot,
  SettlementData,
  SettlementField,
  SettlementItem,
  ShipHistory,
  SmokeInterval,
  PlaneTrack,
  TorpedoTrack,
  StateLayerAvailability,
  TrackSegment,
  TrackSample,
  ValueSample,
} from './types'
import { strings } from '../strings'

const SCHEMA_VERSION = 'wbr.replay-dataset/v1'

export class DatasetContractError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'DatasetContractError'
  }
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function parseManifestDto(value: unknown): ReplayManifestDto {
  if (!isRecord(value) || value.schema_version !== SCHEMA_VERSION || !isRecord(value.metadata) || !isRecord(value.timing)) {
    throw new DatasetContractError(strings.manifestStructureUnsupported)
  }
  if (!Array.isArray(value.roster) || !Array.isArray(value.capabilities) || !Array.isArray(value.chunks)) {
    throw new DatasetContractError(strings.manifestIndexMissing)
  }
  const metadata = value.metadata
  const timing = value.timing
  if (!isRecord(metadata.map) || !isRecord(metadata.map.projection) || typeof timing.recorded_end_t_s !== 'number') {
    throw new DatasetContractError(strings.manifestMapTimingMissing)
  }
  return value as unknown as ReplayManifestDto
}

export function parseChunkDto(value: unknown): DatasetChunkDto {
  if (!isRecord(value) || value.schema_version !== SCHEMA_VERSION) {
    throw new DatasetContractError(strings.chunkVersionMismatch)
  }
  const arrays = ['tracks', 'observations', 'events', 'scores', 'telemetry']
  if (arrays.some((key) => !Array.isArray(value[key])) || !isRecord(value.state_layers) || !isRecord(value.settlement)) {
    throw new DatasetContractError(strings.chunkFieldsMissing)
  }
  return value as unknown as DatasetChunkDto
}

export interface DatasetLoadProgress {
  loadedChunks: number
  totalChunks: number
  chunkId: string
}

export async function loadReplayDataset(
  sourceId: string,
  onProgress?: (progress: DatasetLoadProgress) => void,
  onManifest?: (manifest: ReplayManifestDto) => void,
  options: { guestAnalysisId?: string; publicSampleId?: string } = {},
): Promise<ReplayDataset> {
  if (options.guestAnalysisId && options.publicSampleId) {
    throw new DatasetContractError(strings.manifestStructureUnsupported)
  }
  const manifestValue = options.guestAnalysisId
    ? await getGuestManifest<unknown>(sourceId, options.guestAnalysisId)
    : options.publicSampleId
      ? await getPublicSampleManifest<unknown>(options.publicSampleId)
      : await api.getManifest<unknown>(sourceId)
  const manifest = parseManifestDto(manifestValue)
  onManifest?.(manifest)
  if (!manifest.chunks.length) throw new DatasetContractError(strings.replayHasNoChunks)
  const chunks: DatasetChunkDto[] = []
  for (const [index, entry] of manifest.chunks.entries()) {
    onProgress?.({ loadedChunks: index, totalChunks: manifest.chunks.length, chunkId: entry.id })
    const chunkValue = options.guestAnalysisId
      ? await getGuestChunk<unknown>(sourceId, entry.id, options.guestAnalysisId)
      : options.publicSampleId
        ? await getPublicSampleChunk<unknown>(options.publicSampleId, entry.id)
        : await api.getChunk<unknown>(sourceId, entry.id)
    chunks.push(parseChunkDto(chunkValue))
    onProgress?.({ loadedChunks: index + 1, totalChunks: manifest.chunks.length, chunkId: entry.id })
  }
  return adaptReplayDataset(manifest, mergeChunks(chunks))
}

/**
 * 本地数据包（TP11）与服务器模式共用的适配入口。
 *
 * 调用方必须先通过包合同校验（`wbrpack`），再用与服务器相同的 `parseManifestDto`／
 * `parseChunkDto` 做最低播放结构检查，最后进入这里做 DTO 适配；任一环节失败都不进入播放台。
 */
export function adaptManifestAndChunk(manifest: ReplayManifestDto, chunk: DatasetChunkDto): ReplayDataset {
  return adaptReplayDataset(manifest, chunk)
}

function mergeChunks(chunks: DatasetChunkDto[]): DatasetChunkDto {
  if (chunks.length === 1) return chunks[0]
  const first = chunks[0]
  const scoreGroups = new Map<string, DatasetChunkDto['scores'][number]>()
  for (const score of chunks.flatMap((chunk) => chunk.scores)) {
    const key = `${score.team_index}:${score.team_id ?? 'unknown'}`
    const group = scoreGroups.get(key) ?? { ...score, samples: [] }
    group.samples.push(...score.samples)
    scoreGroups.set(key, group)
  }
  const telemetryGroups = new Map<string, DatasetChunkDto['telemetry'][number]>()
  for (const telemetry of chunks.flatMap((chunk) => chunk.telemetry)) {
    const group = telemetryGroups.get(telemetry.object_id) ?? { ...telemetry, samples: [] }
    group.samples.push(...telemetry.samples)
    telemetryGroups.set(telemetry.object_id, group)
  }
  const optionalStateLayer = <T>(key: 'consumables' | 'capture_zones') => first.state_layers[key] ?? {
    availability: 'unknown' as const,
    source: null,
    reason: null,
    samples: [] as T[],
  }
  const consumableLayer = optionalStateLayer<ConsumableActivationDto>('consumables')
  const captureZoneLayer = optionalStateLayer<CaptureZoneDto>('capture_zones')
  const mergeOptionalLayer = <T>(layers: Array<StateLayerDto<T> | undefined>, keyFor: (item: T) => string): StateLayerDto<T> | undefined => {
    const present = layers.filter((layer): layer is StateLayerDto<T> => !!layer)
    if (!present.length) return undefined
    const metadata = present.find((layer) => layer.availability === 'available' || layer.availability === 'partial') ?? present[0]
    const samplesByKey = new Map<string, T>()
    for (const layer of present) for (const sample of layer.samples) samplesByKey.set(keyFor(sample), sample)
    return {
      ...metadata,
      samples: [...samplesByKey.values()],
    }
  }
  const burningLayer = mergeOptionalLayer<BurningFlagsSampleDto>(
    chunks.map((chunk) => chunk.state_layers.burning_flags),
    (sample) => `${sample.object_id}:${sample.t_s}`,
  )
  const liveDamageLayer = mergeOptionalLayer<LiveDamageSampleDto>(
    chunks.map((chunk) => chunk.live_stats?.self_enemy_damage),
    (sample) => `${sample.object_id}:${sample.t_s}`,
  )
  const ribbonLayers = chunks.map((chunk) => chunk.live_stats?.self_ribbons).filter((layer): layer is StateLayerDto<LiveRibbonIncrementDto> => !!layer)
  const ribbonMetadata = ribbonLayers.find((layer) => layer.availability === 'available' || layer.availability === 'partial') ?? ribbonLayers[0]
  const liveRibbonLayer = ribbonMetadata
    ? { ...ribbonMetadata, samples: ribbonLayers.flatMap((layer) => layer.samples) }
    : undefined
  const stateLayers = {
    smoke: {
      ...first.state_layers.smoke,
      samples: chunks.flatMap((chunk) => chunk.state_layers.smoke.samples),
    },
    radar: {
      ...first.state_layers.radar,
      samples: chunks.flatMap((chunk) => chunk.state_layers.radar.samples),
    },
    visibility: {
      ...first.state_layers.visibility,
      samples: uniqueBy(chunks.flatMap((chunk) => chunk.state_layers.visibility.samples), (item) => `${item.object_id}:${item.t_s}:${item.scope}`),
    },
    consumables: {
      ...consumableLayer,
      samples: uniqueBy(chunks.flatMap((chunk) => chunk.state_layers.consumables?.samples ?? []), (item) => `${item.object_id}:${item.kind}:${item.start_t_s}`),
    },
    capture_zones: {
      ...captureZoneLayer,
      samples: [...chunks.flatMap((chunk) => chunk.state_layers.capture_zones?.samples ?? []).reduce((groups, zone) => {
        const group = groups.get(zone.object_id) ?? { ...zone, samples: [] }
        group.samples.push(...zone.samples)
        groups.set(zone.object_id, group)
        return groups
      }, new Map<string, CaptureZoneDto>()).values()].map((zone) => ({
        ...zone,
        samples: uniqueBy(zone.samples, (sample) => `${sample.t_s}`).sort((a, b) => a.t_s - b.t_s),
      })),
    },
    ...(burningLayer ? { burning_flags: burningLayer } : {}),
  }
  const emptyLiveLayer: StateLayerDto<never> = { availability: 'unknown', source: null, reason: null, samples: [] }
  const liveStats = liveDamageLayer || liveRibbonLayer
    ? {
      self_enemy_damage: liveDamageLayer ?? emptyLiveLayer,
      self_ribbons: liveRibbonLayer ?? emptyLiveLayer,
    }
    : undefined
  const firstCombat = first.combat_layers ?? emptyCombatLayers()
  const combatLayers = {
    shell_salvos: {
      ...firstCombat.shell_salvos,
      samples: uniqueBy(chunks.flatMap((chunk) => chunk.combat_layers?.shell_salvos.samples ?? []), (item) => item.object_id),
    },
    torpedoes: {
      ...firstCombat.torpedoes,
      samples: [...chunks.flatMap((chunk) => chunk.combat_layers?.torpedoes.samples ?? []).reduce((groups, track) => {
        const group = groups.get(track.object_id) ?? { ...track, samples: [], updates: [] }
        group.samples.push(...track.samples)
        group.updates.push(...track.updates)
        if (track.end_t_s !== null && track.end_t_s !== undefined && (group.end_t_s === null || group.end_t_s === undefined || track.end_t_s > group.end_t_s)) {
          group.end_t_s = track.end_t_s
          group.end_reason = track.end_reason
        }
        groups.set(track.object_id, group)
        return groups
      }, new Map<string, TorpedoTrackDto>()).values()].map((track) => ({
        ...track,
        samples: uniqueBy(track.samples, (sample) => `${sample.t_s}`).sort((a, b) => a.t_s - b.t_s),
        updates: uniqueBy(track.updates, (sample) => `${sample.t_s}`).sort((a, b) => a.t_s - b.t_s),
      })),
    },
    planes: {
      ...firstCombat.planes,
      samples: [...chunks.flatMap((chunk) => chunk.combat_layers?.planes.samples ?? []).reduce((groups, plane) => {
        const group = groups.get(plane.object_id) ?? { ...plane, active_intervals: [], segments: [] }
        group.active_intervals.push(...plane.active_intervals)
        group.segments.push(...plane.segments)
        groups.set(plane.object_id, group)
        return groups
      }, new Map<string, PlaneTrackDto>()).values()].map((plane) => ({
        ...plane,
        active_intervals: uniqueBy(plane.active_intervals, (interval) => `${interval.start_t_s}:${interval.end_t_s ?? ''}`),
        segments: uniqueBy(plane.segments, (segment) => segment.map((sample) => `${sample.t_s}`).join(',')),
      })),
    },
  }
  const tracks = uniqueBy(chunks.flatMap((chunk) => chunk.tracks), (item) => `${item.object_id}:${item.source}:${item.start_t_s}:${item.end_t_s}`)
  const observations = uniqueBy(chunks.flatMap((chunk) => chunk.observations), (item) => `${item.object_id}:${item.t_s}:${item.source}:${item.status}`)
  const events = uniqueBy(chunks.flatMap((chunk) => chunk.events), (item) => item.event_id)
  return {
    ...first,
    // 多分片不能以首片冒充完整分析；此哨兵仅存在于播放适配结果。
    analysis: chunks.some((chunk) => chunk.analysis !== undefined)
      ? { schema_version: 'wbr.analysis/multi-chunk-unsupported' }
      : undefined,
    tracks,
    observations,
    events,
    scores: [...scoreGroups.values()].map((group) => ({ ...group, samples: uniqueBy(group.samples, (item) => `${item.t_s}`) })),
    telemetry: [...telemetryGroups.values()].map((group) => ({ ...group, samples: uniqueBy(group.samples, (item) => `${item.t_s}`) })),
    state_layers: stateLayers,
    combat_layers: combatLayers,
    ...(liveStats ? { live_stats: liveStats } : {}),
  }
}

function emptyCombatLayers(): NonNullable<DatasetChunkDto['combat_layers']> {
  const empty = { availability: 'unknown' as const, source: null, reason: null, samples: [] }
  return { shell_salvos: empty, torpedoes: empty, planes: empty }
}

function uniqueBy<T>(items: T[], keyFor: (item: T) => string): T[] {
  const values = new Map<string, T>()
  for (const item of items) if (!values.has(keyFor(item))) values.set(keyFor(item), item)
  return [...values.values()]
}

function coordinate(position: PositionDto): Point2D | undefined {
  if (position.coordinate_system === 'world_m') {
    if (!Number.isFinite(position.x_m) || !Number.isFinite(position.z_m)) return undefined
    return { x: position.x_m, y: position.z_m, source: 'world_m' }
  }
  if (!Number.isInteger(position.x_raw_11bit) || !Number.isInteger(position.y_raw_11bit)
    || position.x_raw_11bit < 0 || position.x_raw_11bit > 2047 || position.y_raw_11bit < 0 || position.y_raw_11bit > 2047
    || (position.x_raw_11bit === 0 && position.y_raw_11bit === 0)) return undefined
  return { x: position.x_raw_11bit, y: position.y_raw_11bit, source: 'minimap_11bit' }
}

function trackSample(sample: { t_s: number; position: PositionDto; heading?: { source: string; value: number; unit: 'radians' | 'degrees'; observed_at_t_s: number } | null }): TrackSample | undefined {
  const position = coordinate(sample.position)
  const rawHeading = sample.heading
  const heading = rawHeading && Number.isFinite(rawHeading.value) && Number.isFinite(rawHeading.observed_at_t_s)
    ? {
      source: rawHeading.source,
      value: rawHeading.value,
      unit: rawHeading.unit,
      observedAtSeconds: rawHeading.observed_at_t_s,
    }
    : undefined
  return position ? { tSeconds: sample.t_s, position, ...(heading ? { heading } : {}) } : undefined
}

function observation(sample: ObservationSampleDto): ObservationMark {
  const kind = sample.status === 'observed'
    ? sample.source === 'minimap_vision' ? 'minimap_visible' : 'world_observed'
    : sample.status
  return {
    objectId: sample.object_id,
    tSeconds: sample.t_s,
    source: sample.source,
    kind,
    lastObservedSeconds: sample.last_observed_t_s ?? undefined,
    position: sample.position ? coordinate(sample.position) : undefined,
    reason: sample.reason ?? undefined,
  }
}

function track(segment: TrackSegmentDto): TrackSegment {
  return {
    objectId: segment.object_id,
    source: segment.source,
    startSeconds: segment.start_t_s,
    endSeconds: segment.end_t_s,
    samples: segment.samples.map(trackSample).filter((sample): sample is TrackSample => !!sample).sort((a, b) => a.tSeconds - b.tSeconds),
    endReason: segment.end_reason,
  }
}

function event(event: BattleEventDto): BattleEvent {
  const relatedObjectIds = [...new Set([
    ...(event.actor_object_id ? [event.actor_object_id] : []),
    ...(event.target_object_id ? [event.target_object_id] : []),
    ...event.related_object_ids,
  ])]
  return {
    eventId: event.event_id,
    tSeconds: event.t_s,
    stableOrder: event.stable_order,
    kind: event.kind,
    actorObjectId: event.actor_object_id ?? undefined,
    targetObjectId: event.target_object_id ?? undefined,
    relatedObjectIds,
    position: event.position ? coordinate(event.position) : undefined,
    cause: event.cause ?? undefined,
    detail: event.detail ?? undefined,
    source: event.source,
    quality: event.quality,
  }
}

function availability(value: DataCapabilityDto['availability']): StateLayerAvailability['availability'] {
  return value
}

function capability(value: DataCapabilityDto): DataCapability {
  return { feature: value.feature, availability: availability(value.availability), source: value.source ?? undefined, reason: value.reason ?? undefined }
}

function stateLayer(value: { availability: DataCapabilityDto['availability']; source: string | null; reason: string | null }): StateLayerAvailability {
  return { availability: value.availability, source: value.source ?? undefined, reason: value.reason ?? undefined }
}

function mapSmoke(sample: SmokeObservationDto): SmokeInterval {
  return {
    smokeId: sample.smoke_id,
    observedStartSeconds: sample.observed_start_t_s,
    observedEndSeconds: sample.observed_end_t_s ?? undefined,
    endReason: sample.end_reason ?? undefined,
    radiusMeters: sample.radius_m ?? undefined,
    radiusObservedSeconds: sample.radius_observed_t_s ?? undefined,
    source: sample.source,
    centerSamples: sample.center_samples.map(trackSample).filter((point): point is TrackSample => !!point).sort((a, b) => a.tSeconds - b.tSeconds),
    geometrySamples: sample.geometry_samples.map((item) => ({
      tSeconds: item.t_s,
      points: item.points.map(coordinate).filter((point): point is Point2D => !!point),
    })).sort((a, b) => a.tSeconds - b.tSeconds),
  }
}

function radar(value: DatasetChunkDto['state_layers']['radar']['samples'][number]): RadarInterval {
  return {
    objectId: value.object_id,
    kind: value.kind,
    startSeconds: value.start_t_s,
    nominalEndSeconds: value.nominal_end_t_s,
    effectiveEndSeconds: value.effective_end_t_s ?? undefined,
    endReason: value.end_reason ?? undefined,
    rangeMeters: value.range_m ?? undefined,
    rangeSource: value.range_source ?? undefined,
    source: value.source,
    observationScope: value.observation_scope,
  }
}

function detection(sample: VisibilitySampleDto): DetectionSample {
  return {
    objectId: sample.object_id,
    tSeconds: sample.t_s,
    scope: sample.scope,
    status: sample.status,
    knownReasons: sample.known_reasons,
    visibilityFlags: sample.visibility_flags ?? undefined,
    visibilityFlagsObservedSeconds: sample.visibility_flags_observed_at_t_s ?? undefined,
    visibilityFlagsValidUntilSeconds: sample.visibility_flags_valid_until_t_s ?? undefined,
    unknownBits: sample.unknown_bits ?? undefined,
    isInvisible: sample.is_invisible ?? undefined,
    isInvisibleObservedSeconds: sample.is_invisible_observed_at_t_s ?? undefined,
    isInvisibleValidUntilSeconds: sample.is_invisible_valid_until_t_s ?? undefined,
    reason: sample.reason ?? undefined,
    source: sample.source,
  }
}

function mapBurningFlags(sample: BurningFlagsSampleDto) {
  return {
    objectId: sample.object_id,
    tSeconds: sample.t_s,
    rawFlags: sample.raw_flags,
    fireSections: sample.fire_sections,
    floodSections: sample.flood_sections,
    acid: sample.acid,
    wildfire: sample.wildfire,
    validUntilSeconds: sample.valid_until_t_s ?? undefined,
    source: sample.source,
  }
}

function mapConsumable(value: ConsumableActivationDto): ConsumableActivation {
  return {
    objectId: value.object_id,
    kind: value.kind,
    startSeconds: value.start_t_s,
    nominalEndSeconds: value.nominal_end_t_s,
    effectiveEndSeconds: value.effective_end_t_s ?? undefined,
    endReason: value.end_reason ?? undefined,
    source: value.source,
  }
}

function mapCaptureZoneState(value: CaptureZoneDto['samples'][number]): CaptureZoneState {
  return {
    tSeconds: value.t_s,
    teamId: value.team_id ?? undefined,
    invaderTeamId: value.invader_team_id ?? undefined,
    captureProgressFraction: value.capture_progress_fraction,
    captureTimeRemainingSeconds: value.capture_time_remaining_s,
    hasInvaders: value.has_invaders,
    bothInside: value.both_inside,
    isEnabled: value.is_enabled,
  }
}

function mapCaptureZone(value: CaptureZoneDto): CaptureZone {
  return {
    objectId: value.object_id,
    index: value.index ?? undefined,
    label: value.label ?? undefined,
    center: coordinate(value.center),
    radiusMeters: value.radius_m,
    controlPointType: value.control_point_type ?? undefined,
    states: value.samples.map(mapCaptureZoneState).sort((a, b) => a.tSeconds - b.tSeconds),
    source: value.source,
  }
}

/**
 * 顶部积分量程真值：取第一条真正读到 `teamWinScore` 的比分轨道。
 *
 * core 只在回放包 `BattleLogic.state.missions.teamWinScore` 存在时填值，未读到为
 * `null`；这里不提供任何兜底（不得把 1000 或终局最大值当量程）。
 */
function mapScoreTarget(tracks: DatasetChunkDto['scores']): ScoreTarget | undefined {
  for (const track of tracks) {
    const value = track.team_win_score
    if (value === null || value === undefined || !Number.isFinite(value) || value <= 0) continue
    return {
      teamWinScore: value,
      source: track.team_win_score_source ?? undefined,
    }
  }
  return undefined
}

function mapShellSalvoShot(value: ShellSalvoShotDto): ShellSalvoShot {
  const observed = value.observed_impact ?? undefined
  const observedPoint = observed ? coordinate(observed.position) : undefined
  const estimated = value.estimated_end_t_s ?? undefined
  return {
    shotId: value.shot_id,
    origin: coordinate(value.origin),
    aim: coordinate(value.aim),
    nominalEndSeconds: value.nominal_end_t_s,
    ...(observed && Number.isFinite(observed.t_s)
      ? {
        observedImpactSeconds: observed.t_s,
        observedImpactFlightSeconds: observed.flight_s,
        observedImpactHitType: observed.hit_type,
        ...(observedPoint ? { observedImpactPoint: observedPoint } : {}),
      }
      : {}),
    ...(estimated !== undefined && Number.isFinite(estimated) ? { estimatedEndSeconds: estimated } : {}),
    source: value.source,
  }
}

function mapShellSalvo(value: ShellSalvoDto): ShellSalvo {
  const shots = (value.shots ?? []).map(mapShellSalvoShot)
  return {
    objectId: value.object_id,
    ownerObjectId: value.owner_object_id,
    salvoId: value.salvo_id,
    startSeconds: value.start_t_s,
    nominalEndSeconds: value.nominal_end_t_s,
    effectiveEndSeconds: value.effective_end_t_s ?? undefined,
    endReason: value.end_reason ?? undefined,
    weaponKind: value.weapon_kind,
    shotCount: value.shot_count,
    origin: coordinate(value.origin),
    aim: coordinate(value.aim),
    source: value.source,
    trajectoryKind: value.trajectory_kind,
    ...(shots.length > 0 ? { shots } : {}),
  }
}

function mapTorpedo(value: TorpedoTrackDto): TorpedoTrack {
  return {
    objectId: value.object_id,
    ownerObjectId: value.owner_object_id,
    salvoId: value.salvo_id,
    startSeconds: value.start_t_s,
    endSeconds: value.end_t_s ?? undefined,
    endReason: value.end_reason ?? undefined,
    updates: value.updates.map((update) => ({
      tSeconds: update.t_s,
      origin: coordinate(update.origin),
      directionWorld: update.direction_world,
      hasManeuver: update.has_maneuver,
      hasAcousticGuidance: update.has_acoustic_guidance,
    })).sort((a, b) => a.tSeconds - b.tSeconds),
    samples: value.samples.map(trackSample).filter((sample): sample is TrackSample => !!sample).sort((a, b) => a.tSeconds - b.tSeconds),
    source: value.source,
  }
}

function mapActivityInterval(value: PlaneTrackDto['active_intervals'][number]): ActivityInterval {
  return { startSeconds: value.start_t_s, endSeconds: value.end_t_s ?? undefined, endReason: value.end_reason ?? undefined }
}

/**
 * D22.M6：core 真实合同 → 前端模型。
 *
 * core 的 `plane_type` 是 `{ category, species, ammo_type }`（scalar）；
 * `ammo_type` 为空串表示**显式无弹药**（如 Scout），归一为 undefined，不当作缺失。
 */
export function mapPlaneType(value?: PlaneTypeDto | null): PlaneTrack['planeType'] {
  if (!value) return undefined
  const species = value.species?.trim() || undefined
  const ammo = value.ammo_type?.trim() || undefined
  const category = value.category?.trim() || undefined
  if (!species && !category) return undefined
  return { species, ammo, category }
}

function mapPlane(value: PlaneTrackDto): PlaneTrack {
  return {
    objectId: value.object_id,
    ownerObjectId: value.owner_object_id,
    packetReceiverObjectId: value.packet_receiver_object_id ?? undefined,
    teamId: value.team_id ?? undefined,
    paramsId: value.params_id,
    planeType: mapPlaneType(value.plane_type),
    activeIntervals: value.active_intervals.map(mapActivityInterval).sort((a, b) => a.startSeconds - b.startSeconds),
    segments: value.segments.map((segment) => segment.map(trackSample).filter((sample): sample is TrackSample => !!sample).sort((a, b) => a.tSeconds - b.tSeconds)),
    source: value.source,
  }
}

function settlementField<T, U>(
  field: { availability: DataCapabilityDto['availability']; source: string; value: T | null; reason: string | null },
  mapValue: (value: T) => U = (value) => value as unknown as U,
): SettlementField<U> {
  return {
    availability: field.availability,
    source: field.source,
    value: field.value === null ? undefined : mapValue(field.value),
    reason: field.reason ?? undefined,
  }
}

function settlementItem(item: { key: string; label: string; count: number; description: string | null; is_subribbon: boolean | null }): SettlementItem {
  return { key: item.key, label: item.label, count: item.count, description: item.description ?? undefined, isSubribbon: item.is_subribbon ?? undefined }
}

function mapSettlement(chunk: DatasetChunkDto): SettlementData {
  const settlement = chunk.settlement
  const selfRewards = {
    baseXp: settlementField<number, number>(settlement.self_rewards.base_xp, (amount) => amount),
    totalXp: settlementField<number, number>(settlement.self_rewards.total_xp, (amount) => amount),
    credits: settlementField<number, number>(settlement.self_rewards.credits, (amount) => amount),
  }
  return {
    availability: settlement.availability,
    source: settlement.source,
    finalResult: settlement.final_result ?? undefined,
    winningTeamId: settlement.winning_team_id ?? undefined,
    finishReason: settlement.finish_reason ?? undefined,
    players: settlement.players.map((player) => ({
      objectId: player.object_id,
      damage: settlementField(player.damage),
      kills: settlementField(player.kills),
      ribbons: settlementField(player.ribbons, (items) => items.map(settlementItem)),
      achievements: settlementField(player.achievements, (items) => items.map(settlementItem)),
      survived: player.survived ?? undefined,
    })),
    selfRewards,
  }
}

const trustedMaxHealthSources = new Set([
  'entity_property_packet',
  'arena_state_player_max_health',
])

const trustedMaxHealthSampleSources = new Set([
  'entity_create_or_property_packet',
  'arena_state_player_max_health',
  'domain_rule_initial_full_health',
])

function confirmedStaticMaxHealth(telemetry: ShipTelemetryDto | undefined): Pick<RosterEntry, 'maxHp' | 'maxHpSource' | 'maxHpObservedAtSeconds'> | undefined {
  if (!telemetry || !telemetry.max_health_source || !trustedMaxHealthSources.has(telemetry.max_health_source)) return undefined
  const samples = telemetry.samples
    .filter((sample) => sample.max_hp !== null
      && Number.isFinite(sample.max_hp)
      && sample.max_hp > 0
      && trustedMaxHealthSampleSources.has(sample.source))
    .sort((a, b) => a.t_s - b.t_s)
  if (!samples.length) return undefined

  const confirmedValues = new Set(samples.map((sample) => sample.max_hp))
  // A changed max HP may represent a real configuration change. Without an
  // event explaining it, keep the time series but do not invent one static cap.
  if (confirmedValues.size !== 1) return undefined

  const first = samples[0]
  return {
    maxHp: first.max_hp!,
    maxHpSource: telemetry.max_health_source,
    maxHpObservedAtSeconds: first.t_s,
  }
}

export function adaptReplayDataset(manifest: ReplayManifestDto, chunk: DatasetChunkDto): ReplayDataset {
  const metadata = manifest.metadata
  const timing = manifest.timing
  const telemetryByObject = new Map(chunk.telemetry.map((item) => [item.object_id, item]))
  const roster = manifest.roster.map((player) => ({
    objectId: player.object_id,
    playerName: player.display_name ?? undefined,
    shipName: player.ship_name ?? undefined,
    shipNameSource: player.ship_name_source,
    shipAssetKey: player.ship_asset_key ?? undefined,
    shipClass: player.ship_class ?? undefined,
    // D20.R1：可选字段，`null` 归为 undefined（未知），不补 0、不按舰名推断。
    shipTier: player.ship_tier ?? undefined,
    isSupership: player.is_supership ?? undefined,
    teamId: player.team_id ?? undefined,
    team: player.relation,
    isOwnShip: player.is_self,
    isBot: player.is_bot,
    ...confirmedStaticMaxHealth(telemetryByObject.get(player.object_id)),
  }))
  const tracks = chunk.tracks.map(track)
  const observations = chunk.observations.map(observation)
  const scoreSamples: ScoreSample[] = chunk.scores.flatMap((score) => score.samples.map((sample) => ({
    teamIndex: score.team_index,
    teamId: score.team_id ?? undefined,
    team: score.relation,
    tSeconds: sample.t_s,
    value: sample.value,
    source: sample.source,
    mappingSource: score.mapping_source,
  }))).sort((a, b) => a.tSeconds - b.tSeconds || a.teamIndex - b.teamIndex)
  const events = chunk.events.map(event).sort((a, b) => a.tSeconds - b.tSeconds || a.stableOrder - b.stableOrder)
  const radars = chunk.state_layers.radar.samples.map(radar)
  const detections = chunk.state_layers.visibility.samples.map(detection).sort((a, b) => a.tSeconds - b.tSeconds)
  const burningLayer = chunk.state_layers.burning_flags
  const burningFlagsSamples = (burningLayer?.samples ?? []).map(mapBurningFlags).sort((a, b) => a.tSeconds - b.tSeconds)
  const liveDamageLayer = chunk.live_stats?.self_enemy_damage
  const liveRibbonLayer = chunk.live_stats?.self_ribbons
  const selfObjectId = roster.find((entry) => entry.isOwnShip)?.objectId
  const selfEnemyDamageSamples: ValueSample[] = (liveDamageLayer?.samples ?? [])
    .filter((sample) => sample.object_id === selfObjectId && Number.isFinite(sample.enemy_total))
    .map((sample) => ({ tSeconds: sample.t_s, value: sample.enemy_total, source: liveDamageLayer?.source ?? 'receiveDamageStat_client' }))
    .sort((a, b) => a.tSeconds - b.tSeconds)
  const selfRibbonEvents = (liveRibbonLayer?.samples ?? [])
    .filter((sample) => sample.object_id === selfObjectId && Number.isFinite(sample.count) && sample.count > 0)
    .map((sample) => ({
      tSeconds: sample.t_s,
      ribbonKey: sample.ribbon_key,
      count: sample.count,
      source: liveRibbonLayer?.source ?? 'ribbon_events',
    }))
    .sort((a, b) => a.tSeconds - b.tSeconds)
  const detectionsByObject = new Map<string, DetectionSample[]>()
  for (const sample of detections) {
    const samples = detectionsByObject.get(sample.objectId) ?? []
    samples.push(sample)
    detectionsByObject.set(sample.objectId, samples)
  }
  const optionalLayer = (value: DatasetChunkDto['state_layers']['consumables'] | DatasetChunkDto['state_layers']['capture_zones']): StateLayerAvailability => ({
    availability: value?.availability ?? 'unknown',
    source: value?.source ?? undefined,
    reason: value?.reason ?? undefined,
  })
  const consumableLayer = chunk.state_layers.consumables
  const captureZoneLayer = chunk.state_layers.capture_zones
  const combatLayers = chunk.combat_layers ?? emptyCombatLayers()
  const ships: ShipHistory[] = roster.map((entry) => {
    const telemetry = telemetryByObject.get(entry.objectId)
    const ownTracks = tracks.filter((item) => item.objectId === entry.objectId)
    const ownObservations = observations.filter((item) => item.objectId === entry.objectId)
    const ownTelemetry = telemetry?.samples ?? []
    const toValues = (key: 'hp' | 'max_hp' | 'speed_raw'): ValueSample[] => ownTelemetry
      .filter((sample) => sample[key] !== null && Number.isFinite(sample[key]))
      .map((sample) => {
        const validUntilSeconds = key === 'max_hp'
          ? undefined
          : sample.valid_until_t_s ?? ownTracks.find((segment) => sample.t_s >= segment.startSeconds && sample.t_s <= segment.endSeconds)?.endSeconds
        return {
          tSeconds: sample.t_s,
          value: sample[key] as number,
          source: sample.source,
          ...(validUntilSeconds !== undefined ? { validUntilSeconds } : {}),
        }
      })
      .sort((a, b) => a.tSeconds - b.tSeconds)
    const hpSamples = toValues('hp')
    if (entry.maxHp !== undefined && !hpSamples.some((sample) => sample.tSeconds === 0)) {
      hpSamples.push({ tSeconds: 0, value: entry.maxHp, source: 'domain_rule_initial_full_health' })
      hpSamples.sort((a, b) => a.tSeconds - b.tSeconds)
    }
    const headingSamples = ownTracks
      .flatMap((segment) => segment.samples.flatMap((sample) => sample.heading ? [{ ...sample.heading, tSeconds: sample.heading.observedAtSeconds }] : []))
      .sort((a, b) => a.tSeconds - b.tSeconds)
    return {
      roster: entry,
      observations: ownObservations.sort((a, b) => a.tSeconds - b.tSeconds),
      tracks: ownTracks.sort((a, b) => a.startSeconds - b.startSeconds),
      hpSamples,
      maxHpSamples: toValues('max_hp'),
      speedRawSamples: toValues('speed_raw'),
      healthAvailability: hpSamples.length > 0 && telemetry?.health_availability !== 'available'
        ? 'partial'
        : telemetry?.health_availability ?? 'unknown',
      speedAvailability: telemetry?.speed_availability ?? 'unknown',
      detectionSamples: (detectionsByObject.get(entry.objectId) ?? []).filter((item) => item.tSeconds <= timing.recorded_end_t_s),
      burningFlagsSamples: burningFlagsSamples.filter((item) => item.objectId === entry.objectId),
      headingSamples,
      radarIntervals: radars.filter((item) => item.objectId === entry.objectId),
    }
  })
  const capabilities = manifest.capabilities.map(capability)
  const layerAvailability = {
    smoke: stateLayer(chunk.state_layers.smoke),
    radar: stateLayer(chunk.state_layers.radar),
    consumables: optionalLayer(consumableLayer),
    captureZones: optionalLayer(captureZoneLayer),
    shellSalvos: stateLayer(combatLayers.shell_salvos),
    torpedoes: stateLayer(combatLayers.torpedoes),
    planes: stateLayer(combatLayers.planes),
    visibility: stateLayer(chunk.state_layers.visibility),
    burningFlags: burningLayer ? stateLayer(burningLayer) : { availability: 'unknown' as const },
    selfEnemyDamage: liveDamageLayer ? stateLayer(liveDamageLayer) : { availability: 'unknown' as const },
    selfRibbons: liveRibbonLayer ? stateLayer(liveRibbonLayer) : { availability: 'unknown' as const },
  }
  const replayTiming: ReplayTiming = {
    timeUnit: timing.time_unit,
    timeBasis: timing.time_basis,
    timeBasisSource: timing.time_basis_source,
    battleStartGameClockSeconds: timing.battle_start_game_clock_s ?? undefined,
    startSeconds: 0,
    recordedEndSeconds: timing.recorded_end_t_s,
    battleEndSeconds: timing.battle_end_t_s ?? undefined,
    battleResultSeconds: timing.battle_result_t_s ?? undefined,
    metadataLimitSeconds: timing.metadata_limit_t_s ?? undefined,
    recordingEndReason: timing.recording_end_reason,
  }
  return {
    schemaVersion: manifest.schema_version,
    analysisState: decodeAnalysisPayload(chunk.analysis, { objectIds: roster.map((entry) => entry.objectId), selfObjectId, recordedEndSeconds: timing.recorded_end_t_s }),
    metadata: {
      mapName: metadata.map.name,
      mapDisplayName: (usesChineseMapCatalog(metadata.requested_locale)
        ? mapDisplayNameForBuild(metadata.version.build, metadata.map.name)
        : undefined)
        ?? metadata.map.display_name ?? undefined,
      gameMode: metadata.game_mode ?? undefined,
      gameType: metadata.game_type ?? undefined,
      matchGroup: metadata.match_group ?? undefined,
      scenario: metadata.scenario ?? undefined,
      startTimeRaw: metadata.start_time_raw ?? undefined,
      timezone: metadata.timezone ?? undefined,
      timezoneSource: metadata.timezone_source,
      clientVersion: metadata.client_version,
      version: `${metadata.version.major}.${metadata.version.minor}.${metadata.version.patch}${metadata.version.build === null ? '' : `.${metadata.version.build}`}`,
      playersPerTeam: metadata.players_per_team,
      teamsCount: metadata.teams_count,
      recordingView: metadata.recording_view,
      projection: {
        name: metadata.map.projection.name,
        worldOrigin: metadata.map.projection.world_origin,
        worldXAxis: metadata.map.projection.world_x_axis,
        worldZAxis: metadata.map.projection.world_z_axis,
        minimapSizePx: metadata.map.projection.native_minimap_size_px,
        minimapCodec: metadata.map.projection.minimap_codec ? {
          name: metadata.map.projection.minimap_codec.name,
          rawBits: metadata.map.projection.minimap_codec.raw_bits,
          rawMin: metadata.map.projection.minimap_codec.raw_min,
          rawMax: metadata.map.projection.minimap_codec.raw_max,
          rawToWorldExtentBigWorld: metadata.map.projection.minimap_codec.raw_to_world_extent_bw,
          rawToWorldOffsetBigWorld: metadata.map.projection.minimap_codec.raw_to_world_offset_bw,
          bigWorldUnitMeters: metadata.map.projection.minimap_codec.bigworld_unit_m,
          rawAxes: metadata.map.projection.minimap_codec.raw_axes,
        } : undefined,
      },
    },
    timing: replayTiming,
    mapDimensions: {
      spaceSizeMeters: metadata.map.space_size_m && metadata.map.space_size_m > 0 ? metadata.map.space_size_m : undefined,
      spaceSizeBigWorldUnits: metadata.map.space_size_bw && metadata.map.space_size_bw > 0 ? metadata.map.space_size_bw : undefined,
    },
    roster,
    ships,
    scoreSamples,
    scoreTarget: mapScoreTarget(chunk.scores),
    events,
    smokeIntervals: chunk.state_layers.smoke.samples.map(mapSmoke).sort((a, b) => a.observedStartSeconds - b.observedStartSeconds),
    consumables: (consumableLayer?.samples ?? []).map(mapConsumable).sort((a, b) => a.startSeconds - b.startSeconds),
    captureZones: (captureZoneLayer?.samples ?? []).map(mapCaptureZone),
    shellSalvos: combatLayers.shell_salvos.samples.map(mapShellSalvo).sort((a, b) => a.startSeconds - b.startSeconds),
    torpedoes: combatLayers.torpedoes.samples.map(mapTorpedo).sort((a, b) => a.startSeconds - b.startSeconds),
    planes: combatLayers.planes.samples.map(mapPlane),
    smokeCapability: layerAvailability.smoke,
    radarCapability: layerAvailability.radar,
    consumablesCapability: layerAvailability.consumables,
    captureZonesCapability: layerAvailability.captureZones,
    shellSalvosCapability: layerAvailability.shellSalvos,
    torpedoesCapability: layerAvailability.torpedoes,
    planesCapability: layerAvailability.planes,
    visibilityCapability: layerAvailability.visibility,
    burningFlagsSamples,
    burningFlagsCapability: layerAvailability.burningFlags,
    selfEnemyDamageSamples,
    selfEnemyDamageCapability: layerAvailability.selfEnemyDamage,
    selfRibbonEvents,
    selfRibbonsCapability: layerAvailability.selfRibbons,
    capabilities,
    settlement: mapSettlement(chunk),
  }
}
