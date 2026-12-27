//! 将上游回放与世界视图集中适配为项目自己的可序列化历史数据集。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

use gettext::Catalog;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use wows_battle_world::BattleWorld;
use wows_battle_world::components::EntityKind;
use wows_battle_world::ids::ShotTracking;
use wows_battle_world::report::BattleReport;
use wows_battle_world::resources::PresenceLog;
use wows_replay_insights::battle_report::{
    NormalizedBattleReport, resolve_battle_results, try_replay_timestamp,
};
use wows_replays::ReplayFile;
use wows_replays::analyzer::Analyzer;
use wows_replays::analyzer::battle_controller::{BattleResult, ChatChannel};
use wows_replays::analyzer::decoder::{DecodedPacketPayload, PacketDecoder, TorpedoData};
use wows_replays::packet2::Parser;
use wows_replays::types::{EntityId, GameClock, NormalizedPos, WorldPos};
use wowsunpack::data::{ResourceLoader, TranslationKey, Version};
use wowsunpack::game_params::provider::GameMetadataProvider;
use wowsunpack::game_params::types::{GameParamProvider, PlaneCategory};
use wowsunpack::game_types::{Consumable, DamageStatCategory, GameParamId, VisibilityFlags};
use wowsunpack::rpc::typedefs::ArgValue;

use crate::analysis::ValidationContext;
use crate::dataset::{
    ActivityInterval, Availability, BattleEvent, BattleTiming, BurningFlagsSample, CaptureZone,
    CaptureZoneStateSample, ChunkIndexEntry, CombatLayers, ConsumableActivation, DataCapability,
    DatasetChunk, Diagnostic, EndScope, FieldValue, HeadingSample, HeadingSource, HeadingUnit,
    LiveDamageSample, LiveRibbonIncrement, LiveStatistics, MapMetadata, MapProjection,
    MinimapCodec, ObservationSample, ObservationStatus, OpeningScore, PacketReceipt, PlaneTrack,
    PlaneTypeInfo, PlayerSettlement, Position, PositionSample, RadarActivation, ReplayChatChannel,
    ReplayChatMessage, ReplayDataset, ReplayManifest, ReplayMetadata, ReplayVersion, Rewards,
    RosterEntry, ScoreSample, Settlement, SettlementItem, ShellSalvo, ShellSalvoShot,
    ShellSalvoShotImpact, ShipTelemetry, SmokeGeometrySample, SmokeObservation, StateLayer,
    StateLayers, TeamRelation, TeamScoreTrack, TelemetrySample, TimeBasis, TorpedoTrack,
    TorpedoUpdate, TrackEndReason, TrackSegment, TrackSource, VisibilitySample, ZoneCreateEvidence,
    ZoneIdentityEvidence, ZoneIdentityState, capture_zone_label,
};
use crate::game::{self, DataSource};
use crate::space;

mod analysis_input;
pub mod analysis_v2;

const BW_TO_METERS: f64 = 30.0;
const STATE_SAMPLE_INTERVAL_S: f64 = 0.5;
const POSITION_FRESH_SECONDS: f64 = 2.0;
const VERIFIED_STATE_BUILDS: [u32; 2] = [13_187_581, 13_357_625];
const MAX_INSPECT_METADATA_BYTES: u32 = 1024 * 1024;
const MAX_INSPECT_BLOCK_COUNT: u32 = 4096;
const PLANE_SEGMENT_GAP_SECONDS: f64 = 5.0;
const TEAM_SCORE_SOURCE: &str = "BattleLogic.state.missions.teamsScore[index].score";

#[derive(Debug, Error)]
#[error("{message}")]
pub struct CoreError {
    pub code: &'static str,
    pub message: &'static str,
}

impl CoreError {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

#[derive(Debug, Clone)]
pub struct ParseOptions {
    pub replay_path: PathBuf,
    pub data_source: DataSource,
    pub locale: String,
    pub constants_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProgressEvent {
    Stage {
        stage: String,
    },
    Progress {
        stage: String,
        current: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        total: Option<u64>,
        unit: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayInspection {
    pub build: u32,
    pub version: String,
}

#[derive(Deserialize)]
struct InspectMeta {
    #[serde(rename = "clientVersionFromExe")]
    client_version: String,
}

pub fn inspect_replay(path: &std::path::Path) -> Result<ReplayInspection, CoreError> {
    let client_version = read_inspect_meta(path)?;
    let version = Version::try_from_client_exe(&client_version)
        .ok_or_else(|| CoreError::new("replay_version_invalid", "无法识别回放客户端版本"))?;
    let build = version
        .build_number()
        .ok_or_else(|| CoreError::new("replay_build_missing", "回放头不含客户端 build 号"))?;

    Ok(ReplayInspection {
        build,
        version: format!("{}.{}.{}", version.major, version.minor, version.patch),
    })
}

/// 预检上游已记录的 12 字节头部布局，只读取有上限的 JSON 元数据。
/// 上游 `meta_only` 本身不验证 magic 与 block_count；这里不臆造 magic 值，
/// 只限制长度、非零块数及其与文件长度相容，并让 serde 跳过其余元数据字段。
fn read_inspect_meta(path: &std::path::Path) -> Result<String, CoreError> {
    let mut file =
        File::open(path).map_err(|_| CoreError::new("replay_invalid", "无法读取回放文件"))?;
    let file_len = file
        .metadata()
        .map_err(|_| CoreError::new("replay_invalid", "无法读取回放文件信息"))?
        .len();
    if file_len < 12 {
        return Err(CoreError::new("replay_invalid", "回放头长度不足"));
    }
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)
        .map_err(|_| CoreError::new("replay_invalid", "无法读取回放头"))?;
    let block_count = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let metadata_len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if block_count == 0 || block_count > MAX_INSPECT_BLOCK_COUNT {
        return Err(CoreError::new(
            "replay_invalid",
            "回放头块数量超出可接受范围",
        ));
    }
    if metadata_len > MAX_INSPECT_METADATA_BYTES {
        return Err(CoreError::new(
            "metadata_budget_exceeded",
            "回放元数据超过预检大小上限",
        ));
    }
    let bytes_after_header = file_len - 12;
    if u64::from(metadata_len) > bytes_after_header {
        return Err(CoreError::new(
            "replay_invalid",
            "回放元数据长度超出文件大小",
        ));
    }
    let bytes_after_metadata = bytes_after_header - u64::from(metadata_len);
    if u64::from(block_count - 1) > bytes_after_metadata / 4 {
        return Err(CoreError::new(
            "replay_invalid",
            "回放头块数量与文件长度不符",
        ));
    }
    let mut metadata = vec![0_u8; metadata_len as usize];
    file.read_exact(&mut metadata)
        .map_err(|_| CoreError::new("replay_invalid", "回放元数据不完整"))?;
    let parsed: InspectMeta = serde_json::from_slice(&metadata)
        .map_err(|_| CoreError::new("replay_invalid", "回放元数据格式无效"))?;
    if parsed.client_version.len() > 64 {
        return Err(CoreError::new(
            "metadata_budget_exceeded",
            "回放客户端版本字段超过预检长度上限",
        ));
    }
    Ok(parsed.client_version)
}

pub fn parse_replay(
    options: &ParseOptions,
    mut progress: impl FnMut(ProgressEvent),
) -> Result<ReplayDataset, CoreError> {
    progress(stage("loading_replay"));
    // 身份摘要与解析使用同一份原始字节，避免二次读取间文件变化。
    let replay_bytes = std::fs::read(&options.replay_path)
        .map_err(|_| CoreError::new("replay_invalid", "无法读取回放数据或回放文件已损坏"))?;
    let analysis_source = crate::analysis::source_id(&replay_bytes);
    let replay = ReplayFile::from_bytes(&replay_bytes)
        .map_err(|_| CoreError::new("replay_invalid", "无法读取回放数据或回放文件已损坏"))?;
    drop(replay_bytes);
    let version = Version::try_from_client_exe(&replay.meta.clientVersionFromExe)
        .ok_or_else(|| CoreError::new("replay_version_invalid", "无法识别回放客户端版本"))?;
    let build = version
        .build_number()
        .ok_or_else(|| CoreError::new("replay_build_missing", "回放头不含客户端 build 号"))?;

    progress(stage("loading_build_data"));
    let constants = read_constants(options.constants_path.as_ref(), build)?;
    let data = game::load(
        &options.data_source,
        version,
        &options.locale,
        constants.as_ref(),
    )
    .map_err(|error| CoreError::new(error.code, error.message))?;

    progress(stage("scanning_packets"));
    let mut world = BattleWorld::new(&replay.meta, &data.provider, Some(&data.constants));
    world.set_shot_tracking(ShotTracking::Tracked);
    let decoder = PacketDecoder::builder()
        .version(version)
        .battle_constants(data.constants.battle())
        .common_constants(data.constants.common())
        .ships_constants(data.constants.ships())
        .player_member_map(data.constants.player_num_member_map())
        .bot_member_map(data.constants.bot_num_member_map())
        .build();
    let mut packet_parser = Parser::with_version(&data.specs, version);
    let mut remaining = replay.packet_data();
    let total_packet_bytes = remaining.len();
    let mut last_scan_percent = 0_u8;
    let mut collector = PacketCollector::default();
    let mut analysis_input = analysis_input::AnalysisInput::default();
    let mut packet_index = 0_u64;
    let verified_state_build = build_is_state_verified(build);
    let map_size_m = space::space_size(&data.vfs, &replay.meta.mapName)
        .filter(|size| *size > 0)
        .map(|size| f64::from(size) * BW_TO_METERS);
    let mut parse_truncated = false;

    while !remaining.is_empty() {
        let packet = match packet_parser.parse_packet(&mut remaining) {
            Ok(packet) => packet,
            Err(_) => {
                parse_truncated = true;
                break;
            }
        };
        if let Some((percent, current, total)) =
            scan_progress_step(total_packet_bytes, remaining.len(), last_scan_percent)
        {
            last_scan_percent = percent;
            progress(ProgressEvent::Progress {
                stage: "scanning_packets".to_string(),
                current,
                total: Some(total),
                unit: "bytes".to_string(),
            });
        }
        let clock_s = f64::from(packet.clock.seconds());
        world.process(&packet);
        let decoded = decoder.decode(&packet);
        packet_index += 1;
        analysis_input.observe(packet_index, clock_s, &packet.payload, &decoded.payload);
        // 记录轴终点：最后成功解码的包（其时钟可能低于最大有效时钟）。
        collector.note_packet(packet_index, clock_s);
        let mut packet_ctx = PacketContext::new(packet_index, clock_s);
        if !clock_s.is_finite() || clock_s <= 0.0 {
            // 部分包（常见为 ServerTick）的时钟会回退到 0。它可以参与世界状态更新，
            // 但不作为时间轴样本，也绝不覆盖最后一个有效时钟。
            //
            // 开场 BattleLogic 的 EntityCreate 时钟实测为 0（15.9 Maine），而
            // `state.missions.teamWinScore` 只出现在该包里；因此必须在跳过时间轴
            // 之前把目标分真值采集下来，其余 0 秒包仍不进入时序。
            if let DecodedPacketPayload::EntityCreate(create) = &decoded.payload {
                if initializes_before_clock_guard(clock_s, create.entity_type) {
                    collector.note_score_target(&create.props);
                    collector.note_opening_scores(&mut packet_ctx, &create.props);
                }
                // 本舰/敌舰的开局燃烧位是实际包字段；是否延续由连续观测窗口决定。
                if create.entity_type == "Vehicle" && clock_s.is_finite() && clock_s <= 0.0 {
                    collector.note_opening_burning_flags(
                        create.entity_id.raw(),
                        create.props.get("burningFlags").and_then(arg_u16),
                    );
                }
                // 区域实体也可能在 0 时钟创建；必须在跳过时间轴前采集实体映射证据。
                if create.entity_type == "InteractiveZone"
                    && let Some(index) = interactive_zone_index(&create.props)
                {
                    collector.note_zone_entity(&mut packet_ctx, create.entity_id.raw(), index);
                }
            }
            continue;
        }
        collector.record_valid_clock(clock_s);
        let mut force_state_sample = false;
        let mut property_arrivals = Vec::new();
        let mut heading_arrivals = HashMap::new();
        match decoded.payload {
            DecodedPacketPayload::EntityCreate(create) => {
                if create.entity_type == "SmokeScreen" {
                    collector.note_smoke_create(create.entity_id.raw(), clock_s);
                    force_state_sample = true;
                }
                // 只有 BattleLogic 实体的 state 带 missions.teamWinScore；首见即定，
                // 后续同字段更新不改量程。
                collector.note_score_target(&create.props);
                let entity = create.entity_id.raw();
                if create.entity_type == "InteractiveZone"
                    && let Some(index) = interactive_zone_index(&create.props)
                {
                    collector.note_zone_entity(&mut packet_ctx, entity, index);
                }
                if create.entity_type == "Vehicle" {
                    collector.note_entity_created(entity, clock_s);
                    collector.note_burning_flags(
                        &mut packet_ctx,
                        entity,
                        clock_s,
                        create.props.get("burningFlags").and_then(arg_u16),
                        "entity_create",
                    );
                    let heading = RawHeading {
                        source: HeadingSource::EntityCreate,
                        value: f64::from(create.rotation.yaw),
                        unit: HeadingUnit::Radians,
                        clock_s,
                    };
                    heading_arrivals.insert(entity, heading.clone());
                    if let Some(position) = world_position(WorldPos::new(
                        create.position.x,
                        create.position.y,
                        create.position.z,
                    )) {
                        collector.note_entity_create_pose(entity, clock_s, position, heading);
                    }
                    collector.record_visibility_properties(
                        entity,
                        clock_s,
                        create
                            .props
                            .get("visibilityFlags")
                            .and_then(ArgValue::as_u32),
                        create.props.get("isInvisible").and_then(arg_bool_u8),
                        "vehicle_entity_create_props",
                    );
                }
                let hp = create.props.get("health").and_then(arg_f64);
                let max_hp = create.props.get("maxHealth").and_then(arg_f64);
                let speed = create.props.get("serverSpeedRaw").and_then(arg_f64);
                if hp.is_some() || max_hp.is_some() || speed.is_some() {
                    property_arrivals.push((
                        entity,
                        hp,
                        max_hp,
                        speed.map(|value| value.max(0.0) as u32),
                    ));
                }
            }
            DecodedPacketPayload::EntityProperty(property) => {
                let entity = property.entity_id.raw();
                match property.property {
                    "burningFlags" => collector.note_burning_flags(
                        &mut packet_ctx,
                        entity,
                        clock_s,
                        property
                            .value
                            .as_u32()
                            .and_then(|value| u16::try_from(value).ok()),
                        "entity_property",
                    ),
                    "health" => {
                        property_arrivals.push((entity, arg_f64(&property.value), None, None))
                    }
                    "maxHealth" => {
                        property_arrivals.push((entity, None, arg_f64(&property.value), None))
                    }
                    "serverSpeedRaw" => property_arrivals.push((
                        entity,
                        None,
                        None,
                        arg_f64(&property.value).map(|value| value.max(0.0) as u32),
                    )),
                    "visibilityFlags" => collector.record_visibility_properties(
                        entity,
                        clock_s,
                        property.value.as_u32(),
                        None,
                        "vehicle_visibility_flags_property_packet",
                    ),
                    "isInvisible" => collector.record_visibility_properties(
                        entity,
                        clock_s,
                        None,
                        arg_bool_u8(&property.value),
                        "vehicle_is_invisible_property_packet",
                    ),
                    _ => {}
                }
            }
            DecodedPacketPayload::BasePlayerCreate(create) => collector.note_burning_flags(
                &mut packet_ctx,
                create.entity_id.raw(),
                clock_s,
                create.props.get("burningFlags").and_then(arg_u16),
                "base_player_create",
            ),
            DecodedPacketPayload::CellPlayerCreate(create) => collector.note_burning_flags(
                &mut packet_ctx,
                create.entity_id.raw(),
                clock_s,
                create.props.get("burningFlags").and_then(arg_u16),
                "cell_player_create",
            ),
            DecodedPacketPayload::Position(position) => {
                heading_arrivals.insert(
                    position.pid.raw(),
                    RawHeading {
                        source: HeadingSource::PositionPacket,
                        value: f64::from(position.rotation.yaw),
                        unit: HeadingUnit::Radians,
                        clock_s,
                    },
                );
            }
            DecodedPacketPayload::PlayerOrientation(orientation) => {
                if orientation.parent_id.raw() == 0 {
                    heading_arrivals.insert(
                        orientation.pid.raw(),
                        RawHeading {
                            source: HeadingSource::PlayerOrientation,
                            value: f64::from(orientation.rotation.yaw),
                            unit: HeadingUnit::Radians,
                            clock_s,
                        },
                    );
                }
            }
            DecodedPacketPayload::MinimapUpdate { updates, .. } => {
                force_state_sample = true;
                for update in updates.iter().filter(|update| !update.is_sentinel) {
                    heading_arrivals.insert(
                        update.entity_id.raw(),
                        RawHeading {
                            source: HeadingSource::MinimapUpdate,
                            value: f64::from(update.heading),
                            unit: HeadingUnit::Degrees,
                            clock_s,
                        },
                    );
                }
            }
            DecodedPacketPayload::DamageStat(entries) => {
                collector.record_damage_stat(clock_s, &entries);
            }
            DecodedPacketPayload::EntityLeave(leave) => {
                let entity = leave.entity_id.raw();
                collector.note_entity_left(entity, clock_s);
                collector.close_track(
                    entity,
                    TrackSource::WorldPosition,
                    clock_s,
                    TrackEndReason::EntityLeave,
                );
                collector.close_track(
                    entity,
                    TrackSource::MinimapVision,
                    clock_s,
                    TrackEndReason::ObservationGap,
                );
                collector.close_smoke(entity, clock_s, "entity_leave_packet");
                collector.push_last_known_observation(entity, clock_s, "entity_leave_packet");
                force_state_sample = true;
            }
            _ => {}
        }

        let view = world.view();
        collector.observe_packet(
            &mut packet_ctx,
            clock_s,
            &view,
            &property_arrivals,
            &heading_arrivals,
            &data.provider,
            version,
            verified_state_build,
        );
        collector.observe_legacy_layers(
            &mut packet_ctx,
            clock_s,
            &view,
            &data.provider,
            version,
            map_size_m,
        );
        if force_state_sample || collector.state_sample_due(clock_s) {
            collector.observe_state(clock_s, &view, verified_state_build);
        }
    }

    world.finish();
    let battle_result_clock = world
        .battle_result_clock()
        .map(|clock| f64::from(clock.0))
        .filter(|value| value.is_finite() && *value > 0.0);
    let view = world.view();
    let battle_start_clock =
        valid_battle_start_clock(view.battle_start_clock().map(|clock| f64::from(clock.0)));
    let battle_end_clock = view
        .battle_end_clock()
        .map(|clock| f64::from(clock.0))
        .filter(|value| value.is_finite() && *value > 0.0);
    let recorded_end_clock = collector.max_valid_clock.unwrap_or(0.0);
    drop(view);

    progress(stage("building_dataset"));
    let report = world.into_report();
    let roster = build_roster(
        &report,
        &data.provider,
        &data.japanese_catalogs,
        data.translation_locale.as_deref(),
    );
    let roster_by_entity = roster
        .iter()
        .filter_map(|entry| {
            entry
                .object_id
                .strip_prefix("ship:")
                .and_then(|raw| raw.parse::<u32>().ok())
                .map(|id| (id, entry))
        })
        .collect::<HashMap<_, _>>();
    let self_team_id = roster
        .iter()
        .find(|player| player.is_self)
        .and_then(|player| player.team_id);
    let base_clock = battle_start_clock.unwrap_or(0.0);
    let recorded_end_t_s = (recorded_end_clock - base_clock).max(0.0);
    let battle_end_t_s = battle_end_clock.map(|clock| (clock - base_clock).max(0.0));
    let battle_result_t_s = battle_result_clock.map(|clock| (clock - base_clock).max(0.0));
    let own_state = report.self_player().initial_state();
    let self_player = own_state
        .avatar_id()
        .map(|avatar| (own_state.entity_id().raw(), avatar.raw()));
    let analysis = analysis_input.finish(
        analysis_source,
        base_clock,
        recorded_end_t_s,
        &roster,
        self_player,
        parse_truncated,
        verified_state_build,
    );
    // D28 TP16 B04：在解析进程内有界生成 v2 发布投影。任何失败只降级为
    // `manifest.diagnostics` 并把原 v1 分析放回 chunk，不阻断基础播放。
    let roster_object_ids = roster
        .iter()
        .map(|entry| entry.object_id.clone())
        .collect::<HashSet<_>>();
    let analysis_context = ValidationContext {
        object_ids: &roster_object_ids,
        self_object_id: roster
            .iter()
            .find(|entry| entry.is_self)
            .map(|entry| entry.object_id.as_str()),
        recorded_end_s: Some(recorded_end_t_s),
    };
    let analysis_outcome = analysis_v2::generate(
        analysis,
        &analysis_context,
        None,
        &analysis_v2::AnalysisV2Budget::default(),
    );
    let analysis_v2_diagnostic = analysis_outcome.manifest_diagnostic();
    let analysis = analysis_outcome.payload;

    let mut diagnostics = Vec::new();
    if let Some(diagnostic) = analysis_v2_diagnostic {
        diagnostics.push(diagnostic);
    }
    if !data.build_match_verified {
        diagnostics.push(Diagnostic {
            code: "data_build_match_unverified".to_string(),
            message: "预置游戏数据没有 build 元数据，无法独立确认与回放匹配".to_string(),
        });
    }
    if !data.translations_loaded {
        diagnostics.push(Diagnostic {
            code: "translation_catalog_unavailable".to_string(),
            message: "未找到请求语言的翻译目录，名称可能回退为参数标识".to_string(),
        });
    }
    if roster
        .iter()
        .any(|entry| entry.ship_name_source == "japanese_original_unavailable")
    {
        diagnostics.push(Diagnostic {
            code: "japanese_ship_original_unavailable".to_string(),
            message: "部分日本舰船原舰名资源不可用；原名留空并保留实际目录的回退名称".to_string(),
        });
    }
    if battle_start_clock.is_none() {
        diagnostics.push(Diagnostic {
            code: "battle_start_clock_unavailable".to_string(),
            message: "未识别战斗开始时刻，时间以回放时钟起点为基准".to_string(),
        });
    }
    if parse_truncated {
        diagnostics.push(Diagnostic {
            code: "packet_stream_truncated".to_string(),
            message: "回放包流尾部无法继续解析，数据集只包含已解析部分".to_string(),
        });
    }
    if !verified_state_build {
        diagnostics.push(Diagnostic {
            code: "state_layers_build_unverified".to_string(),
            message: "状态图层仅在已实测 build 上启用".to_string(),
        });
    }
    if collector.receipt_overflow > 0 {
        diagnostics.push(Diagnostic {
            code: "context_receipt_overflow".to_string(),
            message: format!(
                "{} 条记录的同包子序号用尽，已被显式拒绝；不生成重复身份",
                collector.receipt_overflow
            ),
        });
    }

    let tracks = collector.finish_tracks(base_clock, recorded_end_t_s, report.presence());
    let mut events = collector.finish_events(base_clock, recorded_end_t_s);
    events.sort_by(|a, b| {
        a.t_s
            .total_cmp(&b.t_s)
            .then(a.stable_order.cmp(&b.stable_order))
    });
    let scores = collector.finish_scores(base_clock, self_team_id, &roster, recorded_end_t_s);
    let telemetry = collector.finish_telemetry(
        base_clock,
        &roster_by_entity,
        recorded_end_t_s,
        battle_start_clock.is_some(),
        report.presence(),
    );
    let state_layers = collector.finish_state_layers(
        base_clock,
        verified_state_build,
        recorded_end_t_s,
        report.presence(),
    );
    let live_stats = collector.finish_live_stats(base_clock, recorded_end_t_s, &report, &roster);
    let combat_layers =
        collector.finish_combat_layers(&data.provider, base_clock, recorded_end_t_s);
    let settlement = build_settlement(
        &report,
        &replay.meta,
        &data.provider,
        constants.as_ref(),
        &roster,
        base_clock,
    );

    let map_size_bw = space::space_size(&data.vfs, &replay.meta.mapName).filter(|size| *size > 0);
    if map_size_bw.is_none() {
        diagnostics.push(Diagnostic {
            code: "map_size_unavailable".to_string(),
            message: "对应 build 的 space.settings 中未读取到有效地图边长".to_string(),
        });
    }
    let metadata = ReplayMetadata {
        map: MapMetadata {
            name: replay.meta.mapName.clone(),
            display_name: resolved_map_display_name(
                &data.provider,
                &data.map_catalogs,
                &replay.meta.mapName,
                &replay.meta.mapDisplayName,
            ),
            space_size_bw: map_size_bw.map(f64::from),
            space_size_m: map_size_bw.map(|size| f64::from(size) * BW_TO_METERS),
            projection: MapProjection {
                name: "world_xz_centered_to_minimap_v1".to_string(),
                world_origin: "map_center".to_string(),
                world_x_axis: "+x_east".to_string(),
                world_z_axis: "+z_north_minimap_y_inverted".to_string(),
                native_minimap_size_px: 760,
                minimap_codec: MinimapCodec {
                    name: "raw_11bit_to_world_bw_v1".to_string(),
                    raw_bits: 11,
                    raw_min: 0,
                    raw_max: 2047,
                    raw_to_world_extent_bw: 5000,
                    raw_to_world_offset_bw: -2500,
                    bigworld_unit_m: 30,
                    raw_axes: "x_raw_to_world_x;y_raw_to_world_z".to_string(),
                },
            },
        },
        game_mode: Some(format!(
            "{:?}",
            wowsunpack::game_types::GameMode::from_id(replay.meta.gameMode as i32)
        )),
        game_type: replay.meta.gameType.clone(),
        match_group: replay.meta.matchGroup.clone(),
        scenario: scenario_name(&data.provider, &replay.meta.scenario),
        start_time_raw: Some(replay.meta.dateTime.clone()),
        timezone: None,
        timezone_source: "unverified_replay_header_has_no_timezone".to_string(),
        client_version: replay.meta.clientVersionFromExe.clone(),
        requested_locale: options.locale.clone(),
        translation_locale: data.translation_locale.clone(),
        version: ReplayVersion {
            major: version.major,
            minor: version.minor,
            patch: version.patch,
            build: Some(build),
        },
        players_per_team: replay.meta.playersPerTeam,
        teams_count: replay.meta.teamsCount,
        recording_view: "recording_player_client".to_string(),
    };
    let timing = BattleTiming {
        time_unit: "seconds".to_string(),
        time_basis: if battle_start_clock.is_some() {
            TimeBasis::BattleStartClock
        } else {
            TimeBasis::ReplayStartClock
        },
        time_basis_source: if battle_start_clock.is_some() {
            "battle_start_clock_packet"
        } else {
            "replay_clock_zero_fallback"
        }
        .to_string(),
        battle_start_game_clock_s: battle_start_clock,
        recorded_end_t_s,
        battle_end_t_s,
        battle_result_t_s,
        metadata_limit_t_s: Some(f64::from(replay.meta.duration)),
        recording_end_reason: if parse_truncated {
            crate::dataset::RecordingEndReason::ParserTruncated
        } else {
            crate::dataset::RecordingEndReason::PacketStreamEnded
        },
        recorded_end_receipt: collector
            .recorded_end_receipt
            .map(|receipt| receipt.rebased(base_clock)),
    };
    let chunks = vec![ChunkIndexEntry {
        id: "dataset".to_string(),
        file: "chunks/dataset.json".to_string(),
        start_t_s: 0.0,
        end_t_s: recorded_end_t_s,
        includes_pre_battle_samples: false,
    }];
    let manifest = ReplayManifest {
        schema_version: crate::dataset::SCHEMA_VERSION.to_string(),
        metadata,
        timing,
        roster,
        capabilities: capabilities(
            &tracks,
            &events,
            &scores,
            &telemetry,
            &state_layers,
            &combat_layers,
            &settlement,
        ),
        chunks,
        diagnostics,
    };
    let mut chat_messages: Vec<_> = report
        .game_chat()
        .iter()
        .filter_map(|message| {
            let clock = f64::from(message.clock.seconds());
            let text = message.message.trim();
            if !clock.is_finite() || clock < 0.0 || clock > recorded_end_clock || text.is_empty() {
                return None;
            }
            let channel = match message.channel {
                ChatChannel::Global => ReplayChatChannel::Global,
                ChatChannel::Team => ReplayChatChannel::Team,
                ChatChannel::Division => ReplayChatChannel::Division,
                ChatChannel::Unknown(_) => ReplayChatChannel::Unknown,
                ChatChannel::System => return None,
            };
            Some(ReplayChatMessage {
                t_s: clock - base_clock,
                sender: message.sender_name.chars().take(128).collect(),
                channel,
                text: text.chars().take(2048).collect(),
            })
        })
        .collect();
    chat_messages.sort_by(|left, right| left.t_s.total_cmp(&right.t_s));

    Ok(ReplayDataset {
        chat_messages,
        manifest,
        chunk: DatasetChunk {
            analysis: Some(analysis),
            schema_version: crate::dataset::SCHEMA_VERSION.to_string(),
            tracks,
            observations: collector.finish_observations(base_clock, recorded_end_t_s),
            events,
            scores,
            telemetry,
            state_layers,
            live_stats,
            combat_layers,
            settlement,
        },
    })
}

fn stage(name: &str) -> ProgressEvent {
    ProgressEvent::Stage {
        stage: name.to_string(),
    }
}

/// 扫包进度：按解压后包数据的真实字节数给出可核验的 1% 进阶。
///
/// 返回值 `(percent, current, total)`；不报 0%、不重复、不越过 100%。
/// `current` 只在真实消耗字节后增长，`total` 是解压后包数据总长；
/// 零包输入返回 `None`（不除零、不伪造 100%）。只有剩余字节归零才可能得到 100%。
fn scan_progress_step(
    total_bytes: usize,
    remaining_bytes: usize,
    last_percent: u8,
) -> Option<(u8, u64, u64)> {
    if total_bytes == 0 {
        return None;
    }
    let consumed = total_bytes.saturating_sub(remaining_bytes);
    if consumed == 0 {
        return None;
    }
    let percent = (consumed as u128 * 100 / total_bytes as u128) as u8;
    if percent == 0 || percent <= last_percent {
        return None;
    }
    Some((percent, consumed as u64, total_bytes as u64))
}

/// 从 GameParams 飞机条目提取真实类型；任一字段不可识别时整体缺失。
fn plane_type_info_from_param(
    param: &wowsunpack::game_params::types::Param,
) -> Option<PlaneTypeInfo> {
    let aircraft = param.aircraft()?;
    let species = param.species()?.known()?;
    let category = match aircraft.effective_category(Some(species)) {
        PlaneCategory::Consumable => "consumable",
        PlaneCategory::Controllable => "controllable",
        PlaneCategory::Airsupport => "airsupport",
    };
    Some(PlaneTypeInfo {
        category: Some(category.to_string()),
        species: Some(species.name().to_string()),
        ammo_type: Some(aircraft.ammo_type().to_string()),
    })
}

fn plane_type_info(provider: &GameMetadataProvider, params_id: u64) -> Option<PlaneTypeInfo> {
    let param = GameParamProvider::game_param_by_id(provider, GameParamId::from(params_id))?;
    plane_type_info_from_param(&param)
}

fn valid_clock(clock_s: f64) -> bool {
    clock_s.is_finite() && clock_s > 0.0
}

/// 战斗开始时钟：合法值 `0` 必须保留（上游 `firstWaiting` 允许 0），只排除缺失与非有限值。
fn valid_battle_start_clock(clock_s: Option<f64>) -> Option<f64> {
    clock_s.filter(|value| value.is_finite() && *value >= 0.0)
}

fn choose_finish_reason(
    report_finish_reason: Option<String>,
    constants_finish_reason: Option<String>,
) -> (Option<String>, &'static str) {
    if let Some(reason) = report_finish_reason {
        (Some(reason), "battle_report.finish_type")
    } else if let Some(reason) = constants_finish_reason {
        (Some(reason), "constants.FINISH_REASONS")
    } else {
        (None, "unavailable")
    }
}

fn max_health_telemetry_sample(
    observed_clock: f64,
    max_hp: f64,
    base_clock: f64,
    recorded_end_t_s: f64,
    source: &str,
) -> Option<TelemetrySample> {
    if !observed_clock.is_finite()
        || observed_clock < 0.0
        || !max_hp.is_finite()
        || max_hp < 0.0
        || !base_clock.is_finite()
        || base_clock < 0.0
        || !recorded_end_t_s.is_finite()
        || recorded_end_t_s < 0.0
    {
        return None;
    }
    let t_s = (observed_clock - base_clock).max(0.0);
    (t_s <= recorded_end_t_s).then(|| TelemetrySample {
        t_s,
        hp: None,
        max_hp: Some(max_hp),
        speed_raw: None,
        position: None,
        source: source.to_string(),
        valid_until_t_s: None,
    })
}

fn entity_from_object_id(object_id_value: &str) -> u32 {
    object_id_value
        .strip_prefix("ship:")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or_default()
}

/// Last raw clock in the single presence window containing this property arrival.
/// With no qualifying window, the value is valid only at its own arrival clock.
fn presence_window_end(presence: &PresenceLog, entity: u32, observed_clock: f64) -> f64 {
    let id = EntityId::from(entity);
    let last_seen = presence.last_seen(id).map(|clock| f64::from(clock.0));
    presence
        .windows
        .get(&id)
        .into_iter()
        .flatten()
        .filter_map(|window| {
            let entered = f64::from(window.entered.0);
            let end = window.left.map(|clock| f64::from(clock.0)).or(last_seen)?;
            (entered <= observed_clock && end >= observed_clock).then_some(end)
        })
        .max_by(f64::total_cmp)
        .unwrap_or(observed_clock)
}

/// 开局燃烧首样本的有效期终点（dataset 时间轴秒数）。
///
/// 取「连续观测窗口末尾」与「该舰首条正时钟燃烧样本」中较早者：窗口末尾排除
/// AOI 缺口之后的无观测区间，首次真实更新则把状态交棒给更新样本。
fn opening_burn_valid_until(
    window_end_clock: f64,
    first_update_clock: Option<f64>,
    base_clock: f64,
    recorded_end_t_s: f64,
) -> f64 {
    let handover = first_update_clock.map_or(window_end_clock, |first| window_end_clock.min(first));
    (handover - base_clock).min(recorded_end_t_s).max(0.0)
}

fn insert_max_health_sample(samples: &mut Vec<TelemetrySample>, sample: TelemetrySample) {
    if let Some(existing) = samples
        .iter_mut()
        .find(|existing| (existing.t_s - sample.t_s).abs() <= f64::EPSILON)
    {
        existing.max_hp = sample.max_hp;
    } else {
        samples.push(sample);
    }
}

fn object_id(entity_id: u32) -> String {
    format!("ship:{entity_id}")
}

fn plane_object_id(packed_id: u64) -> String {
    format!("plane:{packed_id}")
}

fn arg_f64(value: &ArgValue<'_>) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn arg_u16(value: &ArgValue<'_>) -> Option<u16> {
    value.as_u32().and_then(|value| u16::try_from(value).ok())
}

fn arg_bool_u8(value: &ArgValue<'_>) -> Option<bool> {
    value.uint_8_ref().map(|raw| *raw != 0)
}

/// 取 `FixedDict`（或有值的 `NullableFixedDict`）内容；其余变体返回 None。
fn arg_dict<'value, 'argtype>(
    value: &'value ArgValue<'argtype>,
) -> Option<&'value HashMap<&'argtype str, ArgValue<'argtype>>> {
    match value {
        ArgValue::FixedDict(dict) => Some(dict),
        ArgValue::NullableFixedDict(Some(dict)) => Some(dict),
        _ => None,
    }
}

/// `InteractiveZone` 创建包里的 `componentsState.controlPoint.index`。
///
/// 与上游 `handle_interactive_zone_create` 读同一字段；缺失（buff zone 或旧版）
/// 返回 `None`，不从数组位置或实体 id 猜。
fn interactive_zone_index(props: &HashMap<&str, ArgValue<'_>>) -> Option<usize> {
    let components = arg_dict(props.get("componentsState")?)?;
    let control_point = arg_dict(components.get("controlPoint")?)?;
    control_point
        .get("index")
        .and_then(ArgValue::as_i64)
        .and_then(|value| usize::try_from(value).ok())
}

/// `BattleLogic` 实体 `state.missions.teamWinScore` 的包内真值。
///
/// 只有该整数字段真实存在时才返回值。上游 `ScoringRules` 对同一字段使用
/// `unwrap_or(1000)`，兜底值与真值无法区分，因此这里不读 `view.scoring_rules()`，
/// 直接读包内字段；读不到即为未知，不伪装成 1000。
fn battle_logic_team_win_score(props: &HashMap<&str, ArgValue<'_>>) -> Option<i64> {
    let state = arg_dict(props.get("state")?)?;
    let missions = arg_dict(state.get("missions")?)?;
    missions
        .get("teamWinScore")
        .and_then(|value| value.as_i64())
}

/// `BattleLogic.state.missions.teamsScore` 的开局数组，键为包内数组下标。
///
/// 15.9 Maine 实测该字段只在 clock=0 的 BattleLogic `EntityCreate` 里给出
/// `150/150`，后续 PropertyUpdate 才变成 154；时间轴跳过 clock=0 后，
/// 首条正时钟样本会落在 8.57 s 的 154。这里只读取真实存在的整数 `score`，
/// 缺项或类型不符的条目直接跳过，不补 0。
fn battle_logic_team_scores(props: &HashMap<&str, ArgValue<'_>>) -> BTreeMap<usize, i64> {
    let Some(state) = props.get("state").and_then(arg_dict) else {
        return BTreeMap::new();
    };
    let Some(missions) = state.get("missions").and_then(arg_dict) else {
        return BTreeMap::new();
    };
    let Some(ArgValue::Array(teams)) = missions.get("teamsScore") else {
        return BTreeMap::new();
    };
    teams
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let score = arg_dict(entry)?.get("score")?.as_i64()?;
            Some((index, score))
        })
        .collect()
}

