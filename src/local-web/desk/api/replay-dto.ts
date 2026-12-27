export type AvailabilityDto = 'available' | 'partial' | 'unavailable' | 'unknown'
export type TeamRelationDto = 'friendly' | 'enemy' | 'unknown'
export type TrackSourceDto = 'world_position' | 'minimap_vision'
export type ObservationStatusDto = 'observed' | 'last_known' | 'never_observed' | 'dead' | 'unknown'

export type PositionDto =
  | { coordinate_system: 'world_m'; x_m: number; z_m: number }
  | { coordinate_system: 'minimap_11bit'; x_raw_11bit: number; y_raw_11bit: number }

export interface ReplayVersionDto {
  major: number
  minor: number
  patch: number
  build: number | null
}

export interface MapProjectionDto {
  name: string
  world_origin: string
  world_x_axis: string
  world_z_axis: string
  native_minimap_size_px: number
  minimap_codec: MinimapCodecDto
}

export interface MinimapCodecDto {
  name: string
  raw_bits: number
  raw_min: number
  raw_max: number
  raw_to_world_extent_bw: number
  raw_to_world_offset_bw: number
  bigworld_unit_m: number
  raw_axes: string
}

export interface MapMetadataDto {
  name: string
  display_name: string | null
  space_size_bw: number | null
  space_size_m: number | null
  projection: MapProjectionDto
}

export interface ReplayMetadataDto {
  requested_locale?: string | null
  map: MapMetadataDto
  game_mode: string | null
  game_type: string | null
  match_group: string | null
  scenario: string | null
  start_time_raw: string | null
  timezone: string | null
  timezone_source: string
  client_version: string
  version: ReplayVersionDto
  players_per_team: number
  teams_count: number
  recording_view: string
}

export interface BattleTimingDto {
  time_unit: string
  time_basis: 'battle_start_clock' | 'replay_start_clock'
  time_basis_source: string
  battle_start_game_clock_s: number | null
  recorded_end_t_s: number
  battle_end_t_s: number | null
  battle_result_t_s: number | null
  metadata_limit_t_s: number | null
  recording_end_reason: 'packet_stream_ended' | 'parser_truncated'
}

export interface RosterEntryDto {
  object_id: string
  display_name: string | null
  ship_name: string | null
  ship_name_source: string
  /** GameParams 舰船条目的 `index`（实测 Maine = `PASB111`）；缺失为 null。 */
  ship_asset_key?: string | null
  ship_class: string | null
  /** D20.R1：GameParams `level`；缺失＝未知，不得按舰名推断。 */
  ship_tier?: number | null
  /** D20.R1：GameParams `group == superShip`；缺失＝未知，`false`＝已确认不是超舰级。 */
  is_supership?: boolean | null
  team_id: number | null
  relation: TeamRelationDto
  is_self: boolean
  is_bot: boolean
}

export interface DataCapabilityDto {
  feature: string
  availability: AvailabilityDto
  source: string | null
  reason: string | null
}

export interface ChunkIndexEntryDto {
  id: string
  file: string
  start_t_s: number
  end_t_s: number
  includes_pre_battle_samples: boolean
}

export interface DiagnosticDto {
  code: string
  message: string
}

export interface ReplayManifestDto {
  schema_version: string
  metadata: ReplayMetadataDto
  timing: BattleTimingDto
  roster: RosterEntryDto[]
  capabilities: DataCapabilityDto[]
  chunks: ChunkIndexEntryDto[]
  diagnostics: DiagnosticDto[]
}

export interface PositionSampleDto {
  t_s: number
  position: PositionDto
  heading?: HeadingSampleDto | null
}

export interface HeadingSampleDto {
  source: 'position_packet' | 'player_orientation' | 'minimap_update' | 'entity_create' | 'world_transform'
  value: number
  unit: 'radians' | 'degrees'
  observed_at_t_s: number
}

export interface TrackSegmentDto {
  object_id: string
  source: TrackSourceDto
  start_t_s: number
  end_t_s: number
  end_reason: 'entity_leave' | 'observation_gap' | 'death' | 'recorded_end' | 'unknown'
  samples: PositionSampleDto[]
}

export interface ObservationSampleDto {
  object_id: string
  t_s: number
  source: TrackSourceDto
  status: ObservationStatusDto
  last_observed_t_s: number | null
  position: PositionDto | null
  reason: string | null
}