/// 该 EntityCreate 是否必须在「时钟为 0 即跳过时间轴」之前采集初始化状态。
///
/// 开场 BattleLogic 携带 `state.missions.teamWinScore`，实测其时钟为 0（15.9 Maine）；
/// 只放行这一种组合，其余实体与正时钟包都不走这条路径，0 秒事件也不会因此进入时序。
fn initializes_before_clock_guard(clock_s: f64, entity_type: &str) -> bool {
    (!clock_s.is_finite() || clock_s <= 0.0) && entity_type == "BattleLogic"
}

fn world_position(position: WorldPos) -> Option<Position> {
    let x_m = f64::from(position.x) * BW_TO_METERS;
    let z_m = f64::from(position.z) * BW_TO_METERS;
    (x_m.is_finite() && z_m.is_finite()).then_some(Position::WorldMeters { x_m, z_m })
}

/// 一组世界坐标的算术平均；只用于旧整轮字段，不参与逐发绘制。
fn average_position(values: &[Position]) -> Option<Position> {
    if values.is_empty() {
        return None;
    }
    let mut x_m = 0.0_f64;
    let mut z_m = 0.0_f64;
    for value in values {
        let Position::WorldMeters { x_m: x, z_m: z } = value else {
            return None;
        };
        x_m += x;
        z_m += z;
    }
    let count = values.len() as f64;
    Some(Position::WorldMeters {
        x_m: x_m / count,
        z_m: z_m / count,
    })
}
/// 把命中记录压缩为逐弹索引：`(owner, salvo_id, fired_at bits, shot_id) -> 最晚时钟的命中`。
///
/// 命中记录自带上游匹配到的齐射与发射时刻；同键重复记录（重复包／多视角）取最晚时钟，
/// 保证每条记录只消费一次。
fn index_salvo_hits(hits: &[RawSalvoHit]) -> BTreeMap<(u32, u32, u32, u32), RawSalvoHit> {
    let mut index: BTreeMap<(u32, u32, u32, u32), RawSalvoHit> = BTreeMap::new();
    for hit in hits {
        let key = (hit.owner_id, hit.salvo_id, hit.fired_at_bits, hit.shot_id);
        match index.get(&key) {
            Some(existing) if existing.clock >= hit.clock => {}
            _ => {
                index.insert(key, hit.clone());
            }
        }
    }
    index
}

/// 观测落弹时刻是否落在本轮齐射的可信区间内。
///
/// 必须晚于发射时刻且不越过记录末端；否则会写出负飞行时长或把结束时刻推到起点
/// 之前，此时降级为名义估算而不是保留这条观测。
fn valid_observed_t_s(t_s: f64, start_t_s: f64, recorded_end_t_s: f64) -> bool {
    t_s.is_finite() && t_s > start_t_s && t_s <= recorded_end_t_s
}

/// 单发投影的结束时刻：有观测落弹时用观测时刻，否则用该发名义时长。
fn shot_projection_end(
    start_t_s: f64,
    nominal_duration_s: f64,
    observed_t_s: Option<f64>,
) -> (f64, bool) {
    let nominal_end_t_s = start_t_s + nominal_duration_s;
    match observed_t_s.filter(|value| value.is_finite() && *value > start_t_s) {
        Some(value) => (value, true),
        None => (nominal_end_t_s, false),
    }
}

/// 整轮齐射投影的结束时刻与原因。
///
/// 取逐发结束时刻的最大值，再按记录末端裁剪；最晚结束来自观测命中时标
/// `observed_shell_hit`，来自上游 ballistic 估算时标 `estimated_ballistics`，
/// 其余仍是名义估算。
fn salvo_projection_end(
    nominal_end_t_s: f64,
    shot_end_t_s: &[f64],
    observed_end_max_t_s: Option<f64>,
    estimated_end_max_t_s: Option<f64>,
    recorded_end_t_s: f64,
) -> (f64, &'static str) {
    // 只取逐发结束的最大值；整轮名义终点只在没有逐发字段（旧数据集）时回退，
    // 否则会把「全部观测到较早落弹的轮次」重新拉回名义终点。
    let round_end_t_s = shot_end_t_s
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let round_end_t_s = if round_end_t_s.is_finite() {
        round_end_t_s
    } else {
        nominal_end_t_s
    };
    let effective_end_t_s = round_end_t_s.min(recorded_end_t_s);
    let end_reason = if round_end_t_s > recorded_end_t_s {
        "recorded_end"
    } else if observed_end_max_t_s
        .is_some_and(|value| value.is_finite() && (value - round_end_t_s).abs() < 1e-6)
    {
        "observed_shell_hit"
    } else if estimated_end_max_t_s
        .is_some_and(|value| value.is_finite() && (value - round_end_t_s).abs() < 1e-6)
    {
        "estimated_ballistics"
    } else {
        "nominal_duration_elapsed"
    };
    (effective_end_t_s, end_reason)
}

/// ballistic 估算缓存键：同一弹药在不同舰上速度可能不同，键必须包含速度桶。
fn ballistic_cache_key(params_id: u64, range_m: f64, speed_m_s: f64) -> (u64, i64, i64) {
    let range_bucket = (range_m / 10.0).round() as i64;
    let speed_bucket = (speed_m_s * 10.0).round() as i64;
    (params_id, range_bucket, speed_bucket)
}

/// 上游 ballistic 求解：把「水平距离 + 初速」换算成游戏内飞行时长（秒）。
///
/// 输入来自回放包（距离为 world × 30 的米、初速为包内 m/s），弹道参数来自
/// GameParams 的同一 `params_id`。只在参数完整且可解时返回；缺参数（例如某些
/// HE 缺 normalization／fuse_threshold）、超出射程或非正输入一律返回 `None`，
/// 由调用方降级为名义估算，不用默认值假造参数。
fn ballistic_flight_time(
    provider: &GameMetadataProvider,
    params_id: u64,
    range_m: f64,
    speed_m_s: f64,
) -> Option<f64> {
    if !range_m.is_finite() || range_m <= 1.0 || !speed_m_s.is_finite() || speed_m_s <= 0.0 {
        return None;
    }
    let shell = provider.resolve_shell_from_param_id(GameParamId::from(params_id))?;
    // `to_shell_info` 会把缺失的 bullet_mass／caliber／air_drag 默认为 0；
    // 飞行求解必须使用真实参数，任一非正都保守降级，不把 0 当作完整参数。
    if shell.mass_kg <= 0.0 || shell.caliber.value() <= 0.0 || shell.air_drag <= 0.0 {
        return None;
    }
    let mut params = wowsunpack::ballistics::ShellParams::from_shell_info(&shell)?;
    params.muzzle_velocity = wowsunpack::game_params::types::MetersPerSecond::new(speed_m_s as f32);
    let impact = wowsunpack::ballistics::solve_for_range(
        &params,
        wowsunpack::game_params::types::Meters::new(range_m as f32),
    )?;
    let seconds = f64::from(impact.time_to_target.value());
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// 与上游 `minimap-renderer/renderer.rs` 的 torpedo_position 保持同一转向口径。
fn torpedo_position(torpedo: &TorpedoData, elapsed_s: f32) -> WorldPos {
    let Some(maneuver) = &torpedo.maneuver_dump else {
        return WorldPos(*torpedo.origin + *torpedo.direction * elapsed_s);
    };
    let speed = torpedo.direction.x.hypot(torpedo.direction.z);
    if speed < 1e-6 {
        return torpedo.origin;
    }
    let yaw = torpedo.direction.x.atan2(torpedo.direction.z);
    let delta = maneuver.target_yaw - yaw;
    if delta.abs() < 1e-6 || maneuver.yaw_speed.abs() < 1e-6 {
        return WorldPos(*torpedo.origin + *torpedo.direction * elapsed_s);
    }
    let angular_speed = delta.signum() * maneuver.yaw_speed;
    let turn_duration = delta.abs() / maneuver.yaw_speed;
    let turn_t = elapsed_s.min(turn_duration);
    let yaw_t = yaw + angular_speed * turn_t;
    let ratio = speed / angular_speed;
    let straight_t = (elapsed_s - turn_duration).max(0.0);
    WorldPos::new(
        torpedo.origin.x
            + ratio * (-yaw_t.cos() + yaw.cos())
            + speed * maneuver.target_yaw.sin() * straight_t,
        torpedo.origin.y,
        torpedo.origin.z
            + ratio * (yaw_t.sin() - yaw.sin())
            + speed * maneuver.target_yaw.cos() * straight_t,
    )
}

/// 状态样本除采集回执外的字段是否相同；回执不参与“状态是否变化”的判断。
fn same_capture_zone_state(a: &CaptureZoneStateSample, b: &CaptureZoneStateSample) -> bool {
    a.t_s == b.t_s
        && a.team_id == b.team_id
        && a.invader_team_id == b.invader_team_id
        && a.capture_progress_fraction == b.capture_progress_fraction
        && a.capture_time_remaining_s == b.capture_time_remaining_s
        && a.has_invaders == b.has_invaders
        && a.both_inside == b.both_inside
        && a.is_enabled == b.is_enabled
}

fn push_capture_zone_state(
    zone: &mut RawCaptureZone,
    clock_s: f64,
    state: &wows_replays::analyzer::battle_controller::state::CapturePointState,
    enabled: bool,
    ctx: &mut PacketContext,
    overflow: &mut usize,
) {
    let probe = CaptureZoneStateSample {
        t_s: clock_s,
        team_id: (state.team_id >= 0).then_some(state.team_id),
        invader_team_id: (state.invader_team >= 0).then_some(state.invader_team),
        capture_progress_fraction: state.progress.0,
        capture_time_remaining_s: state.progress.1,
        has_invaders: state.has_invaders,
        both_inside: state.both_inside,
        is_enabled: enabled,
        receipt: None,
    };
    if zone
        .samples
        .last()
        .is_some_and(|(_, previous)| same_capture_zone_state(previous, &probe))
    {
        return;
    }
    let Some(receipt) = ctx.take() else {
        *overflow += 1;
        return;
    };
    zone.samples.push((
        clock_s,
        CaptureZoneStateSample {
            receipt: Some(receipt),
            ..probe
        },
    ));
}

fn minimap_position(position: NormalizedPos) -> Option<Position> {
    // Decoder represents raw 0 as -1.5. The (0,0) pair is the game's
    // visibility sentinel and must never become a map corner.
    let raw_x = ((f64::from(position.x) + 1.5) * 512.0).round();
    let raw_y = ((f64::from(position.y) + 1.5) * 512.0).round();
    if !raw_x.is_finite() || !raw_y.is_finite() {
        return None;
    }
    let x_raw = raw_x.clamp(0.0, 2047.0) as u16;
    let y_raw = raw_y.clamp(0.0, 2047.0) as u16;
    if x_raw == 0 && y_raw == 0 {
        return None;
    }
    Some(Position::Minimap11Bit {
        x_raw_11bit: x_raw,
        y_raw_11bit: y_raw,
    })
}

#[cfg(test)]
fn minimap_raw_world_m(raw: u16) -> f64 {
    (f64::from(raw) / 2047.0 * 5000.0 - 2500.0) * BW_TO_METERS
}

#[cfg(test)]
fn world_m_to_map_normalized(x_m: f64, z_m: f64, map_size_m: f64) -> (f64, f64) {
    (0.5 + x_m / map_size_m, 0.5 - z_m / map_size_m)
}

fn scenario_name(provider: &GameMetadataProvider, scenario: &str) -> Option<String> {
    if scenario.is_empty() {
        return None;
    }
    let key = TranslationKey::new(scenario.to_string());
    Some(
        provider
            .localized_name_from_id(&key)
            .unwrap_or_else(|| scenario.to_string()),
    )
}

/// 地图显示名的 catalog key：地图机器名的 basename 转 ASCII 大写。
///
/// 实测 `spaces/50_Gold_harbor` 的 zh catalog key 为 `IDS_SPACES/50_GOLD_HARBOR`。
/// 只取最后一个路径段，避免把 `spaces/` 带进 key；不按地图名硬编码译名。
fn map_display_name_translation_key(map_name: &str) -> Option<String> {
    let normalized = map_name.replace('\\', "/");
    let base = normalized.rsplit('/').next()?.trim();
    (!base.is_empty()).then(|| format!("IDS_SPACES/{}", base.to_ascii_uppercase()))
}

/// 在给定目录中按顺序取第一条命中的地图词条，返回 `(命中的 locale, 词条)`。
///
/// 判定与上游 `GameMetadataProvider::translate` 一致：gettext 未命中时原样返回 key。
fn map_display_name_from_catalogs(
    map_catalogs: &[(String, Catalog)],
    map_name: &str,
) -> Option<(String, String)> {
    let key = map_display_name_translation_key(map_name)?;
    map_catalogs.iter().find_map(|(locale, catalog)| {
        let value = catalog.gettext(&key);
        (value != key.as_str()).then(|| (locale.clone(), value.to_string()))
    })
}

/// 解析用户可见地图名：地图专用目录（`zh_sg` → `zh_cn`）优先，其次全局 provider，
/// 最后回放原始显示名。
///
/// 地图专用目录只服务地图名（D23.M4）：命中即用，并记录实际命中的 locale 便于排查；
/// 未命中时与既有行为一致——先查全局 provider 的 catalog，再回退回放原始显示名。
/// 两者都为空时返回 `None`；不猜测译名，也不把机器 id 伪装成显示名。
fn resolved_map_display_name(
    provider: &GameMetadataProvider,
    map_catalogs: &[(String, Catalog)],
    map_name: &str,
    raw_display_name: &str,
) -> Option<String> {
    if let Some((locale, value)) = map_display_name_from_catalogs(map_catalogs, map_name) {
        tracing::debug!(
            map = %map_name,
            locale = %locale,
            "地图显示名取自地图专用本地化目录"
        );
        return Some(value);
    }
    let localized = map_display_name_translation_key(map_name)
        .and_then(|key| provider.localized_name_from_id(&TranslationKey::new(key)));
    localized.or_else(|| {
        let raw = raw_display_name.trim();
        (!raw.is_empty()).then(|| raw_display_name.to_string())
    })
}

/// 日本舰船名称取值规则（可单测的纯判定）。
///
/// 只有 `ja` catalog 的命中值才是可验证的日文原名；`zh_tw` 目录给的是 Latin 转写
/// （实测 build 13357625：IDS_PJSB506 -> "Mutsu"、IDS_PJSD507 -> "Yūdachi"），
/// 只能作为 fallback，绝不进入 `ship_name`。
fn japanese_name_choice(
    ja: Option<String>,
    zh_tw: Option<String>,
    localized: Option<String>,
) -> (Option<String>, Option<String>, String) {
    if let Some(original) = ja {
        return (Some(original), localized, "ja".to_string());
    }
    (
        None,
        zh_tw.or(localized),
        "japanese_original_unavailable".to_string(),
    )
}

fn resolved_ship_name(
    vehicle: &wowsunpack::game_params::types::Param,
    provider: &GameMetadataProvider,
    japanese_catalogs: &[(String, Catalog)],
) -> (Option<String>, Option<String>, String) {
    let localized_name = provider.localized_name_from_param(vehicle);
    if vehicle.nation() == "Japan" {
        let key = provider.param_localization_id(vehicle.id());
        let lookup = |locale: &str| -> Option<String> {
            let key = key?;
            japanese_catalogs
                .iter()
                .filter(|(name, _)| name == locale)
                .find_map(|(_, catalog)| {
                    let value = catalog.gettext(key);
                    (!value.is_empty() && value != key).then(|| value.to_string())
                })
        };
        // 只有 `ja` catalog 的命中值才是可验证的日文原名。实测 build 13357625 的
        // `zh_tw` 目录给的是 Latin 转写（IDS_PJSB506 -> "Mutsu"、
        // IDS_PJSD507 -> "Yūdachi"），不能冒充原名，只能作为 fallback。
        return japanese_name_choice(lookup("ja"), lookup("zh_tw"), localized_name);
    }
    let source = if localized_name.is_some() {
        // 此值会由调用点替换为实际命中的 provider catalog。
        "translation_catalog".to_string()
    } else {
        "game_param_id_fallback".to_string()
    };
    (
        localized_name.or_else(|| Some(vehicle.id().to_string())),
        None,
        source,
    )
}

/// GameParams `Vehicle.level` → 名单舰级。`0` 视为未取到，不当作一级舰。
fn ship_tier_from_level(level: u32) -> Option<u32> {
    (level > 0).then_some(level)
}

/// GameParams `Vehicle.group` → 超舰级标记。空 group 为未知，不推断为普通舰。
fn supership_flag_from_group(group: &str) -> Option<bool> {
    let trimmed = group.trim();
    (!trimmed.is_empty()).then(|| trimmed.eq_ignore_ascii_case("superShip"))
}

fn build_roster(
    report: &BattleReport,
    provider: &GameMetadataProvider,
    japanese_catalogs: &[(String, Catalog)],
    translation_locale: Option<&str>,
) -> Vec<RosterEntry> {
    let self_team = report.self_player().initial_state().team_id();
    report
        .players()
        .iter()
        .map(|player| {
            let state = player.initial_state();
            let is_self = player.relation().is_self();
            let team_id = state.team_id();
            let relation = if team_id == self_team {
                TeamRelation::Friendly
            } else if team_id >= 0 {
                TeamRelation::Enemy
            } else {
                TeamRelation::Unknown
            };
            let (ship_name, ship_name_fallback, mut ship_name_source) =
                resolved_ship_name(player.vehicle(), provider, japanese_catalogs);
            if ship_name_source == "translation_catalog" {
                ship_name_source = translation_locale
                    .unwrap_or("translation_catalog")
                    .to_string();
            }
            let ship_class = player
                .vehicle()
                .species()
                .and_then(|species| species.known().cloned())
                .map(|species| format!("{species:?}"));
            // GameParams 条目的 `index` 是资源命名族使用的前缀（实测 Maine = `PASB111`，
            // 对应 `gui/ships_silhouettes/PASB111.png`）；空串按缺失处理。
            let ship_asset_key =
                Some(player.vehicle().index().to_string()).filter(|key| !key.is_empty());
            // 舰级与超舰级只取 GameParams 的 level/group；缺失保留 None，不按舰名猜。
            let vehicle_data = player.vehicle().vehicle();
            let ship_tier = vehicle_data
                .map(|vehicle| vehicle.level())
                .and_then(ship_tier_from_level);
            let is_supership = vehicle_data
                .map(|vehicle| vehicle.group())
                .and_then(supership_flag_from_group);
            let object_id = player
                .vehicle_entity()
                .map(|vehicle| object_id(vehicle.id().raw()))
                .unwrap_or_else(|| format!("player:{:?}", state.player_id()));
            let raw_name = state.username();
            let display_name = if state.is_bot() && raw_name.starts_with("IDS_") {
                provider
                    .localized_name_from_id(&TranslationKey::new(raw_name.to_string()))
                    .or_else(|| Some(raw_name.to_string()))
            } else {
                Some(raw_name.to_string())
            };
            RosterEntry {
                object_id,
                display_name,
                ship_name,
                ship_name_fallback,
                ship_name_source,
                ship_asset_key,
                ship_tier,
                is_supership,
                ship_class,
                team_id: Some(team_id),
                relation,
                is_self,
                is_bot: state.is_bot(),
            }
        })
        .collect()
}

fn unavailable_field<T>(reason: &str) -> FieldValue<T> {
    FieldValue {
        availability: Availability::Unavailable,
        source: "unavailable".to_string(),
        value: None,
        reason: Some(reason.to_string()),
    }
}

fn build_settlement(
    report: &BattleReport,
    replay_meta: &wows_replays::ReplayMeta,
    provider: &GameMetadataProvider,
    constants: Option<&Value>,
    roster: &[RosterEntry],
    _base_clock: f64,
) -> Settlement {
    let raw_results = report
        .battle_results()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let resolved = raw_results
        .clone()
        .zip(constants)
        .map(|(raw, constants)| resolve_battle_results(raw, constants));
    let normalized = try_replay_timestamp(replay_meta).map(|_| {
        NormalizedBattleReport::from_battle_report(
            report,
            replay_meta,
            provider,
            constants.unwrap_or(&Value::Null),
        )
    });
    let battle_result = normalized
        .as_ref()
        .and_then(|value| {
            value
                .metadata
                .results_battle_result
                .or(value.metadata.battle_result)
        })
        .or_else(|| report.battle_result().copied());
    let final_result = battle_result.map(|result| match result {
        BattleResult::Win(_) => "victory".to_string(),
        BattleResult::Loss(_) => "defeat".to_string(),
        BattleResult::Draw => "draw".to_string(),
    });
    let final_result_source = if normalized
        .as_ref()
        .is_some_and(|value| value.metadata.results_battle_result.is_some())
        || resolved
            .as_ref()
            .and_then(|value| value.pointer("/commonList/winner_team_id"))
            .is_some()
    {
        "settlement_packet"
    } else if battle_result.is_some() {
        "battle_end_packet"
    } else {
        "unavailable"
    };
    let winning_team_id = resolved
        .as_ref()
        .and_then(|value| value.pointer("/commonList/winner_team_id"))
        .and_then(Value::as_i64)
        .or_else(|| match battle_result {
            Some(BattleResult::Win(team) | BattleResult::Loss(team)) => Some(i64::from(team)),
            _ => None,
        });
    let constants_finish_reason = resolved
        .as_ref()
        .and_then(|value| value.pointer("/commonList/win_type_id"))
        .and_then(Value::as_i64)
        .and_then(|id| {
            constants
                .and_then(|value| value.pointer(&format!("/FINISH_REASONS/{id}")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let report_finish_reason = report.finish_type().and_then(|value| {
        value
            .known()
            .map(|reason| reason.name().to_string())
            .or_else(|| value.unknown().cloned())
    });
    let (finish_reason, finish_reason_source) =
        choose_finish_reason(report_finish_reason, constants_finish_reason);

    let mut players = Vec::new();
    let mut self_rewards = Rewards {
        base_xp: unavailable_field("回放未提供可解析的服务器结算经验字段"),
        total_xp: unavailable_field("回放未提供可解析的服务器结算经验字段"),
        credits: unavailable_field("净银币口径未由已验证结算字段提供"),
    };
    for (index, player) in report.players().iter().enumerate() {
        let object_id = roster
            .get(index)
            .map(|entry| entry.object_id.clone())
            .unwrap_or_else(|| format!("player:{:?}", player.initial_state().player_id()));
        let player_results = resolved.as_ref().and_then(|root| {
            let db_id = player.initial_state().db_id();
            root.pointer(&format!("/playersPublicInfo/{}", db_id.0))
        });
        let has_server_player = player_results.is_some_and(Value::is_object);
        let normalized_player = normalized
            .as_ref()
            .and_then(|value| value.players.get(index));
        let damage_server = normalized_player
            .and_then(|value| value.server_results.as_ref())
            .and_then(|value| value.damage);
        let damage_observed = normalized_player.map(|value| value.observed_results.damage);
        let kills_server = normalized_player
            .and_then(|value| value.server_results.as_ref())
            .and_then(|value| value.kills)
            .and_then(|value| u64::try_from(value).ok());
        let kills_observed = normalized_player
            .map(|value| value.observed_results.kills)
            .and_then(|value| u64::try_from(value).ok());
        let damage = if let Some(value) = damage_server {
            FieldValue {
                availability: Availability::Available,
                source: "settlement_public_results".into(),
                value: Some(value),
                reason: None,
            }
        } else if let Some(value) = damage_observed {
            FieldValue {
                availability: Availability::Partial,
                source: "packet_observed".into(),
                value: Some(value),
                reason: Some("服务器结算未提供，这里显示回放中记录的值。".into()),
            }
        } else if has_server_player {
            unavailable_field("服务器结算对象缺少 damage")
        } else {
            unavailable_field("没有可解析的服务器结算对象")
        };
        let kills = if let Some(value) = kills_server {
            FieldValue {
                availability: Availability::Available,
                source: "settlement_public_results".into(),
                value: Some(value),
                reason: None,
            }
        } else if let Some(value) = kills_observed {
            FieldValue {
                availability: Availability::Partial,
                source: "packet_observed".into(),
                value: Some(value),
                reason: Some("服务器结算未提供，这里显示回放中记录的值。".into()),
            }
        } else if has_server_player {
            unavailable_field("服务器结算对象缺少击沉计数")
        } else {
            unavailable_field("没有可解析的服务器结算对象")
        };

        let ribbon_fields_present = player_results
            .and_then(Value::as_object)
            .is_some_and(|fields| fields.keys().any(|key| key.starts_with("RIBBON_")));
        let ribbons = if ribbon_fields_present {
            let mut items = normalized_player
                .map(|normalized| {
                    normalized
                        .ribbons
                        .iter()
                        .map(|ribbon| SettlementItem {
                            key: ribbon.name.clone(),
                            label: ribbon.display_name.clone(),
                            count: ribbon.count,
                            description: Some(ribbon.description.clone()),
                            is_subribbon: Some(ribbon.is_subribbon),
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            items.sort_by(|a, b| a.key.cmp(&b.key));
            FieldValue {
                availability: Availability::Available,
                source: "settlement_public_results".into(),
                value: Some(items),
                reason: None,
            }
        } else {
            unavailable_field("结算对象未包含可识别的 RIBBON_* 字段")
        };
        let achievements = if player_results
            .and_then(|value| value.get("achievements"))
            .and_then(Value::as_array)
            .is_some()
        {
            let items = normalized_player
                .map(|normalized| {
                    normalized
                        .achievements
                        .iter()
                        .map(|achievement| SettlementItem {
                            key: achievement.name.clone(),
                            label: achievement.display_name.clone(),
                            count: u64::try_from(achievement.count).unwrap_or(0),
                            description: Some(achievement.description.clone()),
                            is_subribbon: None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            FieldValue {
                availability: Availability::Available,
                source: "settlement_public_results".into(),
                value: Some(items),
                reason: None,
            }
        } else {
            unavailable_field("结算对象未包含 achievements 数组")
        };

        if player.relation().is_self() {
            let raw_xp = normalized_player
                .and_then(|value| value.server_results.as_ref())
                .and_then(|value| value.raw_xp)
                .and_then(|value| u64::try_from(value).ok());
            let total_xp = normalized_player
                .and_then(|value| value.server_results.as_ref())
                .and_then(|value| value.xp)
                .and_then(|value| u64::try_from(value).ok());
            self_rewards.base_xp = raw_xp.map_or_else(
                || unavailable_field("服务器结算未提供 raw_exp"),
                |value| FieldValue {
                    availability: Availability::Available,
                    source: "settlement_public_results.raw_exp".into(),
                    value: Some(value),
                    reason: None,
                },
            );
            self_rewards.total_xp = total_xp.map_or_else(
                || unavailable_field("服务器结算未提供 exp"),
                |value| FieldValue {
                    availability: Availability::Available,
                    source: "settlement_public_results.exp".into(),
                    value: Some(value),
                    reason: None,
                },
            );
        }
        players.push(PlayerSettlement {
            object_id,
            damage,
            kills,
            ribbons,
            achievements,
            survived: normalized_player.and_then(|value| value.survived),
        });
    }
    let availability = if !players.is_empty() || final_result.is_some() {
        Availability::Partial
    } else {
        Availability::Unknown
    };
    Settlement {
        availability,
        source: if resolved.is_some() {
            "settlement_packet"
        } else if battle_result.is_some() {
            "battle_end_packet"
        } else {
            "unavailable"
        }
        .to_string(),
        final_result,
        final_result_source: final_result_source.to_string(),
        winning_team_id,
        finish_reason,
        finish_reason_source: finish_reason_source.to_string(),
        players,
        self_rewards,
    }
}

fn capabilities(
    tracks: &[TrackSegment],
    events: &[BattleEvent],
    scores: &[TeamScoreTrack],
    telemetry: &[ShipTelemetry],
    state_layers: &StateLayers,
    combat_layers: &CombatLayers,
    settlement: &Settlement,
) -> Vec<DataCapability> {
    let capability =
        |feature: &str, present: bool, source: &str, empty_reason: &str| DataCapability {
            feature: feature.to_string(),
            availability: if present {
                Availability::Partial
            } else {
                Availability::Unknown
            },
            source: present.then(|| source.to_string()),
            reason: (!present).then(|| empty_reason.to_string()),
        };
    vec![
        capability(
            "position_tracks",
            !tracks.is_empty(),
            "world_position_timeline_and_minimap_packets",
            "没有可用位置样本",
        ),
        capability(
            "battle_events",
            !events.is_empty(),
            "battle_world_event_state",
            "没有可用事件样本",
        ),
        capability(
            "team_scores",
            scores.iter().any(|score| !score.samples.is_empty()),
            "BattleLogic.team_scores",
            "没有可用积分样本",
        ),
        capability(
            "ship_telemetry",
            !telemetry.is_empty(),
            "entity_property_packets",
            "没有可用本舰或舰船属性样本",
        ),
        DataCapability {
            feature: "smoke".into(),
            availability: state_layers.smoke.availability.clone(),
            source: state_layers.smoke.source.clone(),
            reason: state_layers.smoke.reason.clone(),
        },
        DataCapability {
            feature: "radar_activation".into(),
            availability: state_layers.radar.availability.clone(),
            source: state_layers.radar.source.clone(),
            reason: state_layers.radar.reason.clone(),
        },
        DataCapability {
            feature: "consumable_activations".into(),
            availability: state_layers.consumables.availability.clone(),
            source: state_layers.consumables.source.clone(),
            reason: state_layers.consumables.reason.clone(),
        },
        DataCapability {
            feature: "capture_zones".into(),
            availability: state_layers.capture_zones.availability.clone(),
            source: state_layers.capture_zones.source.clone(),
            reason: state_layers.capture_zones.reason.clone(),
        },
        DataCapability {
            feature: "visibility_reasons".into(),
            availability: state_layers.visibility.availability.clone(),
            source: state_layers.visibility.source.clone(),
            reason: state_layers.visibility.reason.clone(),
        },
        DataCapability {
            feature: "shell_salvos".into(),
            availability: combat_layers.shell_salvos.availability.clone(),
            source: combat_layers.shell_salvos.source.clone(),
            reason: combat_layers.shell_salvos.reason.clone(),
        },
        DataCapability {
            feature: "torpedoes".into(),
            availability: combat_layers.torpedoes.availability.clone(),
            source: combat_layers.torpedoes.source.clone(),
            reason: combat_layers.torpedoes.reason.clone(),
        },
        DataCapability {
            feature: "planes".into(),
            availability: combat_layers.planes.availability.clone(),
            source: combat_layers.planes.source.clone(),
            reason: combat_layers.planes.reason.clone(),
        },
        DataCapability {
            feature: "settlement".into(),
            availability: settlement.availability.clone(),
            source: Some(settlement.source.clone()),
            reason: None,
        },
    ]
}

fn build_is_state_verified(build: u32) -> bool {
    VERIFIED_STATE_BUILDS.contains(&build)
}

fn read_constants(path: Option<&PathBuf>, replay_build: u32) -> Result<Option<Value>, CoreError> {
    let Some(path) = path else { return Ok(None) };
    let bytes = std::fs::read(path)
        .map_err(|_| CoreError::new("constants_unreadable", "无法读取管理员提供的结算常量文件"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        CoreError::new("constants_invalid", "管理员提供的结算常量文件不是有效 JSON")
    })?;
    let constants_build = value.pointer("/VERSION/BUILD").and_then(Value::as_u64);
    if constants_build != Some(u64::from(replay_build)) {
        return Err(CoreError::new(
            "data_build_mismatch",
            "结算常量文件 build 与回放不匹配",
        ));
    }
    Ok(Some(value))
}

/// 单个包的采集上下文：包序号、包原始时钟与同包子序分配。
///
/// 子序号用尽时返回 `None`，调用方必须拒绝该条记录并计数；不得用饱和加法
/// 生成重复身份。子序号按包内**稳定顺序**分配，因此所有产生记录的
/// `HashMap` 来源必须先排序。
struct PacketContext {
    clock_s: f64,
    record_index: u64,
    next_sub: u32,
}

impl PacketContext {
    fn new(record_index: u64, clock_s: f64) -> Self {
        Self {
            clock_s,
            record_index,
            next_sub: 0,
        }
    }

    fn take(&mut self) -> Option<PacketReceipt> {
        let sub_index = self.next_sub;
        self.next_sub = self.next_sub.checked_add(1)?;
        Some(PacketReceipt {
            t_s: self.clock_s,
            record_index: self.record_index,
            sub_index,
            sub_index_unverified: false,
        })
    }
}

/// 一条 `InteractiveZone` 创建证据；前缀查询按回执筛出当时可见的部分。
struct RawZoneCreate {
    entity_id: u32,
    index: usize,
    receipt: PacketReceipt,
}

/// 开局分数原始证据：值与真实开局包的采集回执。
struct OpeningScoreSeed {
    value: i64,
    receipt: PacketReceipt,
}

#[derive(Default)]
struct PacketCollector {
    max_valid_clock: Option<f64>,
    /// 最后成功解码包的采集批次；记录终点不能只按时钟秒断言。
    recorded_end_receipt: Option<PacketReceipt>,
    tracks: Vec<RawTrack>,
    current_tracks: HashMap<(u32, TrackSource), usize>,
    last_position_clock: HashMap<(u32, TrackSource), (u64, Option<RawHeading>)>,
    first_seen: HashSet<u32>,
    events: Vec<RawEvent>,
    next_event_order: u64,
    kill_count: usize,
    cap_previous: HashMap<usize, Option<i64>>,
    burn_flags_samples: Vec<RawBurnFlagsSample>,
    /// clock=0 Vehicle `EntityCreate` 里真实存在的 `burningFlags`；只用于补 t=0 首样本。
    opening_burn_flags: HashMap<u32, u16>,
    burn_previous: HashMap<u32, (f64, u16)>,
    consumables_seen: HashSet<(u32, String, u32)>,
    score_values: BTreeMap<usize, Vec<ScoreSample>>,
    /// clock=0 BattleLogic `EntityCreate` 里的开局 `teamsScore`；只用于独立开局证据。
    opening_scores: BTreeMap<usize, OpeningScoreSeed>,
    /// `InteractiveZone` 创建证据（实体→`controlPoint.index`），按采集顺序保存。
    zone_creates: Vec<RawZoneCreate>,
    zone_seen: HashSet<(u32, usize)>,
    /// 采集回执子序号用尽的记录数；非零时输出诊断，相关记录被显式拒绝。
    receipt_overflow: usize,
    /// 回放包 `BattleLogic.state.missions.teamWinScore` 的真值；读到才填。
    score_target: Option<i64>,
    telemetry: HashMap<u32, Vec<TelemetrySample>>,
    roster_max_health: HashMap<u32, (f64, f64)>,
    health_seen: HashSet<u32>,
    speed_seen: HashSet<u32>,
    max_health_source: HashMap<u32, String>,
    smoke: BTreeMap<u32, RawSmoke>,
    smoke_create_clock: HashMap<u32, f64>,
    last_state_sample: Option<f64>,
    minimap_previous: HashMap<u32, bool>,
    minimap_last_observed: HashMap<u32, (f64, Position)>,
    observations: Vec<ObservationSample>,
    radar_activations: Vec<RawRadar>,
    radar_ranges: HashMap<u32, (RawRadarRange, RawRadarRange)>,
    consumable_activations: Vec<RawConsumable>,
    damage_totals: BTreeMap<(String, String), f64>,
    live_damage_samples: Vec<(f64, f64)>,
    consumables_all_seen: HashSet<(u32, String, u32)>,
    capture_zones: BTreeMap<usize, RawCaptureZone>,
    /// key = (owner, salvo_id, 首弹 shot_id, fired_at bits)。
    ///
    /// 同一次开火可能分多个 SHOTS_PACK 包到达且共享 salvo_id，同一个包也可能被
    /// 多视角重复转发；首弹 shot_id 是上游 `SalvoEvent::first_shot` 的判别键，
    /// 只用 fired_at 会把同钟多包合并并静默丢包。
    shell_salvos: BTreeMap<(u32, u32, u32, u32), RawShellSalvo>,
    /// 本次扫描内已采集的命中记录（compact 自有字段，不保留整局 HitHistory）。
    salvo_hits: Vec<RawSalvoHit>,
    salvo_hit_seen: HashSet<(u32, u32, u32, u32, u64)>,
    torpedoes: BTreeMap<(u32, u32, u32), RawTorpedo>,
    previous_torpedoes: HashSet<(u32, u32, u32)>,
    planes: BTreeMap<(u32, u64), RawPlane>,
    visibility_states: HashMap<u32, RawVisibilityState>,
    death_clocks: HashMap<u32, f64>,
    visibility_samples: Vec<VisibilitySample>,
    flags_observed: bool,
    consumables_observed: bool,
}

#[derive(Default)]
struct RawTrack {
    entity_id: u32,
    source: Option<TrackSource>,
    start_clock: f64,
    end_clock: Option<f64>,
    end_reason: Option<TrackEndReason>,
    samples: Vec<RawTrackSample>,
}

#[derive(Debug, Clone, PartialEq)]
struct RawHeading {
    source: HeadingSource,
    value: f64,
    unit: HeadingUnit,
    clock_s: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct RawTrackSample {
    clock_s: f64,
    position: Position,
    heading: Option<RawHeading>,
}

#[derive(Debug, Clone)]
struct RawBurnFlagsSample {
    entity_id: u32,
    clock_s: f64,
    raw_flags: u16,
    source: &'static str,
}

struct RawEvent {
    clock: f64,
    kind: &'static str,
    actor: Option<u32>,
    target: Option<u32>,
    related: Vec<u32>,
    position: Option<Position>,
    cause: Option<String>,
    detail: Option<String>,
    source: &'static str,
    quality: &'static str,
    order: u64,
    receipt: Option<PacketReceipt>,
}

#[derive(Default)]
struct RawSmoke {
    start_clock: f64,
    end_clock: Option<f64>,
    end_reason: Option<String>,
    radius_m: Option<f64>,
    radius_clock: Option<f64>,
    center_samples: Vec<(f64, Position)>,
    geometry_samples: Vec<(f64, Vec<Position>)>,
}

struct RawRadar {
    entity_id: u32,
    kind: String,
    start_clock: f64,
    duration_s: f64,
    range_m: Option<f64>,
    range_source: Option<String>,
}

/// 一艘舰的雷达或水听作用半径及其来源。
#[derive(Default, Clone)]
struct RawRadarRange {
    range_m: Option<f64>,
    source: Option<String>,
}

struct RawConsumable {
    entity_id: u32,
    kind: String,
    start_clock: f64,
    duration_s: f64,
    receipt: PacketReceipt,
}

#[derive(Default)]
struct RawCaptureZone {
    center: Option<Position>,
    radius_m: Option<f64>,
    control_point_type: Option<String>,
    samples: Vec<(f64, CaptureZoneStateSample)>,
}

struct RawShellSalvo {
    owner_id: u32,
    salvo_id: u32,
    /// `ArtillerySalvo::params_id`；上游 ballistic 求解用它取弹道参数。
    params_id: u64,
    /// 该包的首弹 shot_id；同 salvo_id 多包时用于区分记录。
    first_shot: u32,
    /// 发射包时钟的原始 f32 位；命中记录按同一字段精确关联。
    fired_at_bits: u32,
    start_clock: f64,
    nominal_end_clock: f64,
    weapon_kind: String,
    shot_count: usize,
    /// 逐发投影证据：每发保留自己的炮口、瞄准点与名义时长。
    shots: Vec<RawShellShot>,
    /// 整轮平均炮口；只作旧字段兼容，不再用于逐发绘制。
    origin: Position,
    /// 整轮平均瞄准点；只作旧字段兼容。
    aim: Position,
}

/// 单发炮弹的原始投影字段。
struct RawShellShot {
    shot_id: u32,
    origin: Position,
    aim: Position,
    /// 该发自己的名义飞行时长（serverTimeLeft 或距离／初速估算）。
    duration_s: f64,
    /// 回放包内的初速（m/s）；上游 ballistic 求解可用它作为 muzzle_velocity。
    speed_m_s: f64,
    /// 该发水平飞行距离（米），来自本发包的 origin → target。
    horizontal_m: f64,
}

/// 一条命中记录，只保留投影需要的最小字段。
#[derive(Debug, Clone)]
struct RawSalvoHit {
    owner_id: u32,
    salvo_id: u32,
    fired_at_bits: u32,
    shot_id: u32,
    clock: f64,
    hit_type: String,
    position: Position,
}

struct RawTorpedo {
    owner_id: u32,
    shot_id: u32,
    salvo_id: u32,
    start_clock: f64,
    end_clock: Option<f64>,
    end_reason: Option<String>,
    updates: Vec<(f64, TorpedoUpdate)>,
    samples: Vec<(f64, Position)>,
    last_updated_clock: Option<f64>,
    last_sample_clock: Option<f64>,
    outside_map: bool,
}

struct RawPlane {
    packed_id: u64,
    owner_id: u32,
    receiver_id: u32,
    team_id: u32,
    params_id: u64,
    intervals: Vec<(f64, Option<f64>, Option<String>)>,
    segments: Vec<Vec<(f64, Position)>>,
    last_updated_clock: Option<f64>,
    active: bool,
}

#[derive(Default)]
struct RawVisibilityState {
    present: bool,
    flags: Option<u32>,
    flags_clock: Option<f64>,
    is_invisible: Option<bool>,
    is_invisible_clock: Option<f64>,
}

type PropertyArrival = (u32, Option<f64>, Option<f64>, Option<u32>);

impl PacketCollector {
    /// 记录最后成功解码包的采集批次；只有有限时钟才可作为回执。
    ///
    /// 它证明“扫描已到达该包”，与 `recorded_end_t_s`（最大有效时钟）分开：
    /// 时钟回退时最后包的时钟可能更小，不能把最大时钟包冒充扫描终点。
    fn note_packet(&mut self, record_index: u64, clock_s: f64) {
        if !clock_s.is_finite() {
            // 最后一个包没有可核实时钟：不能把它之前的包冒充扫描终点。
            self.recorded_end_receipt = None;
            return;
        }
        self.recorded_end_receipt = Some(PacketReceipt {
            t_s: clock_s,
            record_index,
            sub_index: 0,
            sub_index_unverified: false,
        });
    }

    fn record_valid_clock(&mut self, clock_s: f64) {
        if clock_s.is_finite() && clock_s > 0.0 {
            self.max_valid_clock = Some(self.max_valid_clock.unwrap_or(0.0).max(clock_s));
        }
    }

    fn record_damage_stat(
        &mut self,
        clock_s: f64,
        entries: &[wows_replays::analyzer::decoder::DamageStatEntry],
    ) {
        if !valid_clock(clock_s) {
            return;
        }
        let mut saw_enemy = false;
        for entry in entries {
            if entry.category.known() != Some(&DamageStatCategory::Enemy)
                || !entry.total.is_finite()
            {
                continue;
            }
            saw_enemy = true;
            let weapon = entry
                .weapon
                .known()
                .map(|weapon| format!("{weapon:?}"))
                .or_else(|| entry.weapon.unknown().map(|raw| format!("unknown:{raw}")))
                .unwrap_or_else(|| "unknown".to_string());
            self.damage_totals
                .insert((weapon, "ENEMY".to_string()), entry.total);
        }
        if saw_enemy {
            let total = self.damage_totals.values().sum::<f64>();
            if total.is_finite() {
                self.live_damage_samples.push((clock_s, total));
            }
        }
    }

    fn state_sample_due(&self, clock_s: f64) -> bool {
        self.last_state_sample
            .is_none_or(|last| clock_s - last >= STATE_SAMPLE_INTERVAL_S)
    }

    fn note_entity_created(&mut self, entity_id: u32, clock_s: f64) {
        if self
            .visibility_states
            .get(&entity_id)
            .is_some_and(|state| state.present)
        {
            return;
        }
        self.burn_previous.remove(&entity_id);
        let state = self.visibility_states.entry(entity_id).or_default();
        state.present = true;
        state.flags = None;
        state.flags_clock = None;
        state.is_invisible = None;
        state.is_invisible_clock = None;
        self.push_visibility_sample(entity_id, clock_s, "entity_create_packet", None);
    }

    fn note_entity_create_pose(
        &mut self,
        entity_id: u32,
        clock_s: f64,
        position: Position,
        heading: RawHeading,
    ) {
        self.last_position_clock.insert(
            (entity_id, TrackSource::WorldPosition),
            (clock_s.to_bits(), Some(heading.clone())),
        );
        self.push_track_point(
            entity_id,
            TrackSource::WorldPosition,
            clock_s,
            position,
            Some(heading),
        );
    }

    fn note_entity_left(&mut self, entity_id: u32, clock_s: f64) {
        let Some(state) = self.visibility_states.get_mut(&entity_id) else {
            self.burn_previous.remove(&entity_id);
            return;
        };
        if state.present {
            state.present = false;
        }
        self.burn_previous.remove(&entity_id);
        self.close_track(
            entity_id,
            TrackSource::WorldPosition,
            clock_s,
            TrackEndReason::EntityLeave,
        );
        self.close_track(
            entity_id,
            TrackSource::MinimapVision,
            clock_s,
            TrackEndReason::ObservationGap,
        );
        self.push_visibility_sample(
            entity_id,
            clock_s,
            "entity_leave_packet",
            Some("entity_leave_packet"),
        );
    }

    /// 采集取胜目标分真值；首见即定，后续不再改写量程。
    ///
    /// 15.9 实测：BattleLogic 的 EntityCreate 时钟为 0，因此调用点必须在「时钟为 0
    /// 即跳过时间轴」的判断之前。
    fn note_score_target(&mut self, props: &HashMap<&str, ArgValue<'_>>) {
        if self.score_target.is_some() {
            return;
        }
        if let Some(team_win_score) = battle_logic_team_win_score(props) {
            self.score_target = Some(team_win_score);
        }
    }

    /// 采集 clock=0 BattleLogic `EntityCreate` 的开局 `teamsScore`。
    ///
    /// 15.9 Maine 实测开局为 150/150，而时间轴首条正时钟样本是 154；这里保存
    /// 真实值与真实开局包回执，输出阶段另加 `t_s = 0.0` 的独立开局样本，
    /// 不改写任何正时钟样本。每个队伍各占一个同包子序。
    fn note_opening_scores(
        &mut self,
        ctx: &mut PacketContext,
        props: &HashMap<&str, ArgValue<'_>>,
    ) {
        if !self.opening_scores.is_empty() {
            return;
        }
        for (team_index, value) in battle_logic_team_scores(props) {
            let Some(receipt) = ctx.take() else {
                self.receipt_overflow += 1;
                continue;
            };
            self.opening_scores
                .insert(team_index, OpeningScoreSeed { value, receipt });
        }
    }

    /// 记录一条 `InteractiveZone` 创建证据（实体→`controlPoint.index`）。
    ///
    /// 重复的同一 `(entity, index)` 只保留首条；不同 `index` 的证据照常保存，
    /// 由前缀投影判断当时是否已构成冲突，不用“最后写入胜”。
    fn note_zone_entity(&mut self, ctx: &mut PacketContext, entity_id: u32, index: usize) {
        if self.zone_seen.contains(&(entity_id, index)) {
            return;
        }
        let Some(receipt) = ctx.take() else {
            self.receipt_overflow += 1;
            return;
        };
        self.zone_seen.insert((entity_id, index));
        self.zone_creates.push(RawZoneCreate {
            entity_id,
            index,
            receipt,
        });
    }

    /// 采集 clock=0 `Vehicle` `EntityCreate` 里真实存在的 `burningFlags`。
    ///
    /// 该字段是开局状态快照，不是「未观测」；只按实体保留首个值，后续是否
    /// 能延续到更晚时刻由 `PresenceLog` 的连续观测窗口在输出阶段决定。
    fn note_opening_burning_flags(&mut self, entity_id: u32, raw_flags: Option<u16>) {
        let Some(raw_flags) = raw_flags else {
            return;
        };
        self.opening_burn_flags
            .entry(entity_id)
            .or_insert(raw_flags);
    }

    fn note_burning_flags(
        &mut self,
        ctx: &mut PacketContext,
        entity_id: u32,
        clock_s: f64,
        raw_flags: Option<u16>,
        source: &'static str,
    ) {
        let Some(raw_flags) = raw_flags else {
            return;
        };
        if !valid_clock(clock_s) {
            return;
        }

        if let Some((previous_clock, previous_flags)) = self.burn_previous.get(&entity_id).copied()
            && clock_s >= previous_clock
            && clock_s - previous_clock <= 10.0
        {
            let added_fire = (raw_flags & 0x000f) & !(previous_flags & 0x000f);
            let added_flood = (raw_flags & 0x00f0) & !(previous_flags & 0x00f0);
            if added_fire != 0 {
                self.push_event(
                    ctx,
                    RawEvent {
                        clock: clock_s,
                        kind: "fire_started",
                        actor: Some(entity_id),
                        target: None,
                        related: vec![entity_id],
                        position: None,
                        cause: Some(format!("burning_flags_added:{added_fire}")),
                        detail: None,
                        source: "raw_burning_flags_property_transition",
                        quality: "packet_observed",
                        order: 0,
                        receipt: None,
                    },
                );
            }
            if added_flood != 0 {
                self.push_event(
                    ctx,
                    RawEvent {
                        clock: clock_s,
                        kind: "flooding_started",
                        actor: Some(entity_id),
                        target: None,
                        related: vec![entity_id],
                        position: None,
                        cause: Some(format!("burning_flags_added:{added_flood}")),
                        detail: None,
                        source: "raw_burning_flags_property_transition",
                        quality: "packet_observed",
                        order: 0,
                        receipt: None,
                    },
                );
            }
        }
        self.burn_previous.insert(entity_id, (clock_s, raw_flags));
        self.burn_flags_samples.push(RawBurnFlagsSample {
            entity_id,
            clock_s,
            raw_flags,
            source,
        });
    }

    fn record_visibility_properties(
        &mut self,
        entity_id: u32,
        clock_s: f64,
        flags: Option<u32>,
        is_invisible: Option<bool>,
        source: &'static str,
    ) {
        if flags.is_none() && is_invisible.is_none() {
            return;
        }
        let state = self.visibility_states.entry(entity_id).or_default();
        state.present = true;
        if let Some(flags) = flags {
            state.flags = Some(flags);
            state.flags_clock = Some(clock_s);
            self.flags_observed = true;
        }
        if let Some(is_invisible) = is_invisible {
            state.is_invisible = Some(is_invisible);
            state.is_invisible_clock = Some(clock_s);
        }
        self.push_visibility_sample(entity_id, clock_s, source, None);
    }

    fn push_visibility_sample(
        &mut self,
        entity_id: u32,
        clock_s: f64,
        source: &'static str,
        reason: Option<&'static str>,
    ) {
        let Some(state) = self.visibility_states.get(&entity_id) else {
            return;
        };
        let status = if !state.present {
            "unknown"
        } else if let Some(flags) = state.flags {
            if flags == 0 {
                "not_detected"
            } else {
                "detected"
            }
        } else {
            "unknown"
        };
        let parsed_flags = state.flags.map(VisibilityFlags::new);
        let known_reasons = if state.present {
            parsed_flags
                .map(|flags| flags.flags().map(|flag| flag.name().to_string()).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.visibility_samples.push(VisibilitySample {
            object_id: object_id(entity_id),
            t_s: clock_s,
            scope: "opposing_team_detection_reasons".to_string(),
            status: status.to_string(),
            known_reasons,
            visibility_flags: state.flags,
            visibility_flags_observed_at_t_s: state.flags_clock,
            visibility_flags_valid_until_t_s: None,
            unknown_bits: if state.present {
                parsed_flags.map(VisibilityFlags::unknown_bits)
            } else {
                None
            },
            is_invisible: state.is_invisible,
            is_invisible_observed_at_t_s: state.is_invisible_clock,
            is_invisible_valid_until_t_s: None,
            reason: reason.map(str::to_string),
            source: source.to_string(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_packet(
        &mut self,
        ctx: &mut PacketContext,
        clock_s: f64,
        view: &wows_battle_world::view::BattleView<'_>,
        arrivals: &[PropertyArrival],
        heading_arrivals: &HashMap<u32, RawHeading>,
        provider: &GameMetadataProvider,
        version: Version,
        verified_state_build: bool,
    ) {
        // `player_entities()` 是 HashMap：首次 max_health 观测时刻不能随哈希顺序漂移。
        let mut player_entries = view.player_entities().iter().collect::<Vec<_>>();
        player_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (_, player) in player_entries {
            let player_state = player.initial_state();
            let max_health = player_state.max_health();
            if max_health > 0 {
                self.roster_max_health
                    .entry(player_state.entity_id().raw())
                    .or_insert((clock_s, max_health as f64));
            }
        }

        // `BattleView::positions()` 是 HashMap，迭代顺序不保证；同包子序号按下标分配，
        // 必须先把实体按 id 排序，否则同一输入重复解析会得到不同身份。
        let mut position_entries = view.positions().into_iter().collect::<Vec<_>>();
        position_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (entity_id, transform) in position_entries {
            if view.entity_kind(entity_id) != Some(EntityKind::Vehicle) {
                continue;
            }
            let updated = f64::from(transform.last_updated.0);
            if !valid_clock(updated) {
                continue;
            }
            let heading = heading_arrivals
                .get(&entity_id.raw())
                .filter(|heading| (heading.clock_s - updated).abs() <= f64::EPSILON)
                .cloned()
                .or_else(|| {
                    Some(RawHeading {
                        source: HeadingSource::WorldTransform,
                        value: f64::from(transform.yaw.value()),
                        unit: HeadingUnit::Radians,
                        clock_s: updated,
                    })
                });
            let last_sample = self.last_position_clock.insert(
                (entity_id.raw(), TrackSource::WorldPosition),
                (updated.to_bits(), heading.clone()),
            );
            if last_sample == Some((updated.to_bits(), heading.clone())) {
                continue;
            }
            let position = world_position(transform.pos);
            if let Some(position) = position {
                self.push_track_point(
                    entity_id.raw(),
                    TrackSource::WorldPosition,
                    updated,
                    position.clone(),
                    heading,
                );
                if self.first_seen.insert(entity_id.raw()) {
                    self.push_event(
                        ctx,
                        RawEvent {
                            clock: updated,
                            kind: "ship_first_observed",
                            actor: Some(entity_id.raw()),
                            target: None,
                            related: vec![entity_id.raw()],
                            position: Some(position),
                            cause: None,
                            detail: None,
                            source: "world_position_timeline",
                            quality: "packet_observed",
                            order: 0,
                            receipt: None,
                        },
                    );
                }
            }
        }

        // `minimap_positions()` 是 HashMap：观测样本的生成顺序必须先按实体稳定化。
        let mut minimap_entries = view.minimap_positions().into_iter().collect::<Vec<_>>();
        minimap_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (entity_id, placement) in minimap_entries {
            // 已沉没实体不再产生新的观测样本；死亡前的观测保持不变。
            if self
                .death_clocks
                .get(&entity_id.raw())
                .is_some_and(|death_clock| clock_s >= *death_clock)
            {
                continue;
            }
            let raw_updated = f64::from(placement.last_updated.0);
            let fresh = valid_clock(raw_updated)
                && clock_s >= raw_updated
                && clock_s - raw_updated <= POSITION_FRESH_SECONDS;
            let position = minimap_position(placement.pos);
            let visible = placement.visible && fresh;
            let heading = (raw_updated.is_finite() && raw_updated > 0.0).then(|| RawHeading {
                source: HeadingSource::MinimapUpdate,
                value: f64::from(placement.heading.value()),
                unit: HeadingUnit::Degrees,
                clock_s: raw_updated,
            });
            let previous_visible = self
                .minimap_previous
                .insert(entity_id.raw(), visible)
                .unwrap_or(false);
            if visible {
                if let Some(position) = position {
                    let last_sample = self.last_position_clock.insert(
                        (entity_id.raw(), TrackSource::MinimapVision),
                        (raw_updated.to_bits(), heading.clone()),
                    );
                    if last_sample != Some((raw_updated.to_bits(), heading.clone())) {
                        self.push_track_point(
                            entity_id.raw(),
                            TrackSource::MinimapVision,
                            raw_updated,
                            position.clone(),
                            heading,
                        );
                    }
                    self.minimap_last_observed
                        .insert(entity_id.raw(), (raw_updated, position));
                }
            } else if previous_visible {
                self.close_track(
                    entity_id.raw(),
                    TrackSource::MinimapVision,
                    clock_s,
                    TrackEndReason::ObservationGap,
                );
            }
        }

        if !arrivals.is_empty() {
            let positions: HashMap<u32, (Position, f64)> = view
                .positions()
                .into_iter()
                .filter_map(|(id, transform)| {
                    let clock = f64::from(transform.last_updated.0);
                    (clock_s >= clock && clock_s - clock <= 1.0)
                        .then(|| {
                            world_position(transform.pos)
                                .map(|position| (id.raw(), (position, clock)))
                        })
                        .flatten()
                })
                .collect();
            for (entity, hp, max_hp, speed) in arrivals {
                if hp.is_some() {
                    self.health_seen.insert(*entity);
                }
                if speed.is_some() {
                    self.speed_seen.insert(*entity);
                }
                if max_hp.is_some() {
                    self.max_health_source
                        .entry(*entity)
                        .or_insert_with(|| "entity_property_packet".to_string());
                }
                let position = positions.get(entity).map(|(position, _)| position.clone());
                self.push_telemetry(clock_s, *entity, *hp, *max_hp, *speed, position);
            }
        }

        if verified_state_build {
            self.collect_radar(ctx, view, provider, version);
        }

        let kills = view.kills();
        if kills.len() > self.kill_count {
            for kill in &kills[self.kill_count..] {
                let event_clock = if valid_clock(f64::from(kill.clock.0)) {
                    f64::from(kill.clock.0)
                } else {
                    clock_s
                };
                let death = view.dead_ships().get(&kill.victim);
                self.death_clocks
                    .entry(kill.victim.raw())
                    .or_insert(event_clock);
                let position = death
                    .and_then(|dead| dead.position)
                    .and_then(world_position)
                    .or_else(|| {
                        death
                            .and_then(|dead| dead.minimap_position)
                            .and_then(minimap_position)
                    });
                self.push_event(
                    ctx,
                    RawEvent {
                        clock: event_clock,
                        kind: "ship_destroyed",
                        actor: Some(kill.killer.raw()),
                        target: Some(kill.victim.raw()),
                        related: vec![kill.killer.raw(), kill.victim.raw()],
                        position: position.clone(),
                        cause: Some(format!("{:?}", kill.cause)),
                        detail: None,
                        source: "battle_world_kill_record",
                        quality: "packet_observed",
                        order: 0,
                        receipt: None,
                    },
                );
                self.close_track(
                    kill.victim.raw(),
                    TrackSource::WorldPosition,
                    event_clock,
                    TrackEndReason::Death,
                );
                self.close_track(
                    kill.victim.raw(),
                    TrackSource::MinimapVision,
                    event_clock,
                    TrackEndReason::Death,
                );
                self.observations.push(ObservationSample {
                    object_id: object_id(kill.victim.raw()),
                    t_s: event_clock,
                    source: TrackSource::WorldPosition,
                    status: ObservationStatus::Dead,
                    last_observed_t_s: Some(event_clock),
                    position,
                    reason: Some("battle_world_kill_record".to_string()),
                });
            }
            self.kill_count = kills.len();
        }

        for cap in view.capture_points() {
            if !cap.is_enabled {
                self.cap_previous.remove(&cap.index);
                continue;
            }
            let current = (cap.team_id >= 0).then_some(cap.team_id);
            match self.cap_previous.entry(cap.index) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(current);
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    let previous = *slot.get();
                    if previous == current {
                        continue;
                    }
                    slot.insert(current);
                    self.push_event(
                        ctx,
                        RawEvent {
                            clock: clock_s,
                            kind: "capture_owner_changed",
                            actor: None,
                            target: None,
                            related: Vec::new(),
                            position: cap.position.and_then(world_position),
                            cause: Some("capture_point_owner_changed".to_string()),
                            detail: Some(format!(
                                "capture_point:{}:{:?}->{:?}",
                                cap.index, previous, current
                            )),
                            source: "battle_world_capture_point_state",
                            quality: "packet_observed",
                            order: 0,
                            receipt: None,
                        },
                    );
                }
            }
        }

        let mut scores = view.team_scores().to_vec();
        scores.sort_by_key(|score| score.team_index);
        for score in scores {
            let points = self.score_values.entry(score.team_index).or_default();
            if points.last().is_none_or(|last| last.value != score.score) {
                let Some(receipt) = ctx.take() else {
                    self.receipt_overflow += 1;
                    continue;
                };
                points.push(ScoreSample {
                    t_s: clock_s,
                    value: score.score,
                    source: TEAM_SCORE_SOURCE.to_string(),
                    receipt: Some(receipt),
                });
            }
        }

        let _ = version;
    }

    fn observe_legacy_layers(
        &mut self,
        ctx: &mut PacketContext,
        clock_s: f64,
        view: &wows_battle_world::view::BattleView<'_>,
        provider: &GameMetadataProvider,
        _version: Version,
        map_size_m: Option<f64>,
    ) {
        // `active_consumables()` 是 HashMap；激活记录的采集回执按下标分配，
        // 必须先把实体与同实体内的激活稳定排序。
        let mut consumable_entries = view.active_consumables().into_iter().collect::<Vec<_>>();
        consumable_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (entity_id, mut active) in consumable_entries {
            active.sort_by_key(|activation| {
                (
                    activation.activated_at.0.to_bits(),
                    format!("{:?}", activation.consumable),
                )
            });
            for activation in active {
                let kind = format!("{:?}", activation.consumable);
                let key = (
                    entity_id.raw(),
                    kind.clone(),
                    activation.activated_at.0.to_bits(),
                );
                if !self.consumables_all_seen.insert(key) {
                    continue;
                }
                let start_clock = f64::from(activation.activated_at.0);
                if !valid_clock(start_clock) {
                    continue;
                }
                let Some(receipt) = ctx.take() else {
                    self.receipt_overflow += 1;
                    continue;
                };
                self.consumables_observed = true;
                self.consumable_activations.push(RawConsumable {
                    entity_id: entity_id.raw(),
                    kind,
                    start_clock,
                    duration_s: f64::from(activation.duration.max(0.0)),
                    receipt,
                });
            }
        }

        for cap in view.capture_points() {
            if !cap.is_enabled {
                if let Some(zone) = self.capture_zones.get_mut(&cap.index) {
                    push_capture_zone_state(
                        zone,
                        clock_s,
                        &cap,
                        false,
                        ctx,
                        &mut self.receipt_overflow,
                    );
                }
                continue;
            }
            let Some(center) = cap.position.and_then(world_position) else {
                continue;
            };
            if !cap.radius.is_finite() || cap.radius <= 0.0 {
                continue;
            }
            let zone = self.capture_zones.entry(cap.index).or_default();
            zone.center = Some(center);
            zone.radius_m = Some(f64::from(cap.radius) * BW_TO_METERS);
            zone.control_point_type = cap
                .control_point_type
                .as_ref()
                .map(|value| format!("{value:?}"));
            push_capture_zone_state(zone, clock_s, &cap, true, ctx, &mut self.receipt_overflow);
        }

        for active in view.active_shots() {
            let salvo = &active.salvo;
            if salvo.shots.is_empty() || !valid_clock(f64::from(active.fired_at.0)) {
                continue;
            }
            let key = (
                salvo.owner_id.raw(),
                salvo.salvo_id,
                salvo.shots[0].shot_id.raw(),
                active.fired_at.0.to_bits(),
            );
            if self.shell_salvos.contains_key(&key) {
                continue;
            }
            let mut raw_shots = Vec::with_capacity(salvo.shots.len());
            let mut origins = Vec::with_capacity(salvo.shots.len());
            let mut aims = Vec::with_capacity(salvo.shots.len());
            for shot in &salvo.shots {
                let (Some(origin), Some(aim)) =
                    (world_position(shot.origin), world_position(shot.target))
                else {
                    continue;
                };
                let horizontal_m =
                    f64::from((shot.target.x - shot.origin.x).hypot(shot.target.z - shot.origin.z))
                        * BW_TO_METERS;
                let speed_m_s = f64::from(shot.speed);
                let duration_s = if shot.server_time_left.is_finite() && shot.server_time_left > 0.0
                {
                    f64::from(shot.server_time_left)
                } else if speed_m_s.is_finite() && speed_m_s > 0.0 {
                    horizontal_m / speed_m_s
                } else {
                    0.0
                };
                origins.push(origin.clone());
                aims.push(aim.clone());
                raw_shots.push(RawShellShot {
                    shot_id: shot.shot_id.raw(),
                    origin,
                    aim,
                    duration_s,
                    speed_m_s,
                    horizontal_m,
                });
            }
            let (Some(origin), Some(aim)) = (average_position(&origins), average_position(&aims))
            else {
                continue;
            };
            let max_duration_s = raw_shots
                .iter()
                .map(|shot| shot.duration_s)
                .fold(0.0_f64, f64::max);
            let weapon_kind = view
                .vehicle_props(salvo.owner_id)
                .map(|props| {
                    if wowsunpack::game_params::types::is_secondary_ammo(
                        provider,
                        props.ship_config().ship_params_id(),
                        salvo.params_id,
                    ) {
                        "secondary"
                    } else {
                        "main"
                    }
                })
                .unwrap_or("unknown")
                .to_string();
            self.shell_salvos.insert(
                key,
                RawShellSalvo {
                    owner_id: salvo.owner_id.raw(),
                    salvo_id: salvo.salvo_id,
                    params_id: salvo.params_id.raw(),
                    first_shot: salvo.shots[0].shot_id.raw(),
                    fired_at_bits: active.fired_at.0.to_bits(),
                    start_clock: f64::from(active.fired_at.0),
                    nominal_end_clock: f64::from(active.fired_at.0) + max_duration_s,
                    weapon_kind,
                    shot_count: salvo.shots.len(),
                    shots: raw_shots,
                    origin,
                    aim,
                },
            );
        }

        // 命中记录：上游 `ShotHitLog` 每包只保留本包结果，这里转成 compact 自有证据，
        // 不保留整局 `HitHistoryLog`（其每条都携带完整齐射快照）。
        for hit in view.shot_hits() {
            let Some(salvo) = hit.salvo.as_ref() else {
                continue;
            };
            let Some(fired_at) = hit.fired_at else {
                continue;
            };
            let clock = f64::from(hit.clock.0);
            let fired_clock = f64::from(fired_at.0);
            // 落弹必须晚于发射，否则不是可用的飞行证据。
            if !valid_clock(clock) || !valid_clock(fired_clock) || clock <= fired_clock {
                continue;
            }
            let Some(position) = world_position(hit.hit.position) else {
                continue;
            };
            let shot_id = hit.hit.shot_id.raw();
            // 命中弹必须确实属于上游匹配到的齐射，否则不建立关联。
            if !salvo.shots.iter().any(|shot| shot.shot_id.raw() == shot_id) {
                continue;
            }
            let key = (
                salvo.owner_id.raw(),
                salvo.salvo_id,
                fired_at.0.to_bits(),
                shot_id,
                clock.to_bits(),
            );
            if !self.salvo_hit_seen.insert(key) {
                continue;
            }
            self.salvo_hits.push(RawSalvoHit {
                owner_id: salvo.owner_id.raw(),
                salvo_id: salvo.salvo_id,
                fired_at_bits: fired_at.0.to_bits(),
                shot_id,
                clock,
                hit_type: format!("{:?}", hit.hit.hit_type),
                position,
            });
        }

        let mut current_torpedoes = HashSet::new();
        for active in view.active_torpedoes() {
            let torpedo = &active.torpedo;
            let launch_clock = f64::from(active.launched_at.0);
            let update_clock = f64::from(active.updated_at.0);
            if !valid_clock(launch_clock) || !valid_clock(update_clock) {
                continue;
            }
            let key = (
                torpedo.owner_id.raw(),
                torpedo.shot_id.raw(),
                active.launched_at.0.to_bits(),
            );
            current_torpedoes.insert(key);
            let entry = self.torpedoes.entry(key).or_insert_with(|| RawTorpedo {
                owner_id: torpedo.owner_id.raw(),
                shot_id: torpedo.shot_id.raw(),
                salvo_id: torpedo.salvo_id,
                start_clock: launch_clock,
                end_clock: None,
                end_reason: None,
                updates: Vec::new(),
                samples: Vec::new(),
                last_updated_clock: None,
                last_sample_clock: None,
                outside_map: false,
            });
            let changed = entry.last_updated_clock != Some(update_clock);
            if changed {
                if let Some(origin) = world_position(torpedo.origin) {
                    entry.updates.push((
                        update_clock,
                        TorpedoUpdate {
                            t_s: update_clock,
                            origin,
                            direction_world: [
                                f64::from(torpedo.direction.x),
                                f64::from(torpedo.direction.y),
                                f64::from(torpedo.direction.z),
                            ],
                            has_maneuver: torpedo.maneuver_dump.is_some(),
                            has_acoustic_guidance: torpedo.acoustic_dump.is_some(),
                        },
                    ));
                }
                entry.last_updated_clock = Some(update_clock);
            }
            let sample_due = changed
                || entry
                    .last_sample_clock
                    .is_none_or(|last| clock_s - last >= 1.0);
            if !entry.outside_map && clock_s >= update_clock && sample_due {
                let position = torpedo_position(torpedo, (clock_s - update_clock) as f32);
                if let Some(position) = world_position(position) {
                    let inside = map_size_m.is_none_or(|size| {
                        let Position::WorldMeters { x_m, z_m } = &position else {
                            return false;
                        };
                        x_m.abs() <= size / 2.0 && z_m.abs() <= size / 2.0
                    });
                    if inside {
                        entry.samples.push((clock_s, position));
                        entry.last_sample_clock = Some(clock_s);
                    } else {
                        entry.outside_map = true;
                        entry.end_clock = Some(clock_s);
                        entry.end_reason = Some("map_boundary".to_string());
                    }
                }
            }
        }
        for key in self.previous_torpedoes.difference(&current_torpedoes) {
            if let Some(torpedo) = self.torpedoes.get_mut(key)
                && !torpedo.outside_map
                && torpedo.end_clock.is_none()
            {
                torpedo.end_clock = Some(clock_s);
                torpedo.end_reason = Some("active_disappeared".to_string());
            }
        }
        self.previous_torpedoes = current_torpedoes;

        let mut current_planes = HashSet::new();
        for active in view.active_planes().into_values() {
            // packed PlaneId 包含舰实体 ID；ActivePlane.owner_id 是收包 Avatar。
            let owner_id = active.plane_id.owner_id().raw();
            let key = (owner_id, active.plane_id.raw());
            current_planes.insert(key);
            let plane = self.planes.entry(key).or_insert_with(|| RawPlane {
                packed_id: active.plane_id.raw(),
                owner_id,
                receiver_id: active.owner_id.raw(),
                team_id: active.team_id,
                params_id: active.params_id.raw(),
                intervals: Vec::new(),
                segments: Vec::new(),
                last_updated_clock: None,
                active: false,
            });
            if !plane.active {
                plane.active = true;
                plane.intervals.push((clock_s, None, None));
                plane.segments.push(Vec::new());
            }
            let update_clock = f64::from(active.last_updated.0);
            if !valid_clock(update_clock) || plane.last_updated_clock == Some(update_clock) {
                continue;
            }
            if plane
                .last_updated_clock
                .is_some_and(|last| update_clock - last > PLANE_SEGMENT_GAP_SECONDS)
            {
                plane.segments.push(Vec::new());
            }
            if let Some(position) =
                world_position(WorldPos::new(active.position.x, 0.0, active.position.z))
                && let Some(segment) = plane.segments.last_mut()
            {
                segment.push((update_clock, position));
            }
            plane.last_updated_clock = Some(update_clock);
        }
        for (key, plane) in &mut self.planes {
            if current_planes.contains(key) || !plane.active {
                continue;
            }
            plane.active = false;
            if let Some((_, end_clock, reason)) = plane.intervals.last_mut()
                && end_clock.is_none()
            {
                *end_clock = Some(clock_s);
                *reason = Some("active_disappeared".to_string());
            }
        }
    }

    fn collect_radar(
        &mut self,
        ctx: &mut PacketContext,
        view: &wows_battle_world::view::BattleView<'_>,
        provider: &GameMetadataProvider,
        version: Version,
    ) {
        for (entity_id, props) in view.vehicle_props_all() {
            // 已解析出半径者不再重算；解析不到时不写缓存，避免把一次空结果永久固化
            // （15.9 回放侧 `ShipConfig.abilities` 实测恒为空）。
            if self
                .radar_ranges
                .get(&entity_id.raw())
                .is_some_and(|(radar, hydro)| radar.range_m.is_some() || hydro.range_m.is_some())
            {
                continue;
            }
            let ship_config = props.ship_config();
            let mut radar = RawRadarRange::default();
            let mut hydro = RawRadarRange::default();
            const REPLAY_SOURCE: &str = "replay_ship_config_ability_category_detection_radius";
            for ability_id in ship_config.abilities() {
                let Some(param) = GameParamProvider::game_param_by_id(provider, *ability_id) else {
                    continue;
                };
                let Some(ability) = param.ability() else {
                    continue;
                };
                for category in ability.categories().values() {
                    match category.consumable_type(version).known() {
                        Some(Consumable::Radar) => {
                            if let Some(range) = category.detection_radius() {
                                radar = RawRadarRange {
                                    range_m: Some(f64::from(range.value())),
                                    source: Some(REPLAY_SOURCE.to_string()),
                                };
                            }
                        }
                        Some(Consumable::HydroacousticSearch) => {
                            if let Some(range) = category.detection_radius() {
                                hydro = RawRadarRange {
                                    range_m: Some(f64::from(range.value())),
                                    source: Some(REPLAY_SOURCE.to_string()),
                                };
                            }
                        }
                        _ => {}
                    }
                }
            }
            if radar.range_m.is_none() || hydro.range_m.is_none() {
                // 回放侧给不出半径时退回 GameParams 舰船条目的能力槽，与上游
                // minimap-renderer 的第 1/3 级 fallback 同源，不依赖回放 ShipConfig。
                let hull_name = ship_config
                    .hull()
                    .and_then(|hull| GameParamProvider::game_param_by_id(provider, hull))
                    .map(|param| param.name().to_string());
                if let Some(ship_param) =
                    GameParamProvider::game_param_by_id(provider, ship_config.ship_params_id())
                    && let Some(vehicle) = ship_param.vehicle()
                {
                    let ranges = vehicle.resolve_ranges(
                        Some(provider as &dyn GameParamProvider),
                        hull_name.as_deref(),
                        version,
                    );
                    const GAMEPARAMS_SOURCE: &str =
                        "gameparams_vehicle_ability_category_detection_radius";
                    if radar.range_m.is_none()
                        && let Some(range) = ranges.radar_m
                    {
                        radar = RawRadarRange {
                            range_m: Some(f64::from(range.value())),
                            source: Some(GAMEPARAMS_SOURCE.to_string()),
                        };
                    }
                    if hydro.range_m.is_none()
                        && let Some(range) = ranges.hydro_m
                    {
                        hydro = RawRadarRange {
                            range_m: Some(f64::from(range.value())),
                            source: Some(GAMEPARAMS_SOURCE.to_string()),
                        };
                    }
                }
            }
            if radar.range_m.is_some() || hydro.range_m.is_some() {
                self.radar_ranges.insert(entity_id.raw(), (radar, hydro));
            }
        }

        // `active_consumables()` 是 HashMap；激活事件与采集回执按稳定顺序分配。
        let mut consumable_entries = view.active_consumables().into_iter().collect::<Vec<_>>();
        consumable_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (entity_id, mut activations) in consumable_entries {
            activations.sort_by_key(|activation| {
                (
                    activation.activated_at.0.to_bits(),
                    format!("{:?}", activation.consumable),
                )
            });
            for activation in activations {
                let Some(kind) = activation.consumable.known() else {
                    continue;
                };
                if !matches!(kind, Consumable::Radar | Consumable::HydroacousticSearch) {
                    continue;
                }
                let name = match kind {
                    Consumable::Radar => "radar",
                    Consumable::HydroacousticSearch => "hydroacoustic_search",
                    _ => unreachable!(),
                };
                let start = f64::from(activation.activated_at.0);
                if !valid_clock(start) {
                    continue;
                }
                let key = (
                    entity_id.raw(),
                    name.to_string(),
                    activation.activated_at.0.to_bits(),
                );
                if !self.consumables_seen.insert(key) {
                    continue;
                }
                let (radar_range, hydro_range) = self
                    .radar_ranges
                    .get(&entity_id.raw())
                    .cloned()
                    .unwrap_or_default();
                let radius = if name == "radar" {
                    radar_range
                } else {
                    hydro_range
                };
                self.radar_activations.push(RawRadar {
                    entity_id: entity_id.raw(),
                    kind: name.to_string(),
                    start_clock: start,
                    duration_s: f64::from(activation.duration.max(0.0)),
                    range_m: radius.range_m,
                    range_source: radius.source,
                });
                self.push_event(
                    ctx,
                    RawEvent {
                        clock: start,
                        kind: "consumable_activated",
                        actor: Some(entity_id.raw()),
                        target: None,
                        related: vec![entity_id.raw()],
                        position: None,
                        cause: Some(name.to_string()),
                        detail: Some(format!("duration_s:{}", activation.duration)),
                        source: "packet_consumable_activation",
                        quality: "packet_observed",
                        order: 0,
                        receipt: None,
                    },
                );
            }
        }
    }

    fn observe_state(
        &mut self,
        clock_s: f64,
        view: &wows_battle_world::view::BattleView<'_>,
        verified: bool,
    ) {
        if clock_s <= self.last_state_sample.unwrap_or(f64::NEG_INFINITY) {
            return;
        }
        self.last_state_sample = Some(clock_s);
        if !verified {
            return;
        }

        for (entity_id, smoke) in view.smoke_screens() {
            let record = self.smoke.entry(entity_id.raw()).or_default();
            if record.start_clock == 0.0 {
                record.start_clock = self
                    .smoke_create_clock
                    .get(&entity_id.raw())
                    .copied()
                    .unwrap_or(clock_s);
            }
            if record.radius_m.is_none() {
                record.radius_m = Some(f64::from(smoke.radius.value()) * BW_TO_METERS);
                record.radius_clock = Some(clock_s);
            }
            if let Some(position) = world_position(smoke.position)
                && record
                    .center_samples
                    .last()
                    .is_none_or(|(_, previous)| *previous != position)
            {
                record.center_samples.push((clock_s, position));
            }
            let points: Vec<Position> = smoke
                .points
                .iter()
                .filter_map(|point| world_position(*point))
                .collect();
            if record
                .geometry_samples
                .last()
                .is_none_or(|(_, previous)| *previous != points)
            {
                record.geometry_samples.push((clock_s, points));
            }
        }

        // `minimap_positions()` 是 HashMap：观测样本的生成顺序必须先按实体稳定化。
        let mut minimap_entries = view.minimap_positions().into_iter().collect::<Vec<_>>();
        minimap_entries.sort_unstable_by_key(|(entity_id, _)| entity_id.raw());
        for (entity_id, placement) in minimap_entries {
            // 已沉没实体不再产生新的观测样本；死亡前的观测保持不变。
            if self
                .death_clocks
                .get(&entity_id.raw())
                .is_some_and(|death_clock| clock_s >= *death_clock)
            {
                continue;
            }
            let last_update = f64::from(placement.last_updated.0);
            let fresh = valid_clock(last_update)
                && clock_s >= last_update
                && clock_s - last_update <= POSITION_FRESH_SECONDS;
            let raw_position = minimap_position(placement.pos);
            let visible = placement.visible && fresh;
            let (status, position, last_observed_t_s, reason) = if visible {
                if let Some(position) = raw_position.clone() {
                    self.minimap_last_observed
                        .insert(entity_id.raw(), (last_update, position.clone()));
                }
                (
                    ObservationStatus::Observed,
                    raw_position,
                    Some(last_update),
                    None,
                )
            } else if let Some((observed_t, position)) =
                self.minimap_last_observed.get(&entity_id.raw()).cloned()
            {
                let reason = if fresh {
                    "minimap_update_not_visible"
                } else {
                    "minimap_observation_stale"
                };
                (
                    ObservationStatus::LastKnown,
                    Some(position),
                    Some(observed_t),
                    Some(reason.to_string()),
                )
            } else {
                let reason = if fresh {
                    "not_yet_observed"
                } else {
                    "minimap_observation_stale"
                };
                (
                    ObservationStatus::NeverObserved,
                    None,
                    None,
                    Some(reason.to_string()),
                )
            };
            self.observations.push(ObservationSample {
                object_id: object_id(entity_id.raw()),
                t_s: clock_s,
                source: TrackSource::MinimapVision,
                status,
                last_observed_t_s,
                position,
                reason,
            });
        }
    }

    fn note_smoke_create(&mut self, entity: u32, clock_s: f64) {
        self.smoke_create_clock.entry(entity).or_insert(clock_s);
    }

    fn close_smoke(&mut self, entity: u32, clock_s: f64, reason: &str) {
        if let Some(smoke) = self.smoke.get_mut(&entity) {
            smoke.end_clock = Some(clock_s);
            smoke.end_reason = Some(reason.to_string());
        }
    }

    fn push_track_point(
        &mut self,
        entity: u32,
        source: TrackSource,
        clock_s: f64,
        position: Position,
        heading: Option<RawHeading>,
    ) {
        if !valid_clock(clock_s) {
            return;
        }
        // 已确认沉没的实体不再开新轨迹：上游 world 在击沉后仍保留 Vehicle 实体与其位置
        // 时间线，若继续采样会产出死亡之后的世界坐标段。
        if self
            .death_clocks
            .get(&entity)
            .is_some_and(|death_clock| clock_s >= *death_clock)
        {
            return;
        }
        let key = (entity, source);
        let index = if let Some(index) = self.current_tracks.get(&key).copied() {
            index
        } else {
            let index = self.tracks.len();
            self.tracks.push(RawTrack {
                entity_id: entity,
                source: Some(source),
                start_clock: clock_s,
                ..RawTrack::default()
            });
            self.current_tracks.insert(key, index);
            index
        };
        let track = &mut self.tracks[index];
        if track.samples.last().is_none_or(|last| {
            last.clock_s != clock_s || last.position != position || last.heading != heading
        }) {
            track.samples.push(RawTrackSample {
                clock_s,
                position,
                heading,
            });
        }
    }

    fn close_track(
        &mut self,
        entity: u32,
        source: TrackSource,
        clock_s: f64,
        reason: TrackEndReason,
    ) {
        if let Some(index) = self.current_tracks.remove(&(entity, source)) {
            let track = &mut self.tracks[index];
            track.end_clock = Some(
                clock_s.max(
                    track
                        .samples
                        .last()
                        .map(|sample| sample.clock_s)
                        .unwrap_or(track.start_clock),
                ),
            );
            track.end_reason = Some(reason);
        }
    }

    fn push_event(&mut self, ctx: &mut PacketContext, mut event: RawEvent) {
        // 子序号用尽时显式拒绝该条事件，不能生成重复身份。
        let Some(receipt) = ctx.take() else {
            self.receipt_overflow += 1;
            return;
        };
        event.receipt = Some(receipt);
        event.order = self.next_event_order;
        self.next_event_order += 1;
        self.events.push(event);
    }

    fn push_telemetry(
        &mut self,
        clock_s: f64,
        entity: u32,
        hp: Option<f64>,
        max_hp: Option<f64>,
        speed_raw: Option<u32>,
        position: Option<Position>,
    ) {
        let samples = self.telemetry.entry(entity).or_default();
        if let Some(last) = samples.last_mut()
            && (last.t_s - clock_s).abs() < f64::EPSILON
        {
            last.hp = hp.or(last.hp);
            last.max_hp = max_hp.or(last.max_hp);
            last.speed_raw = speed_raw.or(last.speed_raw);
            last.position = position.or_else(|| last.position.clone());
            return;
        }
        samples.push(TelemetrySample {
            t_s: clock_s,
            hp,
            max_hp,
            speed_raw,
            position,
            source: "entity_create_or_property_packet".to_string(),
            valid_until_t_s: None,
        });
    }

    fn push_last_known_observation(&mut self, entity: u32, clock_s: f64, reason: &str) {
        let (last_observed_t_s, position) = self
            .minimap_last_observed
            .get(&entity)
            .cloned()
            .map(|(clock, position)| (Some(clock), Some(position)))
            .unwrap_or((None, None));
        self.observations.push(ObservationSample {
            object_id: object_id(entity),
            t_s: clock_s,
            source: TrackSource::MinimapVision,
            status: if position.is_some() {
                ObservationStatus::LastKnown
            } else {
                ObservationStatus::NeverObserved
            },
            last_observed_t_s,
            position,
            reason: Some(reason.to_string()),
        });
    }

    fn finish_tracks(
        &mut self,
        base_clock: f64,
        recorded_end_t_s: f64,
        presence: &PresenceLog,
    ) -> Vec<TrackSegment> {
        let open_at_finish = self.current_tracks.keys().copied().collect::<HashSet<_>>();
        for ((entity, source), index) in self.current_tracks.drain() {
            let track = &mut self.tracks[index];
            track.end_clock = Some(
                track
                    .samples
                    .last()
                    .map(|sample| sample.clock_s)
                    .unwrap_or(track.start_clock),
            );
            track.end_reason = Some(if source == TrackSource::MinimapVision {
                TrackEndReason::ObservationGap
            } else {
                TrackEndReason::RecordedEnd
            });
            let _ = entity;
        }
        std::mem::take(&mut self.tracks)
            .into_iter()
            .filter_map(|mut track| {
                let source = track.source?;
                track
                    .samples
                    .sort_by(|a, b| a.clock_s.total_cmp(&b.clock_s));

                // A position/heading observed before battleStart may seed t=0 only while
                // the same entity is still present (or the minimap ping is still fresh).
                // The original observation clock is preserved on the heading sample.
                let seed = track
                    .samples
                    .iter()
                    .filter(|sample| sample.clock_s <= base_clock)
                    .max_by(|a, b| a.clock_s.total_cmp(&b.clock_s))
                    .filter(|sample| {
                        let segment_open_at_start = open_at_finish
                            .contains(&(track.entity_id, source))
                            || track.end_clock.is_some_and(|end| end >= base_clock);
                        if !segment_open_at_start {
                            return false;
                        }
                        match source {
                            TrackSource::WorldPosition => presence.continuously_observed(
                                EntityId::from(track.entity_id),
                                GameClock(sample.clock_s as f32),
                                GameClock(base_clock as f32),
                            ),
                            TrackSource::MinimapVision => {
                                base_clock - sample.clock_s <= POSITION_FRESH_SECONDS
                            }
                        }
                    })
                    .cloned();

                let mut samples = Vec::new();
                if let Some(seed) = seed {
                    samples.push(PositionSample {
                        t_s: 0.0,
                        position: seed.position,
                        heading: seed.heading.and_then(|heading| {
                            let observed_at_t_s = heading.clock_s - base_clock;
                            (observed_at_t_s <= 0.0 && heading.value.is_finite()).then_some(
                                HeadingSample {
                                    source: heading.source,
                                    value: heading.value,
                                    unit: heading.unit,
                                    observed_at_t_s,
                                },
                            )
                        }),
                    });
                }
                samples.extend(track.samples.into_iter().filter_map(|sample| {
                    let t_s = sample.clock_s - base_clock;
                    (t_s > 0.0 && t_s <= recorded_end_t_s).then(|| PositionSample {
                        t_s,
                        position: sample.position,
                        heading: sample.heading.and_then(|heading| {
                            let observed_at_t_s = heading.clock_s - base_clock;
                            (observed_at_t_s <= t_s && heading.value.is_finite()).then_some(
                                HeadingSample {
                                    source: heading.source,
                                    value: heading.value,
                                    unit: heading.unit,
                                    observed_at_t_s,
                                },
                            )
                        }),
                    })
                }));
                samples.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
                let first = samples.first()?;
                let last_t_s = samples.last().map(|sample| sample.t_s).unwrap_or(first.t_s);
                Some(TrackSegment {
                    object_id: object_id(track.entity_id),
                    source,
                    start_t_s: first.t_s,
                    end_t_s: track
                        .end_clock
                        .map(|clock| (clock - base_clock).max(last_t_s))
                        .unwrap_or(last_t_s)
                        .min(recorded_end_t_s),
                    end_reason: track.end_reason.unwrap_or(TrackEndReason::Unknown),
                    samples,
                })
            })
            .collect()
    }

    fn finish_events(&mut self, base_clock: f64, recorded_end_t_s: f64) -> Vec<BattleEvent> {
        self.events
            .sort_by(|a, b| a.clock.total_cmp(&b.clock).then(a.order.cmp(&b.order)));
        std::mem::take(&mut self.events)
            .into_iter()
            .filter_map(|event| {
                let t_s = event.clock - base_clock;
                (t_s >= 0.0 && t_s <= recorded_end_t_s).then(|| BattleEvent {
                    event_id: format!("event:{:08}", event.order + 1),
                    t_s,
                    stable_order: event.order,
                    kind: event.kind.to_string(),
                    actor_object_id: event.actor.map(object_id),
                    target_object_id: event.target.map(object_id),
                    related_object_ids: event.related.into_iter().map(object_id).collect(),
                    position: event.position,
                    cause: event.cause,
                    detail: event.detail,
                    source: event.source.to_string(),
                    quality: event.quality.to_string(),
                    receipt: event.receipt.map(|receipt| receipt.rebased(base_clock)),
                })
            })
            .collect()
    }

    fn finish_scores(
        &self,
        base_clock: f64,
        self_team_id: Option<i64>,
        roster: &[RosterEntry],
        recorded_end_t_s: f64,
    ) -> Vec<TeamScoreTrack> {
        let roster_teams: HashSet<i64> =
            roster.iter().filter_map(|player| player.team_id).collect();
        // 队伍集合取“有正时钟样本”与“只有开局证据”的并集；开局-only 队伍也必须输出。
        let mut team_indices: Vec<usize> = self.score_values.keys().copied().collect();
        for team_index in self.opening_scores.keys() {
            if !self.score_values.contains_key(team_index) {
                team_indices.push(*team_index);
            }
        }
        team_indices.sort_unstable();
        team_indices.dedup();
        team_indices
            .into_iter()
            .map(|team_index| {
                let mapped_team = i64::try_from(team_index)
                    .ok()
                    .filter(|team| (0..=1).contains(team) && roster_teams.contains(team));
                let relation = match (mapped_team, self_team_id) {
                    (Some(team), Some(own)) if team == own => TeamRelation::Friendly,
                    (Some(_), Some(_)) => TeamRelation::Enemy,
                    _ => TeamRelation::Unknown,
                };
                let mut samples: Vec<ScoreSample> = self
                    .score_values
                    .get(&team_index)
                    .into_iter()
                    .flatten()
                    .filter_map(|sample| {
                        let t_s = sample.t_s - base_clock;
                        (t_s >= 0.0 && t_s <= recorded_end_t_s).then(|| ScoreSample {
                            t_s,
                            value: sample.value,
                            source: sample.source.clone(),
                            // 正时钟样本的语义时刻已减 `base_clock`；回执必须同基准
                            // 归一，否则积分回执会停留在绝对游戏时钟，导致当前前缀
                            // 错误地隐藏已收到的分数。
                            receipt: sample.receipt.map(|receipt| receipt.rebased(base_clock)),
                        })
                    })
                    .collect();
                // 开局值只作独立证据：在 `t_s=0` 另加一条样本，保留首条正时钟样本
                // 的真实时刻，不改写它。
                let opening = self.opening_scores.get(&team_index).map(|seed| {
                    let receipt = seed.receipt.rebased(base_clock);
                    let sample = ScoreSample {
                        t_s: 0.0,
                        value: seed.value,
                        source: format!("opening:{}", TEAM_SCORE_SOURCE),
                        receipt: Some(receipt),
                    };
                    samples.insert(0, sample.clone());
                    OpeningScore {
                        t_s: 0.0,
                        value: seed.value,
                        source: format!("opening:{}", TEAM_SCORE_SOURCE),
                        receipt,
                    }
                });
                TeamScoreTrack {
                    team_index,
                    team_id: mapped_team,
                    relation,
                    mapping_source: if mapped_team.is_some() {
                        "upstream_renderer_team_index_roster_id_semantics"
                    } else {
                        "unknown"
                    }
                    .to_string(),
                    source: TEAM_SCORE_SOURCE.to_string(),
                    team_win_score: self.score_target,
                    team_win_score_source: self
                        .score_target
                        .map(|_| "BattleLogic.state.missions.teamWinScore".to_string()),
                    samples,
                    opening,
                }
            })
            .collect()
    }

    fn finish_telemetry(
        &self,
        base_clock: f64,
        roster: &HashMap<u32, &RosterEntry>,
        recorded_end_t_s: f64,
        has_battle_start: bool,
        presence: &PresenceLog,
    ) -> Vec<ShipTelemetry> {
        let mut entities = self
            .telemetry
            .keys()
            .chain(self.roster_max_health.keys())
            .copied()
            .collect::<Vec<_>>();
        entities.sort_unstable();
        entities.dedup();

        entities
            .into_iter()
            .filter_map(|entity| {
                let object = roster.get(&entity)?;
                let raw_samples = self.telemetry.get(&entity);
                let mut samples = raw_samples
                    .into_iter()
                    .flat_map(|samples| samples.iter())
                    .filter_map(|sample| {
                        let t_s = sample.t_s - base_clock;
                        if t_s > recorded_end_t_s {
                            return None;
                        }
                        let dynamic_observed = sample.hp.is_some() || sample.speed_raw.is_some();
                        let valid_until_t_s = if !dynamic_observed {
                            None
                        } else if sample.source == "domain_rule_initial_full_health" {
                            Some(0.0)
                        } else {
                            Some(
                                (presence_window_end(presence, entity, sample.t_s) - base_clock)
                                    .min(recorded_end_t_s)
                                    .max(t_s),
                            )
                        };
                        Some(TelemetrySample {
                            t_s,
                            hp: sample.hp,
                            max_hp: sample.max_hp,
                            speed_raw: sample.speed_raw,
                            position: sample.position.clone(),
                            source: sample.source.clone(),
                            valid_until_t_s,
                        })
                    })
                    .collect::<Vec<_>>();

                let mut max_health_source = self.max_health_source.get(&entity).cloned();
                let raw_max_health_before_start = raw_samples.and_then(|samples| {
                    samples
                        .iter()
                        .filter(|sample| sample.t_s <= base_clock)
                        .filter_map(|sample| sample.max_hp.map(|max_hp| (sample.t_s, max_hp)))
                        .max_by(|(a, _), (b, _)| a.total_cmp(b))
                });
                if max_health_source.is_some() {
                    if !samples.iter().any(|sample| sample.max_hp.is_some())
                        && let Some((observed_clock, max_hp)) = raw_max_health_before_start
                        && let Some(sample) = max_health_telemetry_sample(
                            observed_clock,
                            max_hp,
                            base_clock,
                            recorded_end_t_s,
                            "entity_create_or_property_packet",
                        )
                    {
                        insert_max_health_sample(&mut samples, sample);
                    }
                } else if let Some((observed_clock, max_hp)) =
                    self.roster_max_health.get(&entity).copied()
                    && let Some(sample) = max_health_telemetry_sample(
                        observed_clock,
                        max_hp,
                        base_clock,
                        recorded_end_t_s,
                        "arena_state_player_max_health",
                    )
                {
                    max_health_source = Some(sample.source.clone());
                    insert_max_health_sample(&mut samples, sample);
                }

                let mut initial_health_seeded = false;
                let has_real_health_at_start = raw_samples.is_some_and(|samples| {
                    samples.iter().any(|sample| {
                        (sample.t_s - base_clock).abs() <= f64::EPSILON && sample.hp.is_some()
                    })
                });
                let opening_presence = presence.continuously_observed(
                    EntityId::from(entity),
                    GameClock(base_clock as f32),
                    GameClock(base_clock as f32),
                );
                let opening_window_end_t_s = opening_presence.then(|| {
                    (presence_window_end(presence, entity, base_clock) - base_clock)
                        .min(recorded_end_t_s)
                        .max(0.0)
                });
                let first_real_health_t_s = raw_samples
                    .into_iter()
                    .flat_map(|samples| samples.iter())
                    .filter(|sample| sample.hp.is_some() && sample.t_s >= base_clock)
                    .map(|sample| sample.t_s - base_clock)
                    .min_by(f64::total_cmp);
                let initial_max_health = raw_max_health_before_start.or_else(|| {
                    self.roster_max_health
                        .get(&entity)
                        .copied()
                        .filter(|(observed_clock, _)| *observed_clock <= base_clock)
                });
                if has_battle_start
                    && !has_real_health_at_start
                    && let Some(opening_window_end_t_s) = opening_window_end_t_s
                    && let Some((_, max_hp)) = initial_max_health
                    && max_hp.is_finite()
                    && max_hp > 0.0
                {
                    let valid_until_t_s = first_real_health_t_s
                        .map_or(opening_window_end_t_s, |first_hp_t_s| {
                            opening_window_end_t_s.min(first_hp_t_s)
                        });
                    samples.push(TelemetrySample {
                        t_s: 0.0,
                        hp: Some(max_hp),
                        max_hp: Some(max_hp),
                        speed_raw: None,
                        position: None,
                        source: "domain_rule_initial_full_health".to_string(),
                        valid_until_t_s: Some(valid_until_t_s),
                    });
                    initial_health_seeded = true;
                }

                samples.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
                Some(ShipTelemetry {
                    object_id: object.object_id.clone(),
                    health_availability: if self.health_seen.contains(&entity)
                        || initial_health_seeded
                    {
                        Availability::Partial
                    } else {
                        Availability::Unknown
                    },
                    speed_availability: if self.speed_seen.contains(&entity) {
                        Availability::Partial
                    } else {
                        Availability::Unknown
                    },
                    max_health_source,
                    source: if raw_samples.is_some() {
                        "entity_create_or_property_packet"
                    } else {
                        "arena_state_player_max_health"
                    }
                    .to_string(),
                    samples,
                })
            })
            .collect()
    }

    fn finish_observations(
        &self,
        base_clock: f64,
        recorded_end_t_s: f64,
    ) -> Vec<ObservationSample> {
        self.observations
            .iter()
            .filter_map(|sample| {
                let t_s = sample.t_s - base_clock;
                (t_s >= 0.0 && t_s <= recorded_end_t_s).then(|| ObservationSample {
                    object_id: sample.object_id.clone(),
                    t_s,
                    source: sample.source,
                    status: sample.status,
                    last_observed_t_s: sample
                        .last_observed_t_s
                        .map(|clock| (clock - base_clock).max(0.0)),
                    position: sample.position.clone(),
                    reason: sample.reason.clone(),
                })
            })
            .collect()
    }

    /// 整局区域身份聚合：保存每条创建证据；同一实体映射到不同 `index` 视为冲突。
    /// 不做“最后写入胜”，前缀查询必须按可见回执重新投影。
    fn zone_identity_evidence(
        &self,
        index: usize,
        base_clock: f64,
    ) -> Option<ZoneIdentityEvidence> {
        let evidence = self
            .zone_creates
            .iter()
            .filter(|create| create.index == index)
            .map(|create| ZoneCreateEvidence {
                entity_id: create.entity_id,
                index: create.index,
                receipt: create.receipt.rebased(base_clock),
            })
            .collect::<Vec<_>>();
        if evidence.is_empty() {
            return None;
        }
        let mut entity_ids = evidence
            .iter()
            .map(|item| item.entity_id)
            .collect::<Vec<_>>();
        entity_ids.sort_unstable();
        entity_ids.dedup();
        let conflicted = evidence.iter().any(|item| {
            self.zone_creates
                .iter()
                .any(|other| other.entity_id == item.entity_id && other.index != index)
        });
        Some(ZoneIdentityEvidence {
            index,
            entity_ids,
            mapping_version: "interactive_zone_entity_create.v1".to_string(),
            source: "EntityCreate.InteractiveZone.componentsState.controlPoint.index".to_string(),
            state: if conflicted {
                ZoneIdentityState::Conflicted
            } else {
                ZoneIdentityState::Verified
            },
            evidence,
        })
    }

    fn finish_state_layers(
        &self,
        base_clock: f64,
        _verified: bool,
        recorded_end_t_s: f64,
        presence: &PresenceLog,
    ) -> StateLayers {
        let smoke_samples = self
            .smoke
            .iter()
            .map(|(id, smoke)| SmokeObservation {
                smoke_id: format!("smoke:{id}"),
                observed_start_t_s: (smoke.start_clock - base_clock).max(0.0),
                observed_end_t_s: smoke.end_clock.map(|clock| (clock - base_clock).max(0.0)),
                end_reason: smoke.end_reason.clone(),
                radius_m: smoke.radius_m,
                radius_observed_t_s: smoke
                    .radius_clock
                    .map(|clock| (clock - base_clock).max(0.0)),
                center_samples: smoke
                    .center_samples
                    .iter()
                    .filter_map(|(clock, position)| {
                        let t_s = clock - base_clock;
                        (t_s >= 0.0).then(|| PositionSample {
                            t_s,
                            position: position.clone(),
                            heading: None,
                        })
                    })
                    .collect(),
                geometry_samples: smoke
                    .geometry_samples
                    .iter()
                    .filter_map(|(clock, points)| {
                        let t_s = clock - base_clock;
                        (t_s >= 0.0).then(|| SmokeGeometrySample {
                            t_s,
                            points: points.clone(),
                        })
                    })
                    .collect(),
                source: "smoke_screen_state_and_entity_lifecycle_packets".to_string(),
            })
            .collect::<Vec<_>>();
        let radar_samples = self
            .radar_activations
            .iter()
            .filter_map(|radar| {
                let start_t_s = radar.start_clock - base_clock;
                (start_t_s >= 0.0).then(|| {
                    let nominal_end_t_s = start_t_s + radar.duration_s;
                    let death_t_s = self
                        .death_clocks
                        .get(&radar.entity_id)
                        .map(|clock| clock - base_clock)
                        .filter(|clock| *clock >= start_t_s);
                    let mut effective_end_t_s = nominal_end_t_s;
                    let mut end_reason = "nominal_duration_elapsed";
                    if recorded_end_t_s < effective_end_t_s {
                        effective_end_t_s = recorded_end_t_s;
                        end_reason = "recorded_end";
                    }
                    if let Some(death_t_s) = death_t_s
                        && death_t_s < effective_end_t_s
                    {
                        effective_end_t_s = death_t_s;
                        end_reason = "ship_destroyed";
                    }
                    RadarActivation {
                        object_id: object_id(radar.entity_id),
                        kind: radar.kind.clone(),
                        start_t_s,
                        nominal_end_t_s,
                        effective_end_t_s: Some(effective_end_t_s),
                        end_reason: Some(end_reason.to_string()),
                        range_m: radar.range_m,
                        range_source: radar.range_source.clone(),
                        source: "packet_consumable_activation_and_build_gameparams".to_string(),
                        observation_scope: "activation_only_no_target_visibility_claim".to_string(),
                    }
                })
            })
            .collect::<Vec<_>>();
        let consumable_samples = self
            .consumable_activations
            .iter()
            .filter_map(|activation| {
                let start_t_s = activation.start_clock - base_clock;
                if !(0.0..=recorded_end_t_s).contains(&start_t_s) {
                    return None;
                }
                let nominal_end_t_s = start_t_s + activation.duration_s;
                let death_t_s = self
                    .death_clocks
                    .get(&activation.entity_id)
                    .map(|clock| clock - base_clock)
                    .filter(|clock| *clock >= start_t_s);
                let mut effective_end_t_s = nominal_end_t_s;
                let mut end_reason = "nominal_duration_elapsed";
                if recorded_end_t_s < effective_end_t_s {
                    effective_end_t_s = recorded_end_t_s;
                    end_reason = "recorded_end";
                }
                if let Some(death_t_s) = death_t_s
                    && death_t_s < effective_end_t_s
                {
                    effective_end_t_s = death_t_s;
                    end_reason = "ship_destroyed";
                }
                Some(ConsumableActivation {
                    object_id: object_id(activation.entity_id),
                    kind: activation.kind.clone(),
                    start_t_s,
                    nominal_end_t_s,
                    effective_end_t_s: Some(effective_end_t_s),
                    end_reason: Some(end_reason.to_string()),
                    end_scope: EndScope::Final,
                    receipt: Some(activation.receipt.rebased(base_clock)),
                    source: "packet_consumable_activation".to_string(),
                })
            })
            .collect::<Vec<_>>();
        let capture_zone_samples = self
            .capture_zones
            .iter()
            .filter_map(|(index, zone)| {
                let center = zone.center.clone()?;
                let radius_m = zone.radius_m?;
                let samples = zone
                    .samples
                    .iter()
                    .filter_map(|(clock, sample)| {
                        let t_s = clock - base_clock;
                        (0.0..=recorded_end_t_s)
                            .contains(&t_s)
                            .then(|| CaptureZoneStateSample {
                                t_s,
                                receipt: sample.receipt.map(|receipt| receipt.rebased(base_clock)),
                                ..sample.clone()
                            })
                    })
                    .collect::<Vec<_>>();
                (!samples.is_empty()).then(|| CaptureZone {
                    object_id: format!("capture_zone:{index}"),
                    index: Some(*index),
                    label: capture_zone_label(*index, zone.control_point_type.as_deref()),
                    center,
                    radius_m,
                    control_point_type: zone.control_point_type.clone(),
                    samples,
                    source: "InteractiveZone_geometry_and_BattleLogic_capture_state".to_string(),
                    identity: self.zone_identity_evidence(*index, base_clock),
                })
            })
            .collect::<Vec<_>>();
        let visibility = self
            .visibility_samples
            .iter()
            .filter_map(|sample| {
                let t_s = sample.t_s - base_clock;
                (t_s <= recorded_end_t_s).then(|| VisibilitySample {
                    object_id: sample.object_id.clone(),
                    t_s,
                    scope: sample.scope.clone(),
                    status: sample.status.clone(),
                    known_reasons: sample.known_reasons.clone(),
                    visibility_flags: sample.visibility_flags,
                    visibility_flags_observed_at_t_s: sample
                        .visibility_flags_observed_at_t_s
                        .map(|clock| clock - base_clock),
                    visibility_flags_valid_until_t_s: sample.visibility_flags_observed_at_t_s.map(
                        |clock| {
                            (presence_window_end(
                                presence,
                                entity_from_object_id(&sample.object_id),
                                clock,
                            ) - base_clock)
                                .min(recorded_end_t_s)
                                .max(clock - base_clock)
                        },
                    ),
                    unknown_bits: sample.unknown_bits,
                    is_invisible: sample.is_invisible,
                    is_invisible_observed_at_t_s: sample
                        .is_invisible_observed_at_t_s
                        .map(|clock| clock - base_clock),
                    is_invisible_valid_until_t_s: sample.is_invisible_observed_at_t_s.map(
                        |clock| {
                            (presence_window_end(
                                presence,
                                entity_from_object_id(&sample.object_id),
                                clock,
                            ) - base_clock)
                                .min(recorded_end_t_s)
                                .max(clock - base_clock)
                        },
                    ),
                    reason: sample.reason.clone(),
                    source: sample.source.clone(),
                })
            })
            .collect::<Vec<_>>();
        let mut burning_flags = self
            .burn_flags_samples
            .iter()
            .filter_map(|sample| {
                let t_s = sample.clock_s - base_clock;
                let valid_until_t_s =
                    (presence_window_end(presence, sample.entity_id, sample.clock_s) - base_clock)
                        .min(recorded_end_t_s)
                        .max(t_s);
                (t_s <= recorded_end_t_s).then(|| BurningFlagsSample {
                    object_id: object_id(sample.entity_id),
                    t_s,
                    raw_flags: sample.raw_flags,
                    fire_sections: (sample.raw_flags & 0x000f) as u8,
                    flood_sections: ((sample.raw_flags & 0x00f0) >> 4) as u8,
                    acid: sample.raw_flags & (1 << 8) != 0,
                    wildfire: sample.raw_flags & (1 << 9) != 0,
                    valid_until_t_s,
                    source: sample.source.to_string(),
                })
            })
            .collect::<Vec<_>>();
        // clock=0 的 Vehicle EntityCreate 里若真实存在 burningFlags，它就是开局首样本。
        // 只延续到「同一连续观测窗口末尾」与「该舰首条正时钟燃烧样本」中较早者：
        // 前者排除 AOI 缺口之后的无观测区间，后者交棒给真实更新；也不为未收到该
        // 字段的舰船补 0。
        if recorded_end_t_s >= 0.0 {
            let mut first_updates: HashMap<u32, f64> = HashMap::new();
            for sample in &self.burn_flags_samples {
                if !valid_clock(sample.clock_s) {
                    continue;
                }
                first_updates
                    .entry(sample.entity_id)
                    .and_modify(|clock| *clock = clock.min(sample.clock_s))
                    .or_insert(sample.clock_s);
            }
            for (entity_id, raw_flags) in &self.opening_burn_flags {
                let window_end = presence_window_end(presence, *entity_id, 0.0);
                let valid_until_t_s = opening_burn_valid_until(
                    window_end,
                    first_updates.get(entity_id).copied(),
                    base_clock,
                    recorded_end_t_s,
                );
                burning_flags.push(BurningFlagsSample {
                    object_id: object_id(*entity_id),
                    t_s: 0.0,
                    raw_flags: *raw_flags,
                    fire_sections: (*raw_flags & 0x000f) as u8,
                    flood_sections: ((*raw_flags & 0x00f0) >> 4) as u8,
                    acid: *raw_flags & (1 << 8) != 0,
                    wildfire: *raw_flags & (1 << 9) != 0,
                    valid_until_t_s,
                    source: "entity_create_battle_start".to_string(),
                });
            }
            burning_flags.sort_by(|left, right| {
                left.t_s
                    .total_cmp(&right.t_s)
                    .then(left.object_id.cmp(&right.object_id))
            });
        }
        StateLayers {
            smoke: StateLayer {
                availability: if smoke_samples.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("SmokeScreenState_and_EntityCreate_EntityLeave".to_string()),
                reason: Some(
                    "仅显示回放记录者观察到的烟幕；没有记录的区域不表示没有烟幕。".to_string(),
                ),
                samples: smoke_samples,
            },
            radar: StateLayer {
                availability: if radar_samples.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("Radar_and_HydroacousticSearch_activation_packets".to_string()),
                reason: Some(
                    "显示已记录的启用时间与预计持续时间，实际生效时长可能不同；范围圈不能证明哪些目标被发现。"
                        .to_string(),
                ),
                samples: radar_samples,
            },
            consumables: StateLayer {
                availability: if self.consumables_observed {
                    Availability::Partial
                } else {
                    Availability::Unknown
                },
                source: Some("active_consumables_activation_packets".to_string()),
                reason: Some(
                    "显示回放记录到的消耗品启用与持续时间，不推断冷却或剩余次数。".to_string(),
                ),
                samples: consumable_samples,
            },
            capture_zones: StateLayer {
                availability: if capture_zone_samples.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("InteractiveZone_and_BattleLogic_capture_points".to_string()),
                reason: Some(
                    "显示回放记录到的占领区状态；第一次记录到的归属不计为一次占领事件。"
                        .to_string(),
                ),
                samples: capture_zone_samples,
            },
            visibility: StateLayer {
                availability: if self.flags_observed {
                    Availability::Partial
                } else {
                    Availability::Unknown
                },
                source: Some(
                    "Vehicle.visibilityFlags_and_isInvisible_entity_properties".to_string(),
                ),
                reason: Some(
                    "本舰标记表示被敌方发现的原因；敌舰是否可见，以回放记录者视角为准。失去记录后状态显示为未知。"
                        .to_string(),
                ),
                samples: visibility,
            },
            burning_flags: StateLayer {
                availability: if burning_flags.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some(
                    "raw_VehicleProps.burningFlags_property_arrivals_and_entity_create_initial_state"
                        .to_string(),
                ),
                reason: Some(
                    "显示回放记录到的起火、进水等状态；缺少记录时保持未知。".to_string(),
                ),
                samples: burning_flags,
            },
        }
    }

    fn finish_live_stats(
        &self,
        base_clock: f64,
        recorded_end_t_s: f64,
        report: &BattleReport,
        roster: &[RosterEntry],
    ) -> LiveStatistics {
        let self_object_id = roster
            .iter()
            .find(|player| player.is_self)
            .map(|player| player.object_id.clone());
        let damage_samples = self_object_id
            .as_ref()
            .map(|self_id| {
                self.live_damage_samples
                    .iter()
                    .filter_map(|(clock, total)| {
                        let t_s = clock - base_clock;
                        (t_s >= 0.0 && t_s <= recorded_end_t_s && total.is_finite()).then(|| {
                            LiveDamageSample {
                                object_id: self_id.clone(),
                                t_s,
                                enemy_total: *total,
                            }
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let ribbon_samples = self_object_id
            .as_ref()
            .map(|self_id| {
                report
                    .ribbon_events()
                    .iter()
                    .filter_map(|event| {
                        let t_s = f64::from(event.clock.0) - base_clock;
                        if t_s < 0.0 || t_s > recorded_end_t_s || event.count == 0 {
                            return None;
                        }
                        let ribbon_key = event
                            .ribbon
                            .translation_key()
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("unknown:{:?}", event.ribbon));
                        Some(LiveRibbonIncrement {
                            object_id: self_id.clone(),
                            t_s,
                            ribbon_key,
                            count: u64::try_from(event.count).unwrap_or(u64::MAX),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        LiveStatistics {
            self_enemy_damage: StateLayer {
                availability: if damage_samples.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("receiveDamageStat_enemy_cumulative_totals".to_string()),
                reason: Some(
                    "每个 weapon/category 键按实时累计值替换后求和；结算总伤害不用于历史回填"
                        .to_string(),
                ),
                samples: damage_samples,
            },
            self_ribbons: StateLayer {
                availability: if ribbon_samples.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("BattleReport.ribbon_events_raw_packet_clock".to_string()),
                reason: Some(
                    "仅记录上游可重建的本舰勋带增量；结算勋带与成就不提前用于历史".to_string(),
                ),
                samples: ribbon_samples,
            },
        }
    }

    fn finish_combat_layers(
        &self,
        provider: &GameMetadataProvider,
        base_clock: f64,
        recorded_end_t_s: f64,
    ) -> CombatLayers {
        let hit_index = index_salvo_hits(&self.salvo_hits);
        // 逐发 ballistic 估算缓存：只在收尾阶段对「无命中记录的发」求解一次。
        // 键包含 params_id、10 m 距离桶与 0.1 m/s 速度桶——同名弹药在不同舰上可能
        // 受修正速度不同，只按 params_id 缓存会误复用。
        let mut estimate_cache: BTreeMap<(u64, i64, i64), Option<f64>> = BTreeMap::new();
        let shell_salvos = self
            .shell_salvos
            .values()
            .filter_map(|salvo| {
                let start_t_s = salvo.start_clock - base_clock;
                if !(0.0..=recorded_end_t_s).contains(&start_t_s) {
                    return None;
                }
                // 已发射的炮弹在舰船沉没后仍会继续飞行（上游 projectile 按 30 秒老化、
                // 击沉不清除 projectile），因此齐射只按自身生命周期与记录末端裁剪，
                // 不随 owner 死亡提前结束；死亡裁剪只适用于 radar／消耗品。
                let nominal_end_t_s = salvo.nominal_end_clock - base_clock;
                let mut shot_views = Vec::with_capacity(salvo.shots.len());
                let mut shot_ends = Vec::with_capacity(salvo.shots.len());
                let mut observed_end_max: Option<f64> = None;
                let mut estimated_end_max: Option<f64> = None;
                for shot in &salvo.shots {
                    let observed_impact = hit_index
                        .get(&(
                            salvo.owner_id,
                            salvo.salvo_id,
                            salvo.fired_at_bits,
                            shot.shot_id,
                        ))
                        .filter(|hit| {
                            valid_observed_t_s(hit.clock - base_clock, start_t_s, recorded_end_t_s)
                        })
                        .map(|hit| ShellSalvoShotImpact {
                            t_s: hit.clock - base_clock,
                            flight_s: hit.clock - salvo.start_clock,
                            position: hit.position.clone(),
                            hit_type: hit.hit_type.clone(),
                        });
                    let (nominal_shot_end_t_s, observed) = shot_projection_end(
                        start_t_s,
                        shot.duration_s,
                        observed_impact.as_ref().map(|impact| impact.t_s),
                    );
                    // 只有未观测发才用有源 ballistic 估算；命中发绝不被估算覆盖。
                    let estimated_end_t_s = if observed {
                        None
                    } else {
                        let key =
                            ballistic_cache_key(salvo.params_id, shot.horizontal_m, shot.speed_m_s);
                        let seconds = match estimate_cache.get(&key) {
                            Some(value) => *value,
                            None => {
                                let value = ballistic_flight_time(
                                    provider,
                                    salvo.params_id,
                                    shot.horizontal_m,
                                    shot.speed_m_s,
                                );
                                estimate_cache.insert(key, value);
                                value
                            }
                        };
                        // 估算不是观测：允许结束晚于录像截止，只要求晚于发射且有限。
                        // 录像末端的裁剪由整轮 `effective_end_t_s` 负责，避免中途进度被
                        // 回退成旧名义时长。
                        seconds
                            .map(|seconds| start_t_s + seconds)
                            .filter(|value| value.is_finite() && *value > start_t_s)
                    };
                    let shot_end_t_s = if observed {
                        nominal_shot_end_t_s
                    } else {
                        estimated_end_t_s.unwrap_or(nominal_shot_end_t_s)
                    };
                    if let Some(value) = observed_impact.as_ref().map(|impact| impact.t_s)
                        && value.is_finite()
                    {
                        observed_end_max =
                            Some(observed_end_max.map_or(value, |current| current.max(value)));
                    }
                    if let Some(value) = estimated_end_t_s {
                        estimated_end_max =
                            Some(estimated_end_max.map_or(value, |current| current.max(value)));
                    }
                    shot_ends.push(shot_end_t_s);
                    shot_views.push(ShellSalvoShot {
                        shot_id: shot.shot_id,
                        origin: shot.origin.clone(),
                        aim: shot.aim.clone(),
                        nominal_end_t_s: start_t_s + shot.duration_s,
                        observed_impact,
                        estimated_end_t_s,
                        source: if observed {
                            "shot_hit_history_owner_shot_id"
                        } else if estimated_end_t_s.is_some() {
                            "game_params_ballistics_estimate"
                        } else {
                            "packet_salvo_shot_nominal"
                        }
                        .to_string(),
                    });
                }
                let (effective_end_t_s, end_reason) = salvo_projection_end(
                    nominal_end_t_s,
                    &shot_ends,
                    observed_end_max,
                    estimated_end_max,
                    recorded_end_t_s,
                );
                Some(ShellSalvo {
                    object_id: format!(
                        "salvo:{}:{}:{}:{}",
                        salvo.owner_id,
                        salvo.salvo_id,
                        salvo.first_shot,
                        salvo.start_clock.to_bits()
                    ),
                    owner_object_id: object_id(salvo.owner_id),
                    salvo_id: salvo.salvo_id,
                    start_t_s,
                    nominal_end_t_s,
                    effective_end_t_s: Some(effective_end_t_s),
                    end_reason: Some(end_reason.to_string()),
                    weapon_kind: salvo.weapon_kind.clone(),
                    shot_count: salvo.shot_count,
                    origin: salvo.origin.clone(),
                    aim: salvo.aim.clone(),
                    source: "packet_salvo_endpoints".to_string(),
                    trajectory_kind: "aim_projection".to_string(),
                    shots: shot_views,
                })
            })
            .collect::<Vec<_>>();
        let recorded_end_clock = base_clock + recorded_end_t_s;
        let torpedoes = self
            .torpedoes
            .values()
            .filter_map(|torpedo| {
                let start_t_s = torpedo.start_clock - base_clock;
                if !(0.0..=recorded_end_t_s).contains(&start_t_s) {
                    return None;
                }
                let (end_clock, end_reason) = match torpedo.end_clock {
                    Some(end_clock) if end_clock <= recorded_end_clock => (
                        end_clock,
                        torpedo
                            .end_reason
                            .clone()
                            .unwrap_or_else(|| "active_disappeared".to_string()),
                    ),
                    _ => (recorded_end_clock, "recorded_end".to_string()),
                };
                Some(TorpedoTrack {
                    object_id: format!(
                        "torpedo:{}:{}:{}",
                        torpedo.owner_id,
                        torpedo.shot_id,
                        torpedo.start_clock.to_bits()
                    ),
                    owner_object_id: object_id(torpedo.owner_id),
                    salvo_id: torpedo.salvo_id,
                    start_t_s,
                    end_t_s: Some((end_clock - base_clock).max(start_t_s)),
                    end_reason: Some(end_reason),
                    updates: torpedo
                        .updates
                        .iter()
                        .filter_map(|(clock, update)| {
                            let t_s = clock - base_clock;
                            (0.0..=recorded_end_t_s)
                                .contains(&t_s)
                                .then(|| TorpedoUpdate {
                                    t_s,
                                    origin: update.origin.clone(),
                                    direction_world: update.direction_world,
                                    has_maneuver: update.has_maneuver,
                                    has_acoustic_guidance: update.has_acoustic_guidance,
                                })
                        })
                        .collect(),
                    samples: torpedo
                        .samples
                        .iter()
                        .filter_map(|(clock, position)| {
                            let t_s = clock - base_clock;
                            (0.0..=recorded_end_t_s)
                                .contains(&t_s)
                                .then(|| PositionSample {
                                    t_s,
                                    position: position.clone(),
                                    heading: None,
                                })
                        })
                        .collect(),
                    source: "packet_launch_direction_with_extrapolation".to_string(),
                })
            })
            .collect::<Vec<_>>();
        let planes = self
            .planes
            .values()
            .filter_map(|plane| {
                let intervals = plane
                    .intervals
                    .iter()
                    .filter_map(|(start_clock, end_clock, reason)| {
                        let start_t_s = start_clock - base_clock;
                        if !(0.0..=recorded_end_t_s).contains(&start_t_s) {
                            return None;
                        }
                        let (end_t_s, end_reason) = match end_clock {
                            Some(end_clock) if *end_clock < recorded_end_clock => (
                                Some((*end_clock - base_clock).max(start_t_s)),
                                reason.clone(),
                            ),
                            _ => (Some(recorded_end_t_s), Some("recorded_end".to_string())),
                        };
                        Some(ActivityInterval {
                            start_t_s,
                            end_t_s,
                            end_reason,
                        })
                    })
                    .collect::<Vec<_>>();
                let segments = plane
                    .segments
                    .iter()
                    .filter_map(|segment| {
                        let samples = segment
                            .iter()
                            .filter_map(|(clock, position)| {
                                let t_s = clock - base_clock;
                                (0.0..=recorded_end_t_s)
                                    .contains(&t_s)
                                    .then(|| PositionSample {
                                        t_s,
                                        position: position.clone(),
                                        heading: None,
                                    })
                            })
                            .collect::<Vec<_>>();
                        (!samples.is_empty()).then_some(samples)
                    })
                    .collect::<Vec<_>>();
                (!intervals.is_empty() && !segments.is_empty()).then(|| PlaneTrack {
                    object_id: plane_object_id(plane.packed_id),
                    owner_object_id: object_id(plane.owner_id),
                    packet_receiver_object_id: Some(format!("avatar:{}", plane.receiver_id)),
                    team_id: Some(i64::from(plane.team_id)),
                    params_id: plane.params_id,
                    plane_type: plane_type_info(provider, plane.params_id),
                    active_intervals: intervals,
                    segments,
                    source: "packet_minimap_samples_packed_plane_owner".to_string(),
                })
            })
            .collect::<Vec<_>>();
        CombatLayers {
            shell_salvos: StateLayer {
                availability: if shell_salvos.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("packet_salvo_endpoints".to_string()),
                reason: Some(
                    "炮弹线表示俯视轨迹，部分落点为估算，不能据此判断命中目标。".to_string(),
                ),
                samples: shell_salvos,
            },
            torpedoes: StateLayer {
                availability: if torpedoes.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("packet_torpedo_launch_and_direction_updates".to_string()),
                reason: Some("鱼雷轨迹根据运动数据推算，只显示回放确认的活动时段。".to_string()),
                samples: torpedoes,
            },
            planes: StateLayer {
                availability: if planes.is_empty() {
                    Availability::Unknown
                } else {
                    Availability::Partial
                },
                source: Some("active_plane_minimap_packets_packed_owner".to_string()),
                reason: Some("飞机航迹按回放小地图记录绘制，缺少记录的时段断开。".to_string()),
                samples: planes,
            },
        }
    }
}

#[cfg(test)]
mod coordinate_tests {
    use super::*;

    #[test]
    fn raw_minimap_projection_matches_quantized_world_coordinates() {
        let map_size_m = 240_000.0;
        let half_cell_m = 5000.0 * BW_TO_METERS / 2047.0 / 2.0;
        for (target_x_m, target_z_m) in [(-56_123.0, 12_345.0), (0.0, 0.0), (48_000.0, -63_000.0)] {
            let quantize = |value_m: f64| {
                (((value_m / BW_TO_METERS + 2500.0) / 5000.0) * 2047.0)
                    .round()
                    .clamp(0.0, 2047.0) as u16
            };
            let raw_x = quantize(target_x_m);
            let raw_y = quantize(target_z_m);
            let decoded_x_m = minimap_raw_world_m(raw_x);
            let decoded_z_m = minimap_raw_world_m(raw_y);
            assert!((decoded_x_m - target_x_m).abs() <= half_cell_m + f64::EPSILON * 8.0);
            assert!((decoded_z_m - target_z_m).abs() <= half_cell_m + f64::EPSILON * 8.0);

            let world_projection = world_m_to_map_normalized(target_x_m, target_z_m, map_size_m);
            let minimap_projection =
                world_m_to_map_normalized(decoded_x_m, decoded_z_m, map_size_m);
            let max_normalized_error = half_cell_m / map_size_m + 1e-12;
            assert!((world_projection.0 - minimap_projection.0).abs() <= max_normalized_error);
            assert!((world_projection.1 - minimap_projection.1).abs() <= max_normalized_error);
        }
    }

    #[test]
    fn raw_minimap_zero_pair_is_filtered_as_visibility_sentinel() {
        assert!(minimap_position(NormalizedPos::new(-1.5, -1.5)).is_none());
        assert_eq!(
            minimap_position(NormalizedPos::new(0.5, 0.25)),
            Some(Position::Minimap11Bit {
                x_raw_11bit: 1024,
                y_raw_11bit: 896
            })
        );
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    #[test]
    fn direct_visibility_properties_keep_zero_and_entity_leave_unknown() {
        let mut collector = PacketCollector::default();
        collector.note_entity_created(7, 1.0);
        collector.record_visibility_properties(
            7,
            1.0,
            Some(0),
            None,
            "vehicle_visibility_flags_property_packet",
        );
        collector.record_visibility_properties(
            7,
            8.0,
            Some(1),
            Some(false),
            "vehicle_visibility_property_packet",
        );

        assert_eq!(collector.visibility_samples[1].status, "not_detected");
        assert_eq!(collector.visibility_samples[1].visibility_flags, Some(0));
        assert_eq!(
            collector.visibility_samples[1].visibility_flags_observed_at_t_s,
            Some(1.0)
        );
        assert_eq!(collector.visibility_samples[2].status, "detected");
        assert_eq!(
            collector.visibility_samples[2].visibility_flags_observed_at_t_s,
            Some(8.0)
        );
        assert_eq!(
            collector.visibility_samples[2].is_invisible_observed_at_t_s,
            Some(8.0)
        );

        collector.note_entity_left(7, 9.0);
        let left = collector.visibility_samples.last().unwrap();
        assert_eq!(left.status, "unknown");
        assert_eq!(left.visibility_flags, Some(1));
        assert_eq!(left.visibility_flags_observed_at_t_s, Some(8.0));
        assert_eq!(left.reason.as_deref(), Some("entity_leave_packet"));
        assert!(collector.flags_observed);
    }
}

#[cfg(test)]
mod localization_tests {
    use super::{japanese_name_choice, resolved_ship_name, valid_battle_start_clock};
    use gettext::Catalog;
    use wowsunpack::data::ResourceLoader;
    use wowsunpack::game_params::provider::GameMetadataProvider;
    use wowsunpack::game_params::types::GameParamProvider;

    #[test]
    fn only_ja_catalog_can_provide_japanese_original_name() {
        let (name, fallback, source) = japanese_name_choice(
            Some("夕立".to_string()),
            Some("Yūdachi".to_string()),
            Some("椿".to_string()),
        );
        assert_eq!(name.as_deref(), Some("夕立"));
        assert_eq!(fallback.as_deref(), Some("椿"));
        assert_eq!(source, "ja");
    }

    #[test]
    fn zh_tw_transliteration_only_ever_becomes_fallback() {
        // build 13357625 实测：zh_tw 的 IDS_PJSB506 -> "Mutsu"、IDS_PJSD507 -> "Yūdachi"
        // 都是 Latin 转写，不能冒充原名。
        let (name, fallback, source) =
            japanese_name_choice(None, Some("Mutsu".to_string()), Some("鲭".to_string()));
        assert_eq!(name, None);
        assert_eq!(fallback.as_deref(), Some("Mutsu"));
        assert_eq!(source, "japanese_original_unavailable");

        let (name, fallback, source) = japanese_name_choice(None, None, Some("鲭".to_string()));
        assert_eq!(name, None);
        assert_eq!(fallback.as_deref(), Some("鲭"));
        assert_eq!(source, "japanese_original_unavailable");
    }

    #[test]
    fn battle_start_clock_keeps_valid_zero_and_rejects_missing_or_invalid() {
        assert_eq!(valid_battle_start_clock(Some(0.0)), Some(0.0));
        assert_eq!(valid_battle_start_clock(Some(45.5)), Some(45.5));
        assert_eq!(valid_battle_start_clock(None), None);
        assert_eq!(valid_battle_start_clock(Some(-1.0)), None);
        assert_eq!(valid_battle_start_clock(Some(f64::NAN)), None);
    }

    /// 真实 GameParams + 无翻译 provider 的舰名降级。
    ///
    /// 这是 provider／resolved_ship_name 层证据，不是完整回放在缺所有 catalog 环境下的
    /// 解析通过记录；不加载任何 catalog 目录，只读取本机真实安装目录的 VFS 与
    /// GameParams。`WBR_TEST_GAME_DIR` 可覆盖安装目录。
    #[test]
    #[ignore = "需要本机真实游戏安装（含匹配 build 的 res_packages 与 bin/idx）；N2 本机有限补证专用"]
    fn real_gameparams_without_any_translation_catalog_degrades_ship_names() {
        use wowsunpack::data::Version;
        use wowsunpack::game_data;

        let game_dir = match std::env::var_os("WBR_TEST_GAME_DIR") {
            Some(value) => std::path::PathBuf::from(value),
            None => panic!("请先设置 WBR_TEST_GAME_DIR"),
        };
        assert!(
            game_dir.join("res_packages").is_dir() && game_dir.join("bin").is_dir(),
            "需要真实游戏安装目录：{}",
            game_dir.display()
        );

        let version = Version::from_client_exe("15,9,0,13357625");
        let resources = game_data::load_game_resources(&game_dir, &version)
            .expect("读取真实游戏安装目录的 VFS");
        let provider = GameMetadataProvider::from_vfs(&resources.vfs).expect("读取真实 GameParams");
        assert_eq!(
            provider.translation_epoch(),
            0,
            "测试前提：provider 不得加载任何 catalog"
        );

        let mut japanese = None;
        let mut foreign = None;
        for param in provider.params() {
            if param.vehicle().is_none() {
                continue;
            }
            if param.nation() == "Japan" {
                japanese.get_or_insert_with(|| param.clone());
            } else {
                foreign.get_or_insert_with(|| param.clone());
            }
        }
        let japanese = japanese.expect("真实 GameParams 中应存在日本舰");
        let foreign = foreign.expect("真实 GameParams 中应存在非日本舰");

        assert_eq!(provider.localized_name_from_param(&japanese), None);
        assert_eq!(provider.localized_name_from_param(&foreign), None);

        let no_catalogs: &[(String, Catalog)] = &[];
        let (name, fallback, source) = resolved_ship_name(&japanese, &provider, no_catalogs);
        assert_eq!(name, None, "没有 ja 目录时不得把参数名或转写冒充日文原名");
        assert_eq!(
            fallback, None,
            "没有 zh_tw 与全局 catalog 时没有可回退显示名"
        );
        assert_eq!(source, "japanese_original_unavailable");

        let (foreign_name, foreign_fallback, foreign_source) =
            resolved_ship_name(&foreign, &provider, no_catalogs);
        assert_eq!(foreign_fallback, None);
        assert_eq!(foreign_name, Some(foreign.id().to_string()));
        assert_eq!(foreign_source, "game_param_id_fallback");

        println!(
            "游戏目录: {}\nbuild: {}\n日本舰: index={} id={} name={:?} source={}\n非日本舰: index={} id={} name={:?} source={}",
            game_dir.display(),
            version.build_number().unwrap_or(0),
            japanese.index(),
            japanese.id(),
            name,
            source,
            foreign.index(),
            foreign.id(),
            foreign_name,
            foreign_source
        );
    }
}

#[cfg(test)]
mod finish_and_telemetry_tests {
    use super::{
        PacketCollector, TelemetrySample, choose_finish_reason, max_health_telemetry_sample,
    };
    use crate::dataset::{Availability, RosterEntry, TeamRelation};
    use std::collections::HashMap;
    use wows_battle_world::resources::{PresenceLog, PresenceWindow};
    use wows_replays::types::{EntityId, GameClock};

    fn self_roster_entry() -> RosterEntry {
        RosterEntry {
            object_id: "ship:7".to_string(),
            display_name: None,
            ship_name: None,
            ship_name_fallback: None,
            ship_name_source: "test".to_string(),
            ship_asset_key: None,
            ship_tier: None,
            is_supership: None,
            ship_class: None,
            team_id: Some(0),
            relation: TeamRelation::Friendly,
            is_self: true,
            is_bot: false,
        }
    }

    fn presence_window(
        entity: u32,
        entered: f32,
        left: Option<f32>,
        last_seen: f32,
    ) -> PresenceLog {
        let mut presence = PresenceLog::default();
        let id = EntityId::from(entity);
        presence
            .windows
            .entry(id)
            .or_default()
            .push(PresenceWindow {
                entered: GameClock(entered),
                left: left.map(GameClock),
            });
        presence.note_seen(id, GameClock(last_seen));
        presence
    }

    #[test]
    fn battle_report_finish_type_overrides_settlement_constant() {
        let report_reason = wows_replays::analyzer::decoder::FinishType::Score
            .name()
            .to_string();
        let (reason, source) =
            choose_finish_reason(Some(report_reason), Some("TIMEOUT".to_string()));

        assert_eq!(reason.as_deref(), Some("SCORE"));
        assert_eq!(source, "battle_report.finish_type");
    }

    #[test]
    fn settlement_constant_is_used_when_report_finish_type_is_unavailable() {
        let (reason, source) = choose_finish_reason(None, Some("TIMEOUT".to_string()));

        assert_eq!(reason.as_deref(), Some("TIMEOUT"));
        assert_eq!(source, "constants.FINISH_REASONS");
    }

    #[test]
    fn arena_max_health_is_marked_at_battle_start_when_observed_before_it() {
        let sample = max_health_telemetry_sample(
            25.0,
            82_000.0,
            30.0,
            90.0,
            "arena_state_player_max_health",
        )
        .expect("valid arena max health should be retained");

        assert_eq!(sample.t_s, 0.0);
        assert_eq!(sample.hp, None);
        assert_eq!(sample.max_hp, Some(82_000.0));
        assert_eq!(sample.source, "arena_state_player_max_health");
    }

    #[test]
    fn arena_max_health_keeps_a_mid_battle_spawn_time() {
        let sample = max_health_telemetry_sample(
            45.0,
            82_000.0,
            30.0,
            90.0,
            "arena_state_player_max_health",
        )
        .expect("valid arena max health should be retained");

        assert_eq!(sample.t_s, 15.0);
    }

    #[test]
    fn initial_full_health_seed_is_limited_to_opening_presence_and_first_real_hp() {
        let entity = 7;
        let entry = self_roster_entry();
        let roster = HashMap::from([(entity, &entry)]);
        let mut collector = PacketCollector::default();
        collector.roster_max_health.insert(entity, (8.0, 82_000.0));
        collector.telemetry.insert(
            entity,
            vec![TelemetrySample {
                t_s: 15.0,
                hp: Some(60_000.0),
                max_hp: None,
                speed_raw: None,
                position: None,
                source: "entity_create_or_property_packet".to_string(),
                valid_until_t_s: None,
            }],
        );
        collector.health_seen.insert(entity);
        let presence = presence_window(entity, 8.0, Some(22.0), 22.0);

        let telemetry = collector.finish_telemetry(10.0, &roster, 20.0, true, &presence);
        let ship = &telemetry[0];
        let seed = ship
            .samples
            .iter()
            .find(|sample| sample.source == "domain_rule_initial_full_health")
            .expect("a verified opening presence window permits the t=0 seed");

        assert_eq!(seed.t_s, 0.0);
        assert_eq!(seed.hp, Some(82_000.0));
        assert_eq!(seed.valid_until_t_s, Some(5.0));
        assert_eq!(ship.health_availability, Availability::Partial);
    }

    #[test]
    fn no_initial_full_health_seed_without_presence_covering_battle_start() {
        let entity = 7;
        let entry = self_roster_entry();
        let roster = HashMap::from([(entity, &entry)]);
        let mut collector = PacketCollector::default();
        collector.roster_max_health.insert(entity, (8.0, 82_000.0));
        let presence = presence_window(entity, 15.0, None, 22.0);

        let telemetry = collector.finish_telemetry(10.0, &roster, 20.0, true, &presence);
        let ship = &telemetry[0];

        assert!(
            !ship
                .samples
                .iter()
                .any(|sample| sample.source == "domain_rule_initial_full_health")
        );
        assert_eq!(ship.health_availability, Availability::Unknown);
    }

    #[test]
    fn initial_full_health_seed_expires_at_presence_window_end() {
        let entity = 7;
        let entry = self_roster_entry();
        let roster = HashMap::from([(entity, &entry)]);
        let mut collector = PacketCollector::default();
        collector.roster_max_health.insert(entity, (8.0, 82_000.0));
        collector.telemetry.insert(
            entity,
            vec![TelemetrySample {
                t_s: 15.0,
                hp: Some(60_000.0),
                max_hp: None,
                speed_raw: None,
                position: None,
                source: "entity_create_or_property_packet".to_string(),
                valid_until_t_s: None,
            }],
        );
        let presence = presence_window(entity, 8.0, Some(13.0), 13.0);

        let telemetry = collector.finish_telemetry(10.0, &roster, 20.0, true, &presence);
        let seed = telemetry[0]
            .samples
            .iter()
            .find(|sample| sample.source == "domain_rule_initial_full_health")
            .expect("opening presence permits a t=0 seed");

        assert_eq!(seed.valid_until_t_s, Some(3.0));
        assert!(telemetry[0].samples.iter().any(|sample| {
            sample.t_s == 5.0 && sample.hp == Some(60_000.0) && sample.valid_until_t_s == Some(5.0)
        }));
    }
}

#[cfg(test)]
mod score_target_tests {
    use super::*;

    #[test]
    fn battle_logic_team_win_score_reads_packet_field() {
        let missions: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("teamWinScore", ArgValue::Int64(1000))]);
        let state: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("missions", ArgValue::FixedDict(missions))]);
        let props: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("state", ArgValue::FixedDict(state))]);

        assert_eq!(battle_logic_team_win_score(&props), Some(1000));
    }

    #[test]
    fn battle_logic_team_win_score_never_falls_back_to_a_default() {
        let missions: HashMap<&str, ArgValue<'_>> = HashMap::new();
        let state: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("missions", ArgValue::FixedDict(missions))]);
        let missing_field: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("state", ArgValue::FixedDict(state))]);
        assert_eq!(battle_logic_team_win_score(&missing_field), None);

        let empty: HashMap<&str, ArgValue<'_>> = HashMap::new();
        assert_eq!(battle_logic_team_win_score(&empty), None);

        // 类型不符（非整数）同样算未读到，绝不用上游的 1000 兜底冒充真值。
        let missions: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("teamWinScore", ArgValue::String(b"1000"))]);
        let state: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("missions", ArgValue::FixedDict(missions))]);
        let wrong_type: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("state", ArgValue::FixedDict(state))]);
        assert_eq!(battle_logic_team_win_score(&wrong_type), None);
    }

    #[test]
    fn battle_logic_team_win_score_accepts_nullable_dict() {
        let missions: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("teamWinScore", ArgValue::Int32(750))]);
        let state: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("missions", ArgValue::NullableFixedDict(Some(missions)))]);
        let props: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("state", ArgValue::NullableFixedDict(Some(state)))]);

        assert_eq!(battle_logic_team_win_score(&props), Some(750));
    }

    fn battle_logic_props(team_win_score: i64) -> HashMap<&'static str, ArgValue<'static>> {
        let missions: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("teamWinScore", ArgValue::Int64(team_win_score))]);
        let state: HashMap<&str, ArgValue<'_>> =
            HashMap::from([("missions", ArgValue::FixedDict(missions))]);
        HashMap::from([("state", ArgValue::FixedDict(state))])
    }

    #[test]
    fn zero_clock_battle_logic_initialization_is_collected_before_the_clock_guard() {
        // 15.9 Maine 实测：BattleLogic 的 EntityCreate 时钟为 0，必须提前采集。
        assert!(initializes_before_clock_guard(0.0, "BattleLogic"));
        assert!(initializes_before_clock_guard(f64::NAN, "BattleLogic"));
        // 正时钟的 BattleLogic 走正常路径，不依赖提前采集。
        assert!(!initializes_before_clock_guard(12.5, "BattleLogic"));
        // 其它实体的 0 秒包不得被采集。
        assert!(!initializes_before_clock_guard(0.0, "Vehicle"));
        assert!(!initializes_before_clock_guard(0.0, "SmokeScreen"));
        // 0 秒仍不是合法时间轴样本：提前采集只影响目标分，不把 0 秒加进时序。
        assert!(!valid_clock(0.0));

        let mut collector = PacketCollector::default();
        assert_eq!(collector.score_target, None);
        collector.note_score_target(&battle_logic_props(1000));
        assert_eq!(collector.score_target, Some(1000));
        // 首见即定：后续同字段（哪怕数值不同）不覆盖量程。
        collector.note_score_target(&battle_logic_props(750));
        assert_eq!(collector.score_target, Some(1000));
    }

    #[test]
    fn battle_logic_team_scores_reads_array_indices_and_skips_missing_values() {
        let team0: HashMap<&str, ArgValue<'static>> =
            HashMap::from([("score", ArgValue::Int64(150))]);
        let team1: HashMap<&str, ArgValue<'static>> =
            HashMap::from([("score", ArgValue::Int32(150))]);
        let missing: HashMap<&str, ArgValue<'static>> = HashMap::new();
        let wrong: HashMap<&str, ArgValue<'static>> =
            HashMap::from([("score", ArgValue::String(b"150"))]);
        let missions: HashMap<&str, ArgValue<'static>> = HashMap::from([(
            "teamsScore",
            ArgValue::Array(vec![
                ArgValue::FixedDict(team0),
                ArgValue::NullableFixedDict(Some(team1)),
                ArgValue::FixedDict(missing),
                ArgValue::FixedDict(wrong),
            ]),
        )]);
        let state: HashMap<&str, ArgValue<'static>> =
            HashMap::from([("missions", ArgValue::FixedDict(missions))]);
        let props: HashMap<&str, ArgValue<'static>> =
            HashMap::from([("state", ArgValue::FixedDict(state))]);

        let scores = battle_logic_team_scores(&props);
        assert_eq!(scores.get(&0), Some(&150));
        assert_eq!(scores.get(&1), Some(&150));
        assert_eq!(scores.len(), 2, "缺失或类型不符的条目不得补 0");
    }

    fn roster_entry_for_score_tests() -> RosterEntry {
        RosterEntry {
            object_id: "ship:7".to_string(),
            display_name: None,
            ship_name: None,
            ship_name_fallback: None,
            ship_name_source: "test".to_string(),
            ship_asset_key: None,
            ship_tier: None,
            is_supership: None,
            ship_class: None,
            team_id: Some(0),
            relation: TeamRelation::Friendly,
            is_self: true,
            is_bot: false,
        }
    }

    #[test]
    fn opening_score_becomes_a_t_zero_sample() {
        let mut collector = PacketCollector::default();
        collector.score_values.insert(
            0,
            vec![ScoreSample {
                t_s: 37.95209,
                value: 154,
                source: TEAM_SCORE_SOURCE.to_string(),
                receipt: None,
            }],
        );
        collector.opening_scores.insert(
            0,
            OpeningScoreSeed {
                value: 150,
                receipt: PacketReceipt {
                    t_s: 0.0,
                    record_index: 1,
                    sub_index: 0,
                    sub_index_unverified: false,
                },
            },
        );

        let tracks = collector.finish_scores(
            29.38186264038086,
            Some(0),
            &[roster_entry_for_score_tests()],
            1000.0,
        );
        assert_eq!(tracks.len(), 1);
        assert!(tracks[0].opening.is_some());
        let samples = &tracks[0].samples;
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].t_s, 0.0);
        assert_eq!(samples[0].value, 150);
        assert!(samples[0].source.starts_with("opening:"));
        assert_eq!(samples[1].t_s, 37.95209 - 29.38186264038086);
        assert_eq!(samples[1].value, 154);
        assert!(!samples[1].source.starts_with("opening:"));
    }

    #[test]
    fn opening_score_keeps_the_first_positive_sample_with_equal_value() {
        let mut collector = PacketCollector::default();
        collector.score_values.insert(
            0,
            vec![
                ScoreSample {
                    t_s: 29.5,
                    value: 150,
                    source: TEAM_SCORE_SOURCE.to_string(),
                    receipt: None,
                },
                ScoreSample {
                    t_s: 37.95209,
                    value: 154,
                    source: TEAM_SCORE_SOURCE.to_string(),
                    receipt: None,
                },
            ],
        );
        collector.opening_scores.insert(
            0,
            OpeningScoreSeed {
                value: 150,
                receipt: PacketReceipt {
                    t_s: 0.0,
                    record_index: 1,
                    sub_index: 0,
                    sub_index_unverified: false,
                },
            },
        );

        let tracks = collector.finish_scores(
            29.38186264038086,
            Some(0),
            &[roster_entry_for_score_tests()],
            1000.0,
        );
        let samples = &tracks[0].samples;
        // 开局证据独立成条；首条正时钟样本的同值记录必须保留真实时刻，不被改写。
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].t_s, 0.0);
        assert_eq!(samples[0].value, 150);
        assert!(samples[0].source.starts_with("opening:"));
        assert_eq!(samples[1].t_s, 29.5 - 29.38186264038086);
        assert_eq!(samples[1].value, 150);
        assert!(!samples[1].source.starts_with("opening:"));
        assert_eq!(samples[2].value, 154);
    }

    #[test]
    fn opening_only_team_still_gets_a_track() {
        let mut collector = PacketCollector::default();
        collector.opening_scores.insert(
            1,
            OpeningScoreSeed {
                value: 150,
                receipt: PacketReceipt {
                    t_s: 0.0,
                    record_index: 1,
                    sub_index: 1,
                    sub_index_unverified: false,
                },
            },
        );
        let tracks = collector.finish_scores(
            29.38186264038086,
            Some(0),
            &[roster_entry_for_score_tests()],
            1000.0,
        );
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].team_index, 1);
        assert_eq!(tracks[0].samples.len(), 1);
        assert_eq!(tracks[0].samples[0].t_s, 0.0);
        assert_eq!(tracks[0].samples[0].value, 150);
        assert!(tracks[0].opening.is_some());
    }

    #[test]
    fn positive_score_sample_receipt_is_rebased_with_time() {
        // 非零 base_clock：语义时刻与采集回执必须统一减 base_clock，不能只测合成 DTO。
        let base_clock = 29.381_862_640_380_86_f64;
        let mut collector = PacketCollector::default();
        collector.score_values.insert(
            0,
            vec![ScoreSample {
                t_s: 37.95209,
                value: 154,
                source: TEAM_SCORE_SOURCE.to_string(),
                receipt: Some(PacketReceipt {
                    t_s: 37.95209,
                    record_index: 401,
                    sub_index: 2,
                    sub_index_unverified: false,
                }),
            }],
        );

        let tracks = collector.finish_scores(
            base_clock,
            Some(0),
            &[roster_entry_for_score_tests()],
            1000.0,
        );
        let sample = &tracks[0].samples[0];
        let expected_t_s = 37.95209 - base_clock;
        assert_eq!(sample.t_s, expected_t_s);
        let receipt = sample.receipt.expect("正时间样本必须保留采集回执");
        assert_eq!(receipt.t_s, sample.t_s, "t 与 receipt 必须同一时间基准");
        assert_eq!(receipt.record_index, 401);
        assert_eq!(receipt.sub_index, 2);

        // 延迟采到：回执可以晚于语义时刻，但两者都必须按同一 base_clock 归一，不能
        // 把采集时刻补平成语义时刻。
        collector.score_values.insert(
            1,
            vec![ScoreSample {
                t_s: 30.0,
                value: 150,
                source: TEAM_SCORE_SOURCE.to_string(),
                receipt: Some(PacketReceipt {
                    t_s: 40.0,
                    record_index: 402,
                    sub_index: 0,
                    sub_index_unverified: false,
                }),
            }],
        );
        let tracks = collector.finish_scores(
            base_clock,
            Some(0),
            &[roster_entry_for_score_tests()],
            1000.0,
        );
        let late = tracks
            .iter()
            .find(|track| track.team_index == 1)
            .and_then(|track| track.samples.first())
            .expect("延迟采集样本保留");
        assert_eq!(late.t_s, 30.0 - base_clock);
        assert_eq!(
            late.receipt.expect("回执").t_s,
            40.0 - base_clock,
            "采集时刻不得被语义时刻覆盖"
        );
    }
}