export interface BattleEventDto {
  event_id: string
  t_s: number
  stable_order: number
  kind: string
  actor_object_id: string | null
  target_object_id: string | null
  related_object_ids: string[]
  position: PositionDto | null
  cause: string | null
  detail: string | null
  source: string
  quality: string
}

export interface ScoreSampleDto {
  t_s: number
  value: number
  source: string
}

export interface TeamScoreTrackDto {
  team_index: number
  team_id: number | null
  relation: TeamRelationDto
  mapping_source: string
  source: string
  /** 回放包 `BattleLogic.state.missions.teamWinScore` 真值；未读到为 null（不使用 1000 兜底）。 */
  team_win_score?: number | null
  /** 真值来源标注；null 表示未读到真值。 */
  team_win_score_source?: string | null
  samples: ScoreSampleDto[]
}

export interface TelemetrySampleDto {
  t_s: number
  hp: number | null
  max_hp: number | null
  speed_raw: number | null
  position: PositionDto | null
  source: string
  valid_until_t_s?: number | null
}

export interface ShipTelemetryDto {
  object_id: string
  health_availability: AvailabilityDto
  speed_availability: AvailabilityDto
  max_health_source: string | null
  source: string
  samples: TelemetrySampleDto[]
}

export interface StateLayerDto<T> {
  availability: AvailabilityDto
  source: string | null
  reason: string | null
  samples: T[]
}

export interface SmokeObservationDto {
  smoke_id: string
  observed_start_t_s: number
  observed_end_t_s: number | null
  end_reason: string | null
  radius_m: number | null
  radius_observed_t_s?: number | null
  center_samples: PositionSampleDto[]
  geometry_samples: Array<{ t_s: number; points: PositionDto[] }>
  source: string
}

export interface RadarActivationDto {
  object_id: string
  kind: string
  start_t_s: number
  nominal_end_t_s: number
  effective_end_t_s: number | null
  end_reason: 'ship_destroyed' | 'recorded_end' | 'nominal_duration_elapsed' | null
  range_m: number | null
  range_source: string | null
  source: string
  observation_scope: string
}

export interface VisibilitySampleDto {
  object_id: string
  t_s: number
  scope: string
  status: string
  known_reasons: string[]
  visibility_flags?: number | null
  visibility_flags_observed_at_t_s?: number | null
  visibility_flags_valid_until_t_s?: number | null
  unknown_bits: number | null
  is_invisible: boolean | null
  is_invisible_observed_at_t_s?: number | null
  is_invisible_valid_until_t_s?: number | null
  reason?: string | null
  source: string
}

export interface ConsumableActivationDto {
  object_id: string
  kind: string
  start_t_s: number
  nominal_end_t_s: number
  effective_end_t_s?: number | null
  end_reason?: string | null
  source: string
}

export interface CaptureZoneStateSampleDto {
  t_s: number
  team_id: number | null
  invader_team_id: number | null
  capture_progress_fraction: number
  capture_time_remaining_s: number
  has_invaders: boolean
  both_inside: boolean
  is_enabled: boolean
}

export interface CaptureZoneDto {
  object_id: string
  /** 包内 `componentsState.controlPoint.index`；不是快照数组下标。 */
  index?: number | null
  /** 由 index 派生的字母标签（A=0）；基地类、未知类型或 index>25 为 null。 */
  label?: string | null
  center: PositionDto
  radius_m: number
  control_point_type: string | null
  samples: CaptureZoneStateSampleDto[]
  source: string
}

export interface ShellSalvoShotImpactDto {
  t_s: number
  flight_s: number
  position: PositionDto
  hit_type: string
}

export interface ShellSalvoShotDto {
  shot_id: number
  origin: PositionDto
  aim: PositionDto
  nominal_end_t_s: number
  observed_impact?: ShellSalvoShotImpactDto | null
  /** 上游 ballistic 求解给出的估算落弹时刻；无命中记录且参数完整时才有。 */
  estimated_end_t_s?: number | null
  source: string
}