#[cfg(test)]
mod d20_field_tests {
    use super::*;

    #[test]
    fn roster_tier_and_supership_follow_gameparams_fields() {
        assert_eq!(ship_tier_from_level(11), Some(11));
        assert_eq!(ship_tier_from_level(10), Some(10));
        assert_eq!(ship_tier_from_level(0), None);
        assert_eq!(supership_flag_from_group("superShip"), Some(true));
        assert_eq!(supership_flag_from_group("SUPERSHIP"), Some(true));
        assert_eq!(supership_flag_from_group("premium"), Some(false));
        assert_eq!(supership_flag_from_group(""), None);
        assert_eq!(supership_flag_from_group("  "), None);
    }

    #[test]
    fn map_display_name_key_uses_the_uppercase_basename() {
        assert_eq!(
            map_display_name_translation_key("spaces/50_Gold_harbor").as_deref(),
            Some("IDS_SPACES/50_GOLD_HARBOR")
        );
        assert_eq!(
            map_display_name_translation_key(r"spaces\42_Neighbors").as_deref(),
            Some("IDS_SPACES/42_NEIGHBORS")
        );
        assert_eq!(
            map_display_name_translation_key("50_Gold_harbor").as_deref(),
            Some("IDS_SPACES/50_GOLD_HARBOR")
        );
        assert_eq!(map_display_name_translation_key("spaces/").as_deref(), None);
        assert_eq!(map_display_name_translation_key("").as_deref(), None);
    }

    #[test]
    fn opening_burning_flags_only_record_present_fields_and_keep_the_first_value() {
        let mut collector = PacketCollector::default();
        collector.note_opening_burning_flags(806835, None);
        assert!(collector.opening_burn_flags.is_empty());

        collector.note_opening_burning_flags(806835, Some(0));
        collector.note_opening_burning_flags(806835, Some(10));
        assert_eq!(collector.opening_burn_flags.get(&806835), Some(&0));
    }

    #[test]
    fn opening_burn_validity_hands_over_to_the_first_update_and_stops_at_the_window() {
        let base = 29.381_862_640_380_86;
        // 本舰实测：窗口延伸到录像末，但 1053.8448 有真实更新 → 交棒给该更新。
        assert!(
            (opening_burn_valid_until(2000.0, Some(1053.8448), base, 1033.9085) - 1024.4629).abs()
                < 1e-3
        );
        // 窗口早于更新结束（AOI 缺口）→ 只延续到窗口末尾，不跨越缺口。
        assert!(
            (opening_burn_valid_until(800.0, Some(1053.8448), base, 1033.9085) - (800.0 - base))
                .abs()
                < 1e-9
        );
        // 没有真实更新 → 延续到窗口末尾；窗口末尾超过录像末尾则钳制到录像末尾。
        assert_eq!(
            opening_burn_valid_until(5000.0, None, base, 1033.9085),
            1033.9085
        );
        // 窗口在战斗开始前关闭（开局后即失观测）→ 有效期为 0，不伪造后续状态。
        assert_eq!(opening_burn_valid_until(20.0, None, base, 1033.9085), 0.0);
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn scan_progress_reports_real_byte_growth_and_reaches_total_at_end() {
        // 起点不报 0%，只有真实消耗字节后才前进。
        assert_eq!(scan_progress_step(1000, 1000, 0), None);
        assert_eq!(scan_progress_step(1000, 990, 0), Some((1, 10, 1000)));
        assert_eq!(scan_progress_step(1000, 500, 0), Some((50, 500, 1000)));
        // 未读完前最多 99%，不得提前伪造 100%。
        assert_eq!(scan_progress_step(1000, 1, 0), Some((99, 999, 1000)));
        // 剩余字节归零才到 100%，current 等于 total。
        assert_eq!(scan_progress_step(1000, 0, 99), Some((100, 1000, 1000)));
    }

    #[test]
    fn scan_progress_rejects_zero_total_and_non_monotonic_updates() {
        // 零包数据：不除零、不造进度。
        assert_eq!(scan_progress_step(0, 0, 0), None);
        // 异常剩余大于总量：饱和到 0，不 panic、不造进度。
        assert_eq!(scan_progress_step(1000, 1001, 0), None);
        // 与已报百分比相同或更低：不重复、不倒退。
        assert_eq!(scan_progress_step(1000, 900, 10), None);
        assert_eq!(scan_progress_step(1000, 900, 9), Some((10, 100, 1000)));
        // 已到 100 后不再重复。
        assert_eq!(scan_progress_step(1000, 0, 100), None);
    }

    #[test]
    fn scan_progress_stays_throttled_to_one_percent_steps() {
        // 小分母也按真实字节推进，不跳成 100%；每 1% 至多一次。
        assert_eq!(scan_progress_step(3, 2, 0), Some((33, 1, 3)));
        assert_eq!(scan_progress_step(3, 1, 33), Some((66, 2, 3)));
        assert_eq!(scan_progress_step(3, 0, 66), Some((100, 3, 3)));
        assert_eq!(scan_progress_step(3, 0, 100), None);
    }

    #[test]
    fn progress_event_keeps_the_existing_wire_contract() {
        let value = serde_json::to_value(ProgressEvent::Progress {
            stage: "scanning_packets".to_string(),
            current: 10,
            total: Some(1000),
            unit: "bytes".to_string(),
        })
        .expect("progress event serializes");
        assert_eq!(value["event"].as_str(), Some("progress"));
        assert_eq!(value["stage"].as_str(), Some("scanning_packets"));
        assert_eq!(value["current"].as_u64(), Some(10));
        assert_eq!(value["total"].as_u64(), Some(1000));
        assert_eq!(value["unit"].as_str(), Some("bytes"));
    }
}

#[cfg(test)]
mod plane_type_tests {
    use super::*;
    use wowsunpack::game_params::types::{Aircraft, Param, ParamData, Species, Unit};
    use wowsunpack::recognized::Recognized;