export interface ShellSalvoDto {
  object_id: string
  owner_object_id: string
  salvo_id: number
  start_t_s: number
  nominal_end_t_s: number
  effective_end_t_s?: number | null
  end_reason?: string | null
  weapon_kind: string
  shot_count: number
  origin: PositionDto
  aim: PositionDto
  source: string
  trajectory_kind: string
  /** 逐发投影；旧数据集为空时回退到整轮 origin／aim／nominal_end_t_s。 */
  shots?: ShellSalvoShotDto[]
}

export interface TorpedoUpdateDto {
  t_s: number
  origin: PositionDto
  direction_world: [number, number, number]
  has_maneuver: boolean
  has_acoustic_guidance: boolean
}

export interface TorpedoTrackDto {
  object_id: string
  owner_object_id: string
  salvo_id: number
  start_t_s: number
  end_t_s?: number | null
  end_reason?: string | null
  updates: TorpedoUpdateDto[]
  samples: PositionSampleDto[]
  source: string
}

export interface ActivityIntervalDto {
  start_t_s: number
  end_t_s: number | null
  end_reason?: string | null
}

/** D22.M6：core 的真实字段形状（scalar category + species + ammo_type，见 dataset.rs）。 */
export interface PlaneTypeDto {
  category?: string | null
  species?: string | null
  ammo_type?: string | null
}

export interface PlaneTrackDto {
  object_id: string
  owner_object_id: string
  packet_receiver_object_id: string | null
  team_id: number | null
  params_id: number
  plane_type?: PlaneTypeDto | null
  active_intervals: ActivityIntervalDto[]
  segments: PositionSampleDto[][]
  source: string
}

export interface StateLayersDto {
  smoke: StateLayerDto<SmokeObservationDto>
  radar: StateLayerDto<RadarActivationDto>
  consumables?: StateLayerDto<ConsumableActivationDto>
  capture_zones?: StateLayerDto<CaptureZoneDto>
  visibility: StateLayerDto<VisibilitySampleDto>
  burning_flags?: StateLayerDto<BurningFlagsSampleDto>
}

export interface BurningFlagsSampleDto {
  object_id: string
  t_s: number
  raw_flags: number
  fire_sections: number
  flood_sections: number
  acid: boolean
  wildfire: boolean
  valid_until_t_s?: number | null
  source: string
}

export interface LiveDamageSampleDto {
  object_id: string
  t_s: number
  enemy_total: number
}

export interface LiveRibbonIncrementDto {
  object_id: string
  t_s: number
  ribbon_key: string
  count: number
}

export interface LiveStatsDto {
  self_enemy_damage: StateLayerDto<LiveDamageSampleDto>
  self_ribbons: StateLayerDto<LiveRibbonIncrementDto>
}

export interface CombatLayersDto {
  shell_salvos: StateLayerDto<ShellSalvoDto>
  torpedoes: StateLayerDto<TorpedoTrackDto>
  planes: StateLayerDto<PlaneTrackDto>
}

export interface FieldValueDto<T> {
  availability: AvailabilityDto
  source: string
  value: T | null
  reason: string | null
}

export interface SettlementItemDto {
  key: string
  label: string
  count: number
  description: string | null
  is_subribbon: boolean | null
}

export interface PlayerSettlementDto {
  object_id: string
  damage: FieldValueDto<number>
  kills: FieldValueDto<number>
  ribbons: FieldValueDto<SettlementItemDto[]>
  achievements: FieldValueDto<SettlementItemDto[]>
  survived: boolean | null
}

export interface RewardsDto {
  base_xp: FieldValueDto<number>
  total_xp: FieldValueDto<number>
  credits: FieldValueDto<number>
}

export interface SettlementDto {
  availability: AvailabilityDto
  source: string
  final_result: string | null
  final_result_source: string
  winning_team_id: number | null
  finish_reason: string | null
  finish_reason_source: string
  players: PlayerSettlementDto[]
  self_rewards: RewardsDto
}

export interface DatasetChunkDto {
  schema_version: string
  /** 独立版本的分析数据，须通过 analysis 校验后消费。 */
  analysis?: unknown
  tracks: TrackSegmentDto[]
  observations: ObservationSampleDto[]
  events: BattleEventDto[]
  scores: TeamScoreTrackDto[]
  telemetry: ShipTelemetryDto[]
  state_layers: StateLayersDto
  combat_layers?: CombatLayersDto
  live_stats?: LiveStatsDto
  settlement: SettlementDto
}