    fn aircraft_data(category: PlaneCategory, ammo: &str) -> ParamData {
        ParamData::Aircraft(
            Aircraft::builder()
                .category(category)
                .ammo_type(ammo.to_string())
                .build(),
        )
    }

    fn plane_param(species: Recognized<Species>, data: ParamData) -> Param {
        Param::builder()
            .id(GameParamId::from(1_u64))
            .index("plane_fixture".to_string())
            .name("plane_fixture".to_string())
            .maybe_species(Some(species))
            .nation(String::new())
            .data(data)
            .build()
    }

    #[test]
    fn plane_type_reads_effective_category_species_and_ammo() {
        let consumable = plane_param(
            Recognized::Known(Species::Fighter),
            aircraft_data(PlaneCategory::Consumable, "HE"),
        );
        assert_eq!(
            plane_type_info_from_param(&consumable),
            Some(PlaneTypeInfo {
                category: Some("consumable".to_string()),
                species: Some("Fighter".to_string()),
                ammo_type: Some("HE".to_string()),
            })
        );

        // Controllable 且弹药为空：上游 effective_category 判为消耗品。
        let empty_ammo = plane_param(
            Recognized::Known(Species::Fighter),
            aircraft_data(PlaneCategory::Controllable, ""),
        );
        assert_eq!(
            plane_type_info_from_param(&empty_ammo).and_then(|info| info.category),
            Some("consumable".to_string())
        );

        // Airship 即使标为消费类，上游也强制按可控类别处理。
        let airship = plane_param(
            Recognized::Known(Species::Airship),
            aircraft_data(PlaneCategory::Consumable, ""),
        );
        assert_eq!(
            plane_type_info_from_param(&airship).and_then(|info| info.category),
            Some("controllable".to_string())
        );
    }

    #[test]
    fn plane_type_is_absent_without_aircraft_or_known_species() {
        let not_aircraft = plane_param(
            Recognized::Known(Species::Fighter),
            ParamData::Unit(Unit::new(None)),
        );
        assert_eq!(plane_type_info_from_param(&not_aircraft), None);

        let unknown_species = plane_param(
            Recognized::Unknown("FuturePlane".to_string()),
            aircraft_data(PlaneCategory::Controllable, "HE"),
        );
        assert_eq!(plane_type_info_from_param(&unknown_species), None);
    }
}

/// D23.M4：地图专用本地化目录的取值与优先级。
///
/// 用例用最小可解析的 `.mo` 现造目录，不依赖游戏安装数据。
#[cfg(test)]
mod d23_map_localization_tests {
    use super::*;

    /// 生成最小可解析的 gettext `.mo`（小端、空 hash 表）。
    fn mo_bytes(entries: &[(&str, &str)]) -> Vec<u8> {
        let count = entries.len() as u32;
        let originals_table = 28u32;
        let translations_table = originals_table + count * 8;
        let strings_start = translations_table + count * 8;
        let mut strings: Vec<u8> = Vec::new();
        let mut originals: Vec<(u32, u32)> = Vec::new();
        let mut translations: Vec<(u32, u32)> = Vec::new();
        for (msgid, _) in entries {
            originals.push((msgid.len() as u32, strings_start + strings.len() as u32));
            strings.extend_from_slice(msgid.as_bytes());
            strings.push(0);
        }
        for (_, msgstr) in entries {
            translations.push((msgstr.len() as u32, strings_start + strings.len() as u32));
            strings.extend_from_slice(msgstr.as_bytes());
            strings.push(0);
        }
        let mut out = Vec::with_capacity(strings_start as usize + strings.len());
        out.extend_from_slice(&0x9504_12deu32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&originals_table.to_le_bytes());
        out.extend_from_slice(&translations_table.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&strings_start.to_le_bytes());
        for (length, offset) in originals.iter().chain(translations.iter()) {
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
        }
        out.extend_from_slice(&strings);
        out
    }

    fn catalog(entries: &[(&str, &str)]) -> Catalog {
        Catalog::parse(&mo_bytes(entries)[..]).expect("测试用 .mo 应可解析")
    }

    #[test]
    fn map_display_name_falls_through_to_zh_cn_when_zh_sg_has_no_entry() {
        // `zh_sg` 缺该条时由 `zh_cn` 兜底。
        let zh_sg = catalog(&[("IDS_SPACES/OTHER_MAP", "别处")]);
        let zh_cn = catalog(&[("IDS_SPACES/15_NE_NORTH", "国服词条")]);
        let catalogs = vec![("zh_sg".to_string(), zh_sg), ("zh_cn".to_string(), zh_cn)];
        assert_eq!(
            map_display_name_from_catalogs(&catalogs, "spaces/15_NE_north"),
            Some(("zh_cn".to_string(), "国服词条".to_string()))
        );
    }

    #[test]
    fn map_display_name_prefers_zh_sg_when_both_locales_hit() {
        let zh_sg = catalog(&[("IDS_SPACES/15_NE_NORTH", "北方群岛")]);
        let zh_cn = catalog(&[("IDS_SPACES/15_NE_NORTH", "国服词条")]);
        let catalogs = vec![("zh_sg".to_string(), zh_sg), ("zh_cn".to_string(), zh_cn)];
        assert_eq!(
            map_display_name_from_catalogs(&catalogs, "spaces/15_NE_north"),
            Some(("zh_sg".to_string(), "北方群岛".to_string()))
        );
    }

    #[test]
    fn map_display_name_is_absent_without_a_hit_or_a_usable_key() {
        let zh_sg = catalog(&[("IDS_SPACES/OTHER_MAP", "别处")]);
        let catalogs = vec![("zh_sg".to_string(), zh_sg)];
        assert_eq!(
            map_display_name_from_catalogs(&catalogs, "spaces/15_NE_north"),
            None
        );
        assert_eq!(
            map_display_name_from_catalogs(&[], "spaces/15_NE_north"),
            None
        );
        assert_eq!(map_display_name_from_catalogs(&catalogs, "spaces/"), None);
        assert_eq!(map_display_name_from_catalogs(&catalogs, ""), None);
    }
}

/// D22.M3：逐弹投影按 `owner + salvo_id + fired_at + shot_id` 精确关联命中记录。
#[cfg(test)]
mod d22_m3_salvo_impact_tests {
    use super::*;

    fn salvo(owner: u32, salvo_id: u32, fired_at: f32, shots: &[(u32, f64)]) -> RawShellSalvo {
        let raw_shots = shots
            .iter()
            .map(|(shot_id, duration_s)| RawShellShot {
                shot_id: *shot_id,
                origin: Position::WorldMeters { x_m: 0.0, z_m: 0.0 },
                aim: Position::WorldMeters {
                    x_m: 15_000.0,
                    z_m: 0.0,
                },
                duration_s: *duration_s,
                speed_m_s: 800.0,
                horizontal_m: 15_000.0,
            })
            .collect::<Vec<_>>();
        let max_duration = raw_shots
            .iter()
            .map(|shot| shot.duration_s)
            .fold(0.0_f64, f64::max);
        RawShellSalvo {
            owner_id: owner,
            salvo_id,
            params_id: 1,
            first_shot: shots[0].0,
            fired_at_bits: fired_at.to_bits(),
            start_clock: f64::from(fired_at),
            nominal_end_clock: f64::from(fired_at) + max_duration,
            weapon_kind: "main".to_string(),
            shot_count: raw_shots.len(),
            shots: raw_shots,
            origin: Position::WorldMeters { x_m: 0.0, z_m: 0.0 },
            aim: Position::WorldMeters {
                x_m: 15_000.0,
                z_m: 0.0,
            },
        }
    }

    fn hit(owner: u32, salvo_id: u32, fired_at: f32, shot_id: u32, clock: f64) -> RawSalvoHit {
        RawSalvoHit {
            owner_id: owner,
            salvo_id,
            fired_at_bits: fired_at.to_bits(),
            shot_id,
            clock,
            hit_type: "Known(ApShell)".to_string(),
            position: Position::WorldMeters {
                x_m: 9_600.0,
                z_m: 3_950.0,
            },
        }
    }

    fn shot_view(
        salvo: &RawShellSalvo,
        index: &BTreeMap<(u32, u32, u32, u32), RawSalvoHit>,
        shot_id: u32,
        start_t_s: f64,
    ) -> (f64, bool) {
        let shot = salvo
            .shots
            .iter()
            .find(|shot| shot.shot_id == shot_id)
            .expect("测试发存在");
        let found = index.get(&(
            salvo.owner_id,
            salvo.salvo_id,
            salvo.fired_at_bits,
            shot.shot_id,
        ));
        shot_projection_end(start_t_s, shot.duration_s, found.map(|hit| hit.clock))
    }

    #[test]
    fn only_the_exact_owner_salvo_fired_at_and_shot_match() {
        // 与真实 Maine 案例同形：同 owner、同 salvo_id、同 fired_at 的两个包。
        let first = salvo(
            806_835,
            13,
            309.302,
            &[(89, 24.75), (90, 24.77), (91, 24.94), (92, 24.75)],
        );
        let second = salvo(
            806_835,
            13,
            309.302,
            &[(93, 24.70), (94, 24.70), (95, 24.70), (96, 24.70)],
        );
        let hits = vec![
            hit(806_835, 13, 309.302, 89, 318.137),
            hit(806_835, 13, 309.302, 92, 318.137),
            hit(806_835, 13, 309.302, 94, 318.137),
            // 同 owner 但另一发射记录（不同 fired_at）。
            hit(806_835, 13, 309.017, 83, 318.424),
            // 不同 owner。
            hit(806_831, 13, 309.302, 90, 318.424),
        ];
        let index = index_salvo_hits(&hits);
        let start_t_s = f64::from(309.302_f32);

        let observed_first = [89_u32, 90, 91, 92]
            .iter()
            .filter(|shot_id| shot_view(&first, &index, **shot_id, start_t_s).1)
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(observed_first, vec![89, 92]);

        let observed_second = [93_u32, 94, 95, 96]
            .iter()
            .filter(|shot_id| shot_view(&second, &index, **shot_id, start_t_s).1)
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(observed_second, vec![94]);
    }

    #[test]
    fn duplicate_hits_for_one_shot_keep_the_latest_clock_once() {
        let record = salvo(806_835, 23, 600.0, &[(11, 24.0), (12, 24.0)]);
        let hits = vec![
            hit(806_835, 23, 600.0, 11, 610.0),
            hit(806_835, 23, 600.0, 11, 611.5),
            hit(806_835, 23, 600.0, 12, 609.0),
        ];
        let index = index_salvo_hits(&hits);
        assert_eq!(
            index
                .get(&(806_835, 23, 600.0_f32.to_bits(), 11))
                .expect("命中存在")
                .clock,
            611.5
        );
        // 逐弹结束各自独立：11 用 611.5，12 用 609.0。
        assert_eq!(shot_view(&record, &index, 11, 600.0), (611.5, true));
        assert_eq!(shot_view(&record, &index, 12, 600.0), (609.0, true));
    }

    #[test]
    fn an_unobserved_shot_keeps_its_own_nominal_end() {
        let record = salvo(806_835, 24, 700.0, &[(31, 24.90)]);
        let index = index_salvo_hits(&[
            // 同 owner 同 salvo 但 shot 不匹配（31 未命中），不能把别的发拿来用。
            hit(806_835, 24, 700.0, 32, 710.0),
        ]);
        assert_eq!(shot_view(&record, &index, 31, 700.0), (724.9, false));
    }

    #[test]
    fn invalid_observed_times_fall_back_to_the_nominal_end() {
        assert_eq!(
            shot_projection_end(700.0, 24.9, Some(f64::NAN)),
            (724.9, false)
        );
        assert_eq!(
            shot_projection_end(700.0, 24.9, Some(f64::INFINITY)),
            (724.9, false)
        );
        assert_eq!(shot_projection_end(700.0, 24.9, None), (724.9, false));
        assert_eq!(shot_projection_end(700.0, 24.9, Some(710.0)), (710.0, true));
    }

    #[test]
    fn round_end_is_the_latest_shot_and_a_nominal_remainder_keeps_nominal_reason() {
        // 两发观测在 318.137，两发未观测名义到 334.25：整轮结束仍是名义。
        let mixed = salvo_projection_end(
            334.25,
            &[318.137, 318.137, 334.25, 334.25],
            Some(318.137),
            None,
            1000.0,
        );
        assert_eq!(mixed, (334.25, "nominal_duration_elapsed"));

        // 全部观测：整轮结束取观测。
        let all_observed = salvo_projection_end(
            334.25,
            &[318.137, 318.137, 318.137, 318.137],
            Some(318.137),
            None,
            1000.0,
        );
        assert_eq!(all_observed, (318.137, "observed_shell_hit"));

        // 记录末端裁剪优先。
        assert_eq!(
            salvo_projection_end(1010.0, &[1010.0], None, None, 1000.0),
            (1000.0, "recorded_end")
        );
    }

    #[test]
    fn an_unobserved_shot_can_be_paced_by_the_ballistic_estimate() {
        // 全部未观测但每发都有 ballistic 估算：整轮结束取估算，并标估算来源。
        let estimated = salvo_projection_end(
            334.25,
            &[318.05, 318.05, 318.06, 318.05],
            None,
            Some(318.06),
            1000.0,
        );
        assert_eq!(estimated, (318.06, "estimated_ballistics"));

        // 观测与估算混合：整轮最晚来自估算时标估算。
        let mixed = salvo_projection_end(
            334.25,
            &[318.137, 318.137, 318.06, 318.06],
            Some(318.137),
            Some(318.06),
            1000.0,
        );
        assert_eq!(mixed, (318.137, "observed_shell_hit"));
    }

    #[test]
    fn a_later_salvo_keeps_its_own_projection_after_an_earlier_impact() {
        // 前一轮已在 318.137 落地，不影响下一轮自身名义终点。
        let earlier = salvo_projection_end(
            333.773,
            &[318.137, 318.137, 318.137, 318.137],
            Some(318.137),
            None,
            1000.0,
        );
        assert_eq!(earlier, (318.137, "observed_shell_hit"));
        let later = salvo_projection_end(
            334.247,
            &[334.247, 334.247, 334.247, 334.247],
            None,
            None,
            1000.0,
        );
        assert_eq!(later, (334.247, "nominal_duration_elapsed"));
    }
    #[test]
    fn observations_at_or_before_the_shot_start_are_rejected() {
        assert!(valid_observed_t_s(709.0, 700.0, 1000.0));
        assert!(!valid_observed_t_s(699.0, 700.0, 1000.0));
        assert!(!valid_observed_t_s(700.0, 700.0, 1000.0));
        assert!(!valid_observed_t_s(1001.0, 700.0, 1000.0));
        assert!(!valid_observed_t_s(f64::NAN, 700.0, 1000.0));

        // 结束时刻函数同样拒绝非正观测，回退到该发名义终点。
        assert_eq!(
            shot_projection_end(700.0, 24.9, Some(699.0)),
            (724.9, false)
        );
        assert_eq!(
            shot_projection_end(700.0, 24.9, Some(700.0)),
            (724.9, false)
        );
        assert_eq!(shot_projection_end(700.0, 24.9, Some(709.0)), (709.0, true));
    }
    #[test]
    fn ballistic_cache_key_separates_speed_buckets() {
        // 同一弹药、同一距离：不同速度必须落在不同缓存键上。
        let slow = ballistic_cache_key(42, 15_000.0, 700.0);
        let fast = ballistic_cache_key(42, 15_000.0, 762.0);
        assert_ne!(slow, fast);
        // 距离与速度同桶时复用。
        assert_eq!(
            ballistic_cache_key(42, 15_004.0, 762.04),
            ballistic_cache_key(42, 15_000.0, 762.0)
        );
        // 不同弹药不复用。
        assert_ne!(
            ballistic_cache_key(42, 15_000.0, 762.0),
            ballistic_cache_key(43, 15_000.0, 762.0)
        );
    }
}
