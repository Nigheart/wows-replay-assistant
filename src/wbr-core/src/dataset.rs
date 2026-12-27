//! 面向服务端与浏览器的稳定 JSON 合同，以及不读取未来记录的历史快照查询。

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: &str = "wbr.replay-dataset/v1";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Partial,
    Unavailable,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    BattleStartClock,
    ReplayStartClock,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordingEndReason {
    PacketStreamEnded,
    ParserTruncated,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayMetadata {
    pub map: MapMetadata,
    pub game_mode: Option<String>,
    pub game_type: Option<String>,
    pub match_group: Option<String>,
    pub scenario: Option<String>,
    pub start_time_raw: Option<String>,
    /// 回放头不含可靠时区；未验证时保持 `None`。
    pub timezone: Option<String>,
    pub timezone_source: String,
    pub client_version: String,
    /// 用户请求的翻译语言和实际命中的 catalog 目录分开记录。
    #[serde(default)]
    pub requested_locale: String,
    #[serde(default)]
    pub translation_locale: Option<String>,
    pub version: ReplayVersion,
    pub players_per_team: u32,
    pub teams_count: u32,
    pub recording_view: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MapMetadata {
    pub name: String,
    pub display_name: Option<String>,
    /// 来自对应 build 的 space.settings；未知时为 null。
    pub space_size_bw: Option<f64>,
    pub space_size_m: Option<f64>,
    pub projection: MapProjection,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MapProjection {
    pub name: String,
    pub world_origin: String,
    pub world_x_axis: String,
    pub world_z_axis: String,
    pub native_minimap_size_px: u32,
    /// UpdateMinimapVisionInfo 中的原始 11-bit 小地图坐标解码规则。
    pub minimap_codec: MinimapCodec,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MinimapCodec {
    pub name: String,
    pub raw_bits: u8,
    pub raw_min: u16,
    pub raw_max: u16,
    /// `world_bw = raw / 2047 * 5000 - 2500`。
    pub raw_to_world_extent_bw: u32,
    pub raw_to_world_offset_bw: i32,
    /// 一个 BigWorld 坐标单位换算成米的倍数。
    pub bigworld_unit_m: u32,
    /// 小地图 raw 的第二分量代表世界 Z；投影时地图 Y 轴反向。
    pub raw_axes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub build: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BattleTiming {
    pub time_unit: String,
    pub time_basis: TimeBasis,
    pub time_basis_source: String,
    pub battle_start_game_clock_s: Option<f64>,
    /// 最后一个成功解码包相对战斗起点的时间；即实际录像观测末尾。
    pub recorded_end_t_s: f64,
    /// BattleEnd 包给出的战斗结束时刻；缺失时不由录像头时限推测。
    pub battle_end_t_s: Option<f64>,
    pub battle_result_t_s: Option<f64>,
    /// 回放头 duration 是元数据时限，不等同于实际录像长度。
    pub metadata_limit_t_s: Option<f64>,
    pub recording_end_reason: RecordingEndReason,
    /// 最后成功解码包的采集批次证据。
    ///
    /// 记录终点不能只按时钟秒断言“记录已经结束”：同一前缀秒内更早的包并不包含
    /// 记录末尾。其时钟可能低于 `recorded_end_t_s`（时钟回退），因此它只证明扫描
    /// 到达该包，不冒充最大时钟。旧产物缺失该字段（`None`），消费方不得据此声称
    /// 记录已结束。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_end_receipt: Option<PacketReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TeamRelation {
    Friendly,
    Enemy,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RosterEntry {
    /// 本回放稳定、不可从此值反推出账号 ID 的对象键。
    pub object_id: String,
    pub display_name: Option<String>,
    pub ship_name: Option<String>,
    /// 原舰名无法验证时单独保留 catalog 回退名，不能伪装成原名。
    #[serde(default)]
    pub ship_name_fallback: Option<String>,
    pub ship_name_source: String,
    /// GameParams 舰船条目的 `index`（实测 Maine = `PASB111`），供资源层按已验证索引定位
    /// 舰船资源（如 `gui/ships_silhouettes/<key>.png`）。缺失为 `None`；**不从舰名、
    /// 实体 id 或数组顺序反推**，也不在此处绑定任何具体资源文件的可用性。
    #[serde(default)]
    pub ship_asset_key: Option<String>,
    /// GameParams 舰船条目的 `level`（实测 Maine = 11、Wisconsin = 10）。
    /// 仅 `level > 0` 时写入；缺失为 `None`，不按舰名或数组顺序猜测。
    #[serde(default)]
    pub ship_tier: Option<u32>,
    /// GameParams 舰船条目的 `group == "superShip"`。`None` 表示 group 缺失，
    /// 不代表普通舰；`false` 才表示 group 存在且不是超舰级。
    #[serde(default)]
    pub is_supership: Option<bool>,
    pub ship_class: Option<String>,
    pub team_id: Option<i64>,
    pub relation: TeamRelation,
    pub is_self: bool,
    pub is_bot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DataCapability {
    pub feature: String,
    pub availability: Availability,
    pub source: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChunkIndexEntry {
    pub id: String,
    /// 相对于 stage 目录的规范化路径，固定使用 `/`。
    pub file: String,
    pub start_t_s: f64,
    pub end_t_s: f64,
    pub includes_pre_battle_samples: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayManifest {
    pub schema_version: String,
    pub metadata: ReplayMetadata,
    pub timing: BattleTiming,
    pub roster: Vec<RosterEntry>,
    pub capabilities: Vec<DataCapability>,
    pub chunks: Vec<ChunkIndexEntry>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayDataset {
    pub manifest: ReplayManifest,
    pub chunk: DatasetChunk,
    /// 原始回放的私有聊天，仅作为独立文件发布给该局的访问者。
    #[serde(skip)]
    pub chat_messages: Vec<ReplayChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayChatMessage {
    pub t_s: f64,
    pub sender: String,
    pub channel: ReplayChatChannel,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReplayChatChannel {
    Global,
    Team,
    Division,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DatasetChunk {
    pub schema_version: String,
    /// 可选分析数据：v1 输入原值，或 `wbr.analysis/v2` 发布投影（内嵌 v1 `input`）。
    /// 未知或损坏的分析独立校验，不阻断原播放合同；消费方按 `schema_version` 分派。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_analysis"
    )]
    pub analysis: Option<crate::analysis::AnalysisPayload>,
    pub tracks: Vec<TrackSegment>,
    pub observations: Vec<ObservationSample>,
    pub events: Vec<BattleEvent>,
    pub scores: Vec<TeamScoreTrack>,
    pub telemetry: Vec<ShipTelemetry>,
    pub state_layers: StateLayers,
    /// 本舰实时 damageStat 与勋带增量；不使用结算终态回填。
    #[serde(default)]
    pub live_stats: LiveStatistics,
    /// 来自已验证导出原型的历史弹药／飞机投影。
    #[serde(default)]
    pub combat_layers: CombatLayers,
    /// 正式结算是整局终态，历史快照不会将它作为当前状态返回。
    pub settlement: Settlement,
}

// 字段缺失与显式 null 分开保留：null 是存在但损坏的分析，由独立校验降级。
fn deserialize_analysis<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::analysis::AnalysisPayload>, D::Error> {
    serde_json::Value::deserialize(deserializer)
        .map(|value| Some(crate::analysis::AnalysisPayload(value)))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrackSource {
    WorldPosition,
    MinimapVision,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "coordinate_system", rename_all = "snake_case")]
pub enum Position {
    #[serde(rename = "world_m")]
    WorldMeters { x_m: f64, z_m: f64 },
    /// 原始小地图包中的 11-bit 无符号分量，范围 0..=2047。
    #[serde(rename = "minimap_11bit")]
    Minimap11Bit { x_raw_11bit: u16, y_raw_11bit: u16 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PositionSample {
    pub t_s: f64,
    pub position: Position,
    /// 仅在该位置来源包同时提供可靠航向时填写；单位与来源保留原样。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<HeadingSample>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeadingSource {
    PositionPacket,
    PlayerOrientation,
    MinimapUpdate,
    EntityCreate,
    WorldTransform,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeadingUnit {
    Radians,
    Degrees,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HeadingSample {
    pub source: HeadingSource,
    pub value: f64,
    pub unit: HeadingUnit,
    /// 航向真实到达的时刻；可早于承载它的开局 held position sample。
    pub observed_at_t_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrackEndReason {
    EntityLeave,
    ObservationGap,
    Death,
    RecordedEnd,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackSegment {
    pub object_id: String,
    pub source: TrackSource,
    pub start_t_s: f64,
    pub end_t_s: f64,
    pub end_reason: TrackEndReason,
    pub samples: Vec<PositionSample>,
}

/// 连续位置插值允许的最大相邻样本间隔；超过即视为观测缺口，不得连接。
///
/// 与 producer 切段阈值（`parser.rs` 的 `POSITION_FRESH_SECONDS`）保持一致，
/// 并随数据导出，避免消费方自行猜测阈值。
pub const POSITION_INTERPOLATION_MAX_GAP_S: f64 = 2.0;

/// 某个对象在请求时刻的位置取值状态。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PositionState {
    /// 恰好落在世界坐标样本上。
    Observed,
    /// 恰好落在小地图量化坐标样本上。
    MinimapVisible,
    /// 由同一连续观测段的相邻世界坐标样本线性插值得到。
    Interpolated,
    /// 段已结束、样本落后于请求时刻或落在缺口内，返回最后一次已知位置。
    LastKnown,
    /// 该时刻已确认沉没。
    Dead,
    /// 从未被观测到。
    NeverObserved,
    /// 观测状态不可得。
    Unknown,
}

/// 请求时刻的单一对象位置视图；插值只在同一连续段内发生。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PositionSnapshot {
    pub object_id: String,
    pub state: PositionState,
    #[serde(default)]
    pub position: Option<Position>,
    /// 坐标系标识（`world_m` / `minimap_11bit`），与 `Position` 的 tag 一致。
    #[serde(default)]
    pub source: Option<String>,
    /// 该取值依据的最后一次真实观测时刻；插值时为左侧样本时刻。
    #[serde(default)]
    pub last_observed_t_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<HeadingSample>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservationStatus {
    Observed,
    LastKnown,
    NeverObserved,
    Dead,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ObservationSample {
    pub object_id: String,
    pub t_s: f64,
    pub source: TrackSource,
    pub status: ObservationStatus,
    pub last_observed_t_s: Option<f64>,
    pub position: Option<Position>,
    pub reason: Option<String>,
}

/// 采集回执：这条记录由哪个包、包内第几个子事件采集到。
///
/// `t_s` 是采集包时钟相对战斗起点的时间；它与记录自身的语义时刻可能不同
/// （消耗品激活、首次观测、击沉记录）。可见性是**双条件**，见 [`Self::within`]。
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct PacketReceipt {
    pub t_s: f64,
    pub record_index: u64,
    pub sub_index: u32,
    /// 旧产物缺 `sub_index` 字段时按 0 读入并置位；显式写出 0 的新产物不置位。
    ///
    /// 该标记只说明“同包子序未核实”，不改变身份与可见性判定：身份由 DTO 数组
    /// 引用承担，包序只由 `(t_s, record_index)` 承担。
    #[serde(skip_serializing_if = "is_false")]
    pub sub_index_unverified: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl<'de> Deserialize<'de> for PacketReceipt {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            t_s: f64,
            record_index: u64,
            /// 缺失（旧产物）与显式 0 必须分开，否则无法标 `sub_index_unverified`。
            #[serde(default)]
            sub_index: Option<u32>,
            #[serde(default)]
            sub_index_unverified: bool,
        }
        let raw = Raw::deserialize(deserializer)?;
        let missing = raw.sub_index.is_none();
        Ok(Self {
            t_s: raw.t_s,
            record_index: raw.record_index,
            sub_index: raw.sub_index.unwrap_or(0),
            sub_index_unverified: missing || raw.sub_index_unverified,
        })
    }
}

impl PacketReceipt {
    /// 以战斗起点为基准重定时间；`t_s` 可为负（战斗开始前的 0 时钟包）。
    pub fn rebased(self, base_clock: f64) -> Self {
        Self {
            t_s: self.t_s - base_clock,
            ..self
        }
    }

    /// 采集批次是否不晚于给定前缀：包时钟与包号**同时**不晚于前缀。
    ///
    /// 两个条件都必须满足。只看时钟会把 `Batch(t=20, record=5)` 当作能接受
    /// `receipt(t=10, record=100)`；解析期包时钟可能回退，包号与时钟各自单调但
    /// 不互相蕴含。`SnapshotAt` 的前缀包号是 [`crate::analysis::MAX_RECORD_INDEX`]，
    /// 因此只限制收到时间。
    pub fn within(self, prefix_t_s: f64, prefix_record_index: u64) -> bool {
        self.t_s <= prefix_t_s && self.record_index <= prefix_record_index
    }
}

/// 开局分数证据：`t_s` 是战斗起点的可见时刻，`receipt` 是真实开局包。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpeningScore {
    pub t_s: f64,
    pub value: i64,
    pub source: String,
    pub receipt: PacketReceipt,
}

/// 消耗品结束时间的语义范围。`final` 表示整局终态，只能用于整局视图与导出，
/// 不得作为当前时刻查询依据。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EndScope {
    #[default]
    Final,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ZoneIdentityState {
    Verified,
    #[default]
    Unverified,
    Conflicted,
}

/// 一条 `InteractiveZone` 创建证据：实体、包内 `controlPoint.index` 与采集回执。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneCreateEvidence {
    pub entity_id: u32,
    pub index: usize,
    pub receipt: PacketReceipt,
}

/// 区域身份证据的整局聚合。前缀查询必须按可见回执重新投影，不能直接使用聚合结果，
/// 否则未来创建的实体与未来冲突会污染过去。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneIdentityEvidence {
    pub index: usize,
    pub entity_ids: Vec<u32>,
    pub mapping_version: String,
    pub source: String,
    pub state: ZoneIdentityState,
    pub evidence: Vec<ZoneCreateEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BattleEvent {
    pub event_id: String,
    pub t_s: f64,
    pub stable_order: u64,
    /// 合同事件名使用 snake_case；未知上游事件以 `other:<name>` 保留。
    pub kind: String,
    pub actor_object_id: Option<String>,
    pub target_object_id: Option<String>,
    pub related_object_ids: Vec<String>,
    pub position: Option<Position>,
    pub cause: Option<String>,
    pub detail: Option<String>,
    pub source: String,
    pub quality: String,
    /// 采集回执；旧产物缺失，消费方不得用 `stable_order` 反推。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<PacketReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamScoreTrack {
    pub team_index: usize,
    pub team_id: Option<i64>,
    pub relation: TeamRelation,
    pub mapping_source: String,
    pub source: String,
    /// 该队取胜所需分数的**包内真值**（`BattleLogic.state.missions.teamWinScore`）。
    ///
    /// 上游 `ScoringRules` 在该字段缺失时静默兜底 1000，因此本项目不读它：只有真正
    /// 从回放包里读到 `teamWinScore` 时才填值，未读到保持 `None`（不伪装成 1000）。
    #[serde(default)]
    pub team_win_score: Option<i64>,
    /// 真值来源标注；`None` 表示未读到真值。
    #[serde(default)]
    pub team_win_score_source: Option<String>,
    pub samples: Vec<ScoreSample>,
    /// 开局分数证据；与 `samples` 里 `t_s=0` 的独立样本成对出现。
    /// 无开局记录时为 `None`，不得用首条正时钟样本冒充。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening: Option<OpeningScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScoreSample {
    pub t_s: f64,
    pub value: i64,
    pub source: String,
    /// 采集回执；旧产物缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<PacketReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShipTelemetry {
    pub object_id: String,
    pub health_availability: Availability,
    pub speed_availability: Availability,
    pub max_health_source: Option<String>,
    pub source: String,
    pub samples: Vec<TelemetrySample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TelemetrySample {
    pub t_s: f64,
    /// None 表示此包没有该属性；Some(0) 是真实零值。
    pub hp: Option<f64>,
    pub max_hp: Option<f64>,
    /// serverSpeedRaw 原始相对量，不换算为节。
    pub speed_raw: Option<u32>,
    pub position: Option<Position>,
    pub source: String,
    /// 动态属性只在同一 AOI presence window 内延续；过此时刻后应视为未知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until_t_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveStatistics {
    pub self_enemy_damage: StateLayer<LiveDamageSample>,
    pub self_ribbons: StateLayer<LiveRibbonIncrement>,
}

impl Default for LiveStatistics {
    fn default() -> Self {
        fn unavailable<T>() -> StateLayer<T> {
            StateLayer {
                availability: Availability::Unknown,
                source: None,
                reason: Some("未记录到本舰的实时伤害统计；不使用结算数据补齐。".to_string()),
                samples: Vec::new(),
            }
        }
        Self {
            self_enemy_damage: unavailable(),
            self_ribbons: unavailable(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveDamageSample {
    pub object_id: String,
    pub t_s: f64,
    /// receiveDamageStat 中当前各 (weapon, category=Enemy) 累积值之和。
    pub enemy_total: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveRibbonIncrement {
    pub object_id: String,
    pub t_s: f64,
    /// 上游 Ribbon 的稳定 key；未知值使用 `unknown:<id>`。
    pub ribbon_key: String,
    /// 上游事件已是本次增量，不再做二次差分。
    pub count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LiveStatisticsSnapshot {
    pub self_object_id: Option<String>,
    pub self_enemy_damage_availability: Availability,
    pub self_enemy_damage: Option<ObservedValue<f64>>,
    pub self_ribbons_availability: Availability,
    pub self_ribbons: Vec<LiveRibbonTotal>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveRibbonTotal {
    pub ribbon_key: String,
    pub count: u64,
    pub observed_at_t_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BurningFlagsSample {
    pub object_id: String,
    pub t_s: f64,
    pub raw_flags: u16,
    pub fire_sections: u8,
    pub flood_sections: u8,
    pub acid: bool,
    pub wildfire: bool,
    /// 同一连续 EntityCreate..EntityLeave/silence 窗口的最后可信时刻。
    pub valid_until_t_s: f64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StateLayer<T> {
    pub availability: Availability,
    pub source: Option<String>,
    pub reason: Option<String>,
    pub samples: Vec<T>,
}

impl<T> Default for StateLayer<T> {
    fn default() -> Self {
        Self {
            availability: Availability::Unknown,
            source: None,
            reason: None,
            samples: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StateLayers {
    pub smoke: StateLayer<SmokeObservation>,
    pub radar: StateLayer<RadarActivation>,
    /// 所有实际收到的消耗品激活；radar 是其中带范围元数据的专用视图。
    #[serde(default)]
    pub consumables: StateLayer<ConsumableActivation>,
    /// 动态占领区基于 InteractiveZone 几何与 BattleLogic 状态。
    #[serde(default)]
    pub capture_zones: StateLayer<CaptureZone>,
    pub visibility: StateLayer<VisibilitySample>,
    #[serde(default)]
    pub burning_flags: StateLayer<BurningFlagsSample>,
}

impl Default for StateLayers {
    fn default() -> Self {
        fn unavailable<T>() -> StateLayer<T> {
            StateLayer {
                availability: Availability::Unknown,
                source: None,
                reason: Some("当前版本暂不支持可靠显示此项数据。".to_string()),
                samples: Vec::new(),
            }
        }
        Self {
            smoke: unavailable(),
            radar: unavailable(),
            consumables: unavailable(),
            capture_zones: unavailable(),
            visibility: unavailable(),
            burning_flags: unavailable(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SmokeObservation {
    pub smoke_id: String,
    pub observed_start_t_s: f64,
    pub observed_end_t_s: Option<f64>,
    pub end_reason: Option<String>,
    pub radius_m: Option<f64>,
    pub radius_observed_t_s: Option<f64>,
    pub center_samples: Vec<PositionSample>,
    pub geometry_samples: Vec<SmokeGeometrySample>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SmokeGeometrySample {
    pub t_s: f64,
    /// 一个状态快照中的全部烟幕点；点的数组顺序不代表点间连线。
    pub points: Vec<Position>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RadarActivation {
    pub object_id: String,
    /// `radar` 或 `hydroacoustic_search`；其余消耗品不进入此层。
    pub kind: String,
    pub start_t_s: f64,
    /// 按激活包 duration 推出的名义结束时间，不证明范围实际仍生效。
    pub nominal_end_t_s: f64,
    /// 只有观察到提前结束/延长事件时才填；首期保持 None。
    pub effective_end_t_s: Option<f64>,
    /// `ship_destroyed`、`recorded_end` 或 `nominal_duration_elapsed`。
    pub end_reason: Option<String>,
    pub range_m: Option<f64>,
    pub range_source: Option<String>,
    pub source: String,
    pub observation_scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConsumableActivation {
    pub object_id: String,
    /// 上游 `Consumable` 变体名；未知变体原样保留为 Unknown(...).
    pub kind: String,
    pub start_t_s: f64,
    pub nominal_end_t_s: f64,
    #[serde(default)]
    pub effective_end_t_s: Option<f64>,
    #[serde(default)]
    pub end_reason: Option<String>,
    /// 结束时间的语义范围；整局终态只能用于整局视图，不得作为当前时刻依据。
    #[serde(default)]
    pub end_scope: EndScope,
    /// 采集回执（首次观测到该次激活的包）；旧产物缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<PacketReceipt>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CaptureZone {
    pub object_id: String,
    /// 包内 `componentsState.controlPoint.index`；**不是**快照数组下标。
    #[serde(default)]
    pub index: Option<usize>,
    /// 由 `index` 派生的字母标签（`'A' + index`，上游五处实现一致）。
    /// 仅普通控制点（`Known(Control)`）且 `index <= 25` 时给出；基地类、未知类型或
    /// 越界一律 `None`，不按数组顺序臆配。
    #[serde(default)]
    pub label: Option<String>,
    pub center: Position,
    pub radius_m: f64,
    pub control_point_type: Option<String>,
    pub samples: Vec<CaptureZoneStateSample>,
    pub source: String,
    /// 区域身份证据；旧产物无该字段，消费方标 `identity_unverified`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ZoneIdentityEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CaptureZoneStateSample {
    pub t_s: f64,
    pub team_id: Option<i64>,
    pub invader_team_id: Option<i64>,
    pub capture_progress_fraction: f64,
    pub capture_time_remaining_s: f64,
    pub has_invaders: bool,
    pub both_inside: bool,
    pub is_enabled: bool,
    /// 采集回执；旧产物缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<PacketReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CombatLayers {
    #[serde(default)]
    pub shell_salvos: StateLayer<ShellSalvo>,
    #[serde(default)]
    pub torpedoes: StateLayer<TorpedoTrack>,
    #[serde(default)]
    pub planes: StateLayer<PlaneTrack>,
}

impl Default for CombatLayers {
    fn default() -> Self {
        fn unavailable<T>() -> StateLayer<T> {
            StateLayer {
                availability: Availability::Unknown,
                source: None,
                reason: Some("本场未记录到这一项。".to_string()),
                samples: Vec::new(),
            }
        }
        Self {
            shell_salvos: unavailable(),
            torpedoes: unavailable(),
            planes: unavailable(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShellSalvo {
    pub object_id: String,
    pub owner_object_id: String,
    pub salvo_id: u32,
    pub start_t_s: f64,
    pub nominal_end_t_s: f64,
    #[serde(default)]
    pub effective_end_t_s: Option<f64>,
    #[serde(default)]
    pub end_reason: Option<String>,
    pub weapon_kind: String,
    pub shot_count: usize,
    pub origin: Position,
    /// 只表示齐射瞄准点的俯视投影，不是弹道或命中证据。
    pub aim: Position,
    pub source: String,
    pub trajectory_kind: String,
    /// 本轮齐射的逐发投影：每发保留自身发射点、瞄准点、名义结束与已观测落弹。
    ///
    /// 旧数据集没有该字段时为空数组，消费者回退到整轮 `origin`／`aim`／
    /// `nominal_end_t_s`。逐发 `source` 说明该发的结束来自观测还是名义估算。
    #[serde(default)]
    pub shots: Vec<ShellSalvoShot>,
}

/// 单发炮弹的俯视投影证据。
///
/// 只有本发自己有命中记录时才填 `observed_impact`；没有记录的发保持名义估算，
/// 不能用同轮其他发的最晚命中时刻代替。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShellSalvoShot {
    /// 该齐射内的炮弹 id；命中记录按它与本发对应。
    pub shot_id: u32,
    /// 该发自己的炮口位置。
    pub origin: Position,
    /// 该发自己的瞄准点（俯视投影终点），不是命中证据。
    pub aim: Position,
    /// 该发自己的名义飞行结束时刻（相对时间轴起点）。
    pub nominal_end_t_s: f64,
    /// 该发命中记录给出的真实落弹；没有命中记录时缺席。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_impact: Option<ShellSalvoShotImpact>,
    /// 有源估算的落弹时刻：上游 ballistic 求解（GameParams 弹道参数 + 水平距离）
    /// 给出的游戏内飞行时长，仅在无命中记录且求解成功时填写。
    ///
    /// 这是估算，不是实测；渲染优先用 `observed_impact`，缺失时才用它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_end_t_s: Option<f64>,
    /// `shot_hit_history_owner_shot_id`、`game_params_ballistics_estimate` 或
    /// `packet_salvo_shot_nominal`。
    pub source: String,
}

/// 单发炮弹的已观测落弹。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShellSalvoShotImpact {
    pub t_s: f64,
    /// 命中包时钟减齐射发射包时钟，是该发的观测飞行时长。
    pub flight_s: f64,
    /// 命中包给出的落点（world_m）；不是弹道插值。
    pub position: Position,
    /// 命中类型原值，例如 `Known(ApShell)`；不据此判定致命弹。
    pub hit_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TorpedoTrack {
    pub object_id: String,
    pub owner_object_id: String,
    pub salvo_id: u32,
    pub start_t_s: f64,
    #[serde(default)]
    pub end_t_s: Option<f64>,
    #[serde(default)]
    pub end_reason: Option<String>,
    pub updates: Vec<TorpedoUpdate>,
    /// 由已观测 launch/update 包按上游轨迹公式推导，不是每个时刻的直接位置包。
    pub samples: Vec<PositionSample>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TorpedoUpdate {
    pub t_s: f64,
    pub origin: Position,
    pub direction_world: [f64; 3],
    pub has_maneuver: bool,
    pub has_acoustic_guidance: bool,
}

/// 飞机在 GameParams 中的真实类型；不承载资源文件名与展示映射。
///
/// 只有 `game_param_by_id` 命中、飞机条目与机型都可识别时才给出；任一项不可得
/// 时整体为 `None`，不按 params_id 或名称补默认类型。资源文件名由 web／export 决定。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaneTypeInfo {
    /// `Aircraft::effective_category`：consumable／controllable／airsupport。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// `Species::name()` 的已知值，如 `Fighter`／`Dive`／`Bomber`／`Skip`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub species: Option<String>,
    /// `Aircraft::ammo_type()` 原值；空串表示显式无弹药，不当作缺失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ammo_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaneTrack {
    pub object_id: String,
    pub owner_object_id: String,
    pub packet_receiver_object_id: Option<String>,
    pub team_id: Option<i64>,
    pub params_id: u64,
    /// 官方飞机类别图标的真实类型来源；旧数据集缺失时为 `None`，展示层回退自绘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_type: Option<PlaneTypeInfo>,
    pub active_intervals: Vec<ActivityInterval>,
    /// 每段中的直接小地图位置采样；超过 5 秒的间隙开始新段。
    pub segments: Vec<Vec<PositionSample>>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActivityInterval {
    pub start_t_s: f64,
    pub end_t_s: Option<f64>,
    #[serde(default)]
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisibilitySample {
    pub object_id: String,
    pub t_s: f64,
    pub scope: String,
    pub status: String,
    pub known_reasons: Vec<String>,
    /// 原始属性值；Some(0) 是已收到且未侦测，None 才是未收到。
    #[serde(default)]
    pub visibility_flags: Option<u32>,
    #[serde(default)]
    pub visibility_flags_observed_at_t_s: Option<f64>,
    pub unknown_bits: Option<u32>,
    pub is_invisible: Option<bool>,
    #[serde(default)]
    pub is_invisible_observed_at_t_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility_flags_valid_until_t_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_invisible_valid_until_t_s: Option<f64>,
    #[serde(default)]
    pub reason: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settlement {
    pub availability: Availability,
    pub source: String,
    pub final_result: Option<String>,
    pub final_result_source: String,
    pub winning_team_id: Option<i64>,
    pub finish_reason: Option<String>,
    pub finish_reason_source: String,
    pub players: Vec<PlayerSettlement>,
    pub self_rewards: Rewards,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerSettlement {
    pub object_id: String,
    pub damage: FieldValue<u64>,
    pub kills: FieldValue<u64>,
    pub ribbons: FieldValue<Vec<SettlementItem>>,
    pub achievements: FieldValue<Vec<SettlementItem>>,
    pub survived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettlementItem {
    pub key: String,
    pub label: String,
    pub count: u64,
    pub description: Option<String>,
    pub is_subribbon: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rewards {
    pub base_xp: FieldValue<u64>,
    pub total_xp: FieldValue<u64>,
    pub credits: FieldValue<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FieldValue<T> {
    pub availability: Availability,
    pub source: String,
    pub value: Option<T>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplaySnapshot {
    pub t_s: f64,
    pub tracks: Vec<TrackSegment>,
    /// 每个对象在 `t_s` 时刻的位置取值；世界坐标段内可插值，小地图量化坐标不插值。
    #[serde(default)]
    pub positions: Vec<PositionSnapshot>,
    pub observations: Vec<ObservationSample>,
    pub events: Vec<BattleEvent>,
    pub scores: Vec<TeamScoreSnapshot>,
    pub telemetry: Vec<ShipTelemetrySnapshot>,
    pub state_layers: StateLayerSnapshot,
    #[serde(default)]
    pub live_stats: LiveStatisticsSnapshot,
    #[serde(default)]
    pub combat_layers: CombatLayerSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamScoreSnapshot {
    pub team_index: usize,
    pub team_id: Option<i64>,
    pub relation: TeamRelation,
    pub value: Option<i64>,
    pub observed_at_t_s: Option<f64>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ObservedValue<T> {
    pub value: T,
    pub observed_at_t_s: f64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShipTelemetrySnapshot {
    pub object_id: String,
    pub hp: Option<ObservedValue<f64>>,
    pub max_hp: Option<ObservedValue<f64>>,
    pub speed_raw: Option<ObservedValue<u32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StateLayerSnapshot {
    pub smoke_availability: Availability,
    pub smoke: Vec<SmokeObservation>,
    pub radar_availability: Availability,
    pub radar: Vec<RadarActivation>,
    #[serde(default)]
    pub consumables_availability: Availability,
    #[serde(default)]
    pub consumables: Vec<ConsumableActivation>,
    #[serde(default)]
    pub capture_zones_availability: Availability,
    #[serde(default)]
    pub capture_zones: Vec<CaptureZoneSnapshot>,
    pub visibility_availability: Availability,
    pub visibility: Vec<VisibilitySample>,
    #[serde(default)]
    pub burning_flags_availability: Availability,
    #[serde(default)]
    pub burning_flags: Vec<BurningFlagsSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CaptureZoneSnapshot {
    pub object_id: String,
    /// 包内控制点索引；与 `CaptureZone::index` 同义。
    #[serde(default)]
    pub index: Option<usize>,
    /// `CaptureZone::label` 同义；`None` 表示不按字母显示。
    #[serde(default)]
    pub label: Option<String>,
    pub center: Position,
    pub radius_m: f64,
    pub control_point_type: Option<String>,
    pub state: Option<CaptureZoneStateSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CombatLayerSnapshot {
    pub shell_salvos_availability: Availability,
    pub shell_salvos: Vec<ShellSalvo>,
    pub torpedoes_availability: Availability,
    pub torpedoes: Vec<TorpedoTrack>,
    pub planes_availability: Availability,
    pub planes: Vec<PlaneTrack>,
}

impl Default for CombatLayerSnapshot {
    fn default() -> Self {
        Self {
            shell_salvos_availability: Availability::Unknown,
            shell_salvos: Vec::new(),
            torpedoes_availability: Availability::Unknown,
            torpedoes: Vec::new(),
            planes_availability: Availability::Unknown,
            planes: Vec::new(),
        }
    }
}

/// 控制点字母标签：`'A' + index`。
///
/// 上游 `minimap-renderer`、`wt-collab-egui`、`wows-replay-insights` 等五处实现统一
/// 使用该规则，字母只能由包内 `controlPoint.index` 派生（游戏数据没有名称表）。
/// 基地类控制点在上游用旗标而非字母，`index` 也不保证落在 0..=25（Atoll 样本出现
/// `index=5`），因此这里只对 `Known(Control)` 且 `index <= 25` 派生字母；其余返回
/// `None`，由消费方降级显示。禁止按快照数组顺序推断。
pub fn capture_zone_label(index: usize, control_point_type: Option<&str>) -> Option<String> {
    if index > 25 || control_point_type != Some("Known(Control)") {
        return None;
    }
    char::from_u32(u32::from(b'A') + index as u32).map(|letter| letter.to_string())
}

/// `Position` 变体对应的坐标系标识；与 `Position` 的 serde tag 保持一致。
fn position_source(position: &Position) -> &'static str {
    match position {
        Position::WorldMeters { .. } => "world_m",
        Position::Minimap11Bit { .. } => "minimap_11bit",
    }
}

/// 在单个连续观测段内为请求时刻取值。
///
/// 返回 `(位置, 状态, 左侧真实观测时刻, 降级原因)`。插值只发生在同一段内、两侧
/// 样本都是世界坐标且间隔不超过 [`POSITION_INTERPOLATION_MAX_GAP_S`] 时；小地图
/// 量化坐标一律退回左样本，绝不外推、绝不跨段补点。
fn sample_position_in_segment(
    segment: &TrackSegment,
    t_s: f64,
) -> Option<(Position, PositionState, f64, Option<String>)> {
    let left = segment
        .samples
        .iter()
        .filter(|sample| sample.t_s <= t_s)
        .max_by(|a, b| a.t_s.total_cmp(&b.t_s))?;

    if left.t_s >= t_s {
        let state = match segment.source {
            TrackSource::WorldPosition => PositionState::Observed,
            TrackSource::MinimapVision => PositionState::MinimapVisible,
        };
        return Some((left.position.clone(), state, left.t_s, None));
    }

    let right = segment
        .samples
        .iter()
        .filter(|sample| sample.t_s > t_s)
        .min_by(|a, b| a.t_s.total_cmp(&b.t_s));
    if let Some(right) = right
        && right.t_s > left.t_s
        && right.t_s - left.t_s <= POSITION_INTERPOLATION_MAX_GAP_S
        && let (
            Position::WorldMeters {
                x_m: left_x,
                z_m: left_z,
            },
            Position::WorldMeters {
                x_m: right_x,
                z_m: right_z,
            },
        ) = (&left.position, &right.position)
    {
        let ratio = (t_s - left.t_s) / (right.t_s - left.t_s);
        return Some((
            Position::WorldMeters {
                x_m: left_x + (right_x - left_x) * ratio,
                z_m: left_z + (right_z - left_z) * ratio,
            },
            PositionState::Interpolated,
            left.t_s,
            None,
        ));
    }

    // 落在样本缺口内或段已结束：只回退到最后一次真实观测位置。
    let reason = if t_s < segment.end_t_s {
        Some("observation_gap".to_string())
    } else {
        match segment.end_reason {
            TrackEndReason::EntityLeave => Some("entity_leave".to_string()),
            TrackEndReason::ObservationGap => Some("observation_gap".to_string()),
            TrackEndReason::Death => Some("ship_destroyed".to_string()),
            TrackEndReason::RecordedEnd => Some("recorded_end".to_string()),
            TrackEndReason::Unknown => None,
        }
    };
    Some((
        left.position.clone(),
        PositionState::LastKnown,
        left.t_s,
        reason,
    ))
}

fn latest_heading(segment: &TrackSegment, t_s: f64) -> Option<HeadingSample> {
    segment
        .samples
        .iter()
        .filter(|sample| sample.t_s <= t_s)
        .filter_map(|sample| sample.heading.as_ref())
        .filter(|heading| heading.observed_at_t_s <= t_s)
        .max_by(|a, b| a.observed_at_t_s.total_cmp(&b.observed_at_t_s))
        .cloned()
}

impl ReplayDataset {
    /// 重建 t 时刻的历史视图。事件和属性只读 t 及以前；`positions` 只在同一连续
    /// 观测段内按相邻世界坐标样本插值，绝不跨轨迹段、观测缺口、EntityLeave 或死亡补点。
    pub fn snapshot_at(&self, requested_t_s: f64) -> ReplaySnapshot {
        let end_t_s = self.manifest.timing.recorded_end_t_s.max(0.0);
        let t_s = if requested_t_s.is_finite() {
            requested_t_s.clamp(0.0, end_t_s)
        } else {
            0.0
        };

        let tracks = self
            .chunk
            .tracks
            .iter()
            .filter(|track| track.start_t_s <= t_s)
            .map(|track| {
                let mut clipped = track.clone();
                clipped.samples.retain(|sample| sample.t_s <= t_s);
                clipped.end_t_s = clipped.end_t_s.min(t_s);
                if track.end_t_s > t_s {
                    clipped.end_reason = TrackEndReason::Unknown;
                }
                clipped
            })
            .filter(|track| !track.samples.is_empty())
            .collect();

        let mut observations_by_key = std::collections::BTreeMap::new();
        for sample in self
            .chunk
            .observations
            .iter()
            .filter(|sample| sample.t_s <= t_s)
        {
            let key = (sample.object_id.clone(), sample.source);
            if observations_by_key
                .get(&key)
                .is_none_or(|previous: &ObservationSample| previous.t_s <= sample.t_s)
            {
                observations_by_key.insert(key, sample.clone());
            }
        }
        let observations = observations_by_key
            .into_values()
            .map(|mut sample| {
                if sample.status == ObservationStatus::Observed
                    && sample
                        .last_observed_t_s
                        .is_some_and(|observed| t_s - observed > 2.0)
                {
                    sample.status = ObservationStatus::LastKnown;
                    sample.reason = Some("minimap_observation_stale".to_string());
                }
                sample
            })
            .collect();

        let events = self
            .chunk
            .events
            .iter()
            .filter(|event| event.t_s <= t_s)
            .cloned()
            .collect();

        let scores = self
            .chunk
            .scores
            .iter()
            .map(|track| {
                let last = track
                    .samples
                    .iter()
                    .filter(|sample| sample.t_s <= t_s)
                    .max_by(|a, b| a.t_s.total_cmp(&b.t_s));
                TeamScoreSnapshot {
                    team_index: track.team_index,
                    team_id: track.team_id,
                    relation: track.relation.clone(),
                    value: last.map(|sample| sample.value),
                    observed_at_t_s: last.map(|sample| sample.t_s),
                    source: last
                        .map(|sample| sample.source.clone())
                        .unwrap_or_else(|| track.source.clone()),
                }
            })
            .collect();

        // 对象 → 已确认沉没的时刻；死亡之后的位置与状态一律不再采用。
        let dead_objects: std::collections::BTreeMap<&str, f64> = self
            .chunk
            .events
            .iter()
            .filter(|event| event.kind == "ship_destroyed" && event.t_s <= t_s)
            .filter_map(|event| {
                event
                    .target_object_id
                    .as_deref()
                    .map(|target| (target, event.t_s))
            })
            .collect();
        let telemetry = self
            .chunk
            .telemetry
            .iter()
            .map(|ship| {
                let latest = |select: fn(&TelemetrySample) -> Option<f64>,
                              requires_presence: bool| {
                    ship.samples
                        .iter()
                        .filter(|sample| sample.t_s <= t_s)
                        .filter(|sample| {
                            !requires_presence
                                || sample
                                    .valid_until_t_s
                                    .is_none_or(|valid_until| valid_until >= t_s)
                        })
                        .filter_map(|sample| select(sample).map(|value| (sample, value)))
                        .max_by(|(a, _), (b, _)| a.t_s.total_cmp(&b.t_s))
                        .map(|(sample, value)| ObservedValue {
                            value,
                            observed_at_t_s: sample.t_s,
                            source: sample.source.clone(),
                        })
                };
                let speed = if dead_objects.contains_key(ship.object_id.as_str()) {
                    None
                } else {
                    ship.samples
                        .iter()
                        .filter(|sample| sample.t_s <= t_s)
                        .filter(|sample| {
                            sample
                                .valid_until_t_s
                                .is_none_or(|valid_until| valid_until >= t_s)
                        })
                        .filter_map(|sample| sample.speed_raw.map(|value| (sample, value)))
                        .max_by(|(a, _), (b, _)| a.t_s.total_cmp(&b.t_s))
                        .map(|(sample, value)| ObservedValue {
                            value,
                            observed_at_t_s: sample.t_s,
                            source: sample.source.clone(),
                        })
                };
                ShipTelemetrySnapshot {
                    object_id: ship.object_id.clone(),
                    hp: latest(|sample| sample.hp, true),
                    // max HP is static ship metadata; a presence timeout for a dynamic HP
                    // sample must not erase the last verified maximum.
                    max_hp: latest(|sample| sample.max_hp, false),
                    speed_raw: speed,
                }
            })
            .collect();

        // 位置视图：用未裁剪的 tracks 取值，保留 t 之后的右侧样本以支持同段插值。
        let mut positions: Vec<PositionSnapshot> = Vec::new();
        {
            use std::collections::{BTreeMap, BTreeSet};

            let mut tracked: BTreeSet<&str> = BTreeSet::new();
            let mut best: BTreeMap<&str, (&TrackSegment, f64)> = BTreeMap::new();
            for track in self
                .chunk
                .tracks
                .iter()
                .filter(|track| track.start_t_s <= t_s)
            {
                tracked.insert(track.object_id.as_str());
                let Some(left_t_s) = track
                    .samples
                    .iter()
                    .filter(|sample| sample.t_s <= t_s)
                    .map(|sample| sample.t_s)
                    .max_by(f64::total_cmp)
                else {
                    continue;
                };
                let replace = match best.get(track.object_id.as_str()) {
                    None => true,
                    Some((previous_track, previous_t_s)) => {
                        left_t_s > *previous_t_s
                            || (left_t_s == *previous_t_s
                                && previous_track.source != TrackSource::WorldPosition
                                && track.source == TrackSource::WorldPosition)
                    }
                };
                if replace {
                    best.insert(track.object_id.as_str(), (track, left_t_s));
                }
            }

            let mut object_ids: BTreeSet<&str> = tracked.clone();
            object_ids.extend(
                self.manifest
                    .roster
                    .iter()
                    .map(|entry| entry.object_id.as_str()),
            );
            for object_id in object_ids {
                if let Some(&death_t_s) = dead_objects.get(object_id) {
                    // 死亡冻结：只取死亡时刻（含）之前的最后一次真实观测，
                    // 不采用死亡之后才出现的轨迹点。
                    let last = self
                        .chunk
                        .tracks
                        .iter()
                        .filter(|track| track.object_id == object_id)
                        .flat_map(|track| track.samples.iter())
                        .filter(|sample| sample.t_s <= death_t_s)
                        .max_by(|a, b| a.t_s.total_cmp(&b.t_s));
                    positions.push(PositionSnapshot {
                        object_id: object_id.to_string(),
                        state: PositionState::Dead,
                        position: last.map(|sample| sample.position.clone()),
                        source: last.map(|sample| position_source(&sample.position).to_string()),
                        last_observed_t_s: last.map(|sample| sample.t_s),
                        heading: self
                            .chunk
                            .tracks
                            .iter()
                            .filter(|track| track.object_id == object_id)
                            .flat_map(|track| track.samples.iter())
                            .filter(|sample| sample.t_s <= death_t_s)
                            .filter_map(|sample| sample.heading.as_ref())
                            .filter(|heading| heading.observed_at_t_s <= death_t_s)
                            .max_by(|a, b| a.observed_at_t_s.total_cmp(&b.observed_at_t_s))
                            .cloned(),
                        reason: Some("ship_destroyed".to_string()),
                    });
                    continue;
                }
                let Some((segment, _)) = best.get(object_id) else {
                    let reason = if tracked.contains(object_id) {
                        "no_sample_at_or_before_t"
                    } else {
                        "never_observed"
                    };
                    positions.push(PositionSnapshot {
                        object_id: object_id.to_string(),
                        state: PositionState::NeverObserved,
                        position: None,
                        source: None,
                        last_observed_t_s: None,
                        heading: None,
                        reason: Some(reason.to_string()),
                    });
                    continue;
                };
                match sample_position_in_segment(segment, t_s) {
                    Some((position, state, last_observed_t_s, reason)) => {
                        positions.push(PositionSnapshot {
                            object_id: object_id.to_string(),
                            state,
                            source: Some(position_source(&position).to_string()),
                            position: Some(position),
                            last_observed_t_s: Some(last_observed_t_s),
                            heading: latest_heading(segment, t_s),
                            reason,
                        });
                    }
                    None => positions.push(PositionSnapshot {
                        object_id: object_id.to_string(),
                        state: PositionState::NeverObserved,
                        position: None,
                        source: None,
                        last_observed_t_s: None,
                        heading: None,
                        reason: Some("no_sample_at_or_before_t".to_string()),
                    }),
                }
            }
        }

        let smoke_known_by_t = self
            .chunk
            .state_layers
            .smoke
            .samples
            .iter()
            .any(|sample| sample.observed_start_t_s <= t_s);
        let smoke = self
            .chunk
            .state_layers
            .smoke
            .samples
            .iter()
            .filter(|sample| {
                sample.observed_start_t_s <= t_s
                    && sample.observed_end_t_s.is_none_or(|end| t_s < end)
            })
            .map(|sample| {
                let mut clipped = sample.clone();
                clipped.center_samples.retain(|point| point.t_s <= t_s);
                clipped.geometry_samples.retain(|points| points.t_s <= t_s);
                if clipped
                    .radius_observed_t_s
                    .is_some_and(|observed| observed > t_s)
                {
                    clipped.radius_m = None;
                    clipped.radius_observed_t_s = None;
                }
                if clipped.observed_end_t_s.is_some_and(|end| end > t_s) {
                    clipped.observed_end_t_s = None;
                    clipped.end_reason = None;
                }
                clipped
            })
            .collect();
        let radar_known_by_t = self
            .chunk
            .state_layers
            .radar
            .samples
            .iter()
            .any(|sample| sample.start_t_s <= t_s);
        let radar = self
            .chunk
            .state_layers
            .radar
            .samples
            .iter()
            .filter(|sample| {
                sample.start_t_s <= t_s
                    && !dead_objects.contains_key(sample.object_id.as_str())
                    && t_s < sample.effective_end_t_s.unwrap_or(sample.nominal_end_t_s)
            })
            .cloned()
            .map(|mut sample| {
                if sample.effective_end_t_s.is_some_and(|end| end > t_s) {
                    sample.effective_end_t_s = None;
                    sample.end_reason = None;
                }
                sample
            })
            .collect();
        let consumables_known_by_t = self
            .chunk
            .state_layers
            .consumables
            .samples
            .iter()
            .any(|sample| sample.start_t_s <= t_s);
        let consumables = self
            .chunk
            .state_layers
            .consumables
            .samples
            .iter()
            .filter(|sample| {
                sample.start_t_s <= t_s
                    && t_s < sample.effective_end_t_s.unwrap_or(sample.nominal_end_t_s)
                    && !dead_objects.contains_key(sample.object_id.as_str())
            })
            .cloned()
            .map(|mut sample| {
                if sample.effective_end_t_s.is_some_and(|end| end > t_s) {
                    sample.effective_end_t_s = None;
                    sample.end_reason = None;
                }
                sample
            })
            .collect();
        let capture_zones_known_by_t = self
            .chunk
            .state_layers
            .capture_zones
            .samples
            .iter()
            .any(|zone| zone.samples.iter().any(|sample| sample.t_s <= t_s));
        let capture_zones = self
            .chunk
            .state_layers
            .capture_zones
            .samples
            .iter()
            .filter_map(|zone| {
                let state = zone
                    .samples
                    .iter()
                    .filter(|sample| sample.t_s <= t_s)
                    .max_by(|a, b| a.t_s.total_cmp(&b.t_s))?
                    .clone();
                Some(CaptureZoneSnapshot {
                    object_id: zone.object_id.clone(),
                    index: zone.index,
                    label: zone.label.clone().or_else(|| {
                        capture_zone_label(zone.index?, zone.control_point_type.as_deref())
                    }),
                    center: zone.center.clone(),
                    radius_m: zone.radius_m,
                    control_point_type: zone.control_point_type.clone(),
                    state: Some(state),
                })
            })
            .collect();
        let visibility_known_by_t =
            self.chunk
                .state_layers
                .visibility
                .samples
                .iter()
                .any(|sample| {
                    sample
                        .visibility_flags_observed_at_t_s
                        .is_some_and(|observed| observed <= t_s)
                        || sample
                            .is_invisible_observed_at_t_s
                            .is_some_and(|observed| observed <= t_s)
                });
        let mut visibility_by_key = std::collections::BTreeMap::new();
        for sample in self
            .chunk
            .state_layers
            .visibility
            .samples
            .iter()
            .filter(|sample| sample.t_s <= t_s)
        {
            let key = (sample.object_id.clone(), sample.scope.clone());
            if visibility_by_key
                .get(&key)
                .is_none_or(|previous: &VisibilitySample| previous.t_s <= sample.t_s)
            {
                let mut clipped = sample.clone();
                // 属性值只在真正收到之后才可见：任何观测时刻晚于 t 的 flags /
                // isInvisible 都必须退回「未收到」（None），不得泄漏未来状态。
                if clipped
                    .visibility_flags_observed_at_t_s
                    .is_none_or(|observed| observed > t_s)
                    || clipped
                        .visibility_flags_valid_until_t_s
                        .is_some_and(|valid_until| valid_until < t_s)
                {
                    clipped.visibility_flags = None;
                    clipped.visibility_flags_observed_at_t_s = None;
                    clipped.visibility_flags_valid_until_t_s = None;
                    clipped.unknown_bits = None;
                }
                if clipped
                    .is_invisible_observed_at_t_s
                    .is_none_or(|observed| observed > t_s)
                    || clipped
                        .is_invisible_valid_until_t_s
                        .is_some_and(|valid_until| valid_until < t_s)
                {
                    clipped.is_invisible = None;
                    clipped.is_invisible_observed_at_t_s = None;
                    clipped.is_invisible_valid_until_t_s = None;
                }
                if clipped.visibility_flags.is_none() {
                    clipped.status = "unknown".to_string();
                    clipped.known_reasons.clear();
                }
                visibility_by_key.insert(key, clipped);
            }
        }

        let visibility = visibility_by_key.into_values().collect();
        let burning_flags_known_by_t = self
            .chunk
            .state_layers
            .burning_flags
            .samples
            .iter()
            .any(|sample| sample.t_s <= t_s && sample.valid_until_t_s >= t_s);
        let mut burning_flags_by_object = std::collections::BTreeMap::new();
        for sample in self
            .chunk
            .state_layers
            .burning_flags
            .samples
            .iter()
            .filter(|sample| sample.t_s <= t_s && sample.valid_until_t_s >= t_s)
        {
            if burning_flags_by_object
                .get(&sample.object_id)
                .is_none_or(|previous: &&BurningFlagsSample| previous.t_s <= sample.t_s)
            {
                burning_flags_by_object.insert(sample.object_id.clone(), sample);
            }
        }
        let burning_flags = burning_flags_by_object
            .into_values()
            .cloned()
            .collect::<Vec<_>>();
        let self_object_id = self
            .manifest
            .roster
            .iter()
            .find(|entry| entry.is_self)
            .map(|entry| entry.object_id.as_str());
        let live_damage = self
            .chunk
            .live_stats
            .self_enemy_damage
            .samples
            .iter()
            .filter(|sample| sample.t_s <= t_s)
            .filter(|sample| Some(sample.object_id.as_str()) == self_object_id)
            .max_by(|a, b| a.t_s.total_cmp(&b.t_s));
        let mut live_ribbons = std::collections::BTreeMap::new();
        for sample in self
            .chunk
            .live_stats
            .self_ribbons
            .samples
            .iter()
            .filter(|sample| sample.t_s <= t_s)
            .filter(|sample| Some(sample.object_id.as_str()) == self_object_id)
        {
            let entry = live_ribbons
                .entry(sample.ribbon_key.clone())
                .or_insert((0_u64, sample.t_s));
            entry.0 = entry.0.saturating_add(sample.count);
            entry.1 = sample.t_s;
        }
        let live_stats = LiveStatisticsSnapshot {
            self_object_id: self_object_id.map(str::to_string),
            self_enemy_damage_availability: if live_damage.is_some() {
                self.chunk.live_stats.self_enemy_damage.availability.clone()
            } else {
                Availability::Unknown
            },
            self_enemy_damage: live_damage.map(|sample| ObservedValue {
                value: sample.enemy_total,
                observed_at_t_s: sample.t_s,
                source: self
                    .chunk
                    .live_stats
                    .self_enemy_damage
                    .source
                    .clone()
                    .unwrap_or_else(|| "receiveDamageStat_enemy_cumulative_totals".to_string()),
            }),
            self_ribbons_availability: if live_ribbons.is_empty() {
                Availability::Unknown
            } else {
                self.chunk.live_stats.self_ribbons.availability.clone()
            },
            self_ribbons: live_ribbons
                .into_iter()
                .map(|(ribbon_key, (count, observed_at_t_s))| LiveRibbonTotal {
                    ribbon_key,
                    count,
                    observed_at_t_s,
                })
                .collect(),
        };
        let state_layers = StateLayerSnapshot {
            smoke_availability: if smoke_known_by_t {
                self.chunk.state_layers.smoke.availability.clone()
            } else {
                Availability::Unknown
            },
            smoke,
            radar_availability: if radar_known_by_t {
                self.chunk.state_layers.radar.availability.clone()
            } else {
                Availability::Unknown
            },
            radar,
            consumables_availability: if consumables_known_by_t {
                self.chunk.state_layers.consumables.availability.clone()
            } else {
                Availability::Unknown
            },
            consumables,
            capture_zones_availability: if capture_zones_known_by_t {
                self.chunk.state_layers.capture_zones.availability.clone()
            } else {
                Availability::Unknown
            },
            capture_zones,
            visibility_availability: if visibility_known_by_t {
                self.chunk.state_layers.visibility.availability.clone()
            } else {
                Availability::Unknown
            },
            visibility,
            burning_flags_availability: if burning_flags_known_by_t {
                self.chunk.state_layers.burning_flags.availability.clone()
            } else {
                Availability::Unknown
            },
            burning_flags,
        };

        let combat_layers =
            CombatLayerSnapshot {
                shell_salvos_availability: if self
                    .chunk
                    .combat_layers
                    .shell_salvos
                    .samples
                    .iter()
                    .any(|sample| sample.start_t_s <= t_s)
                {
                    self.chunk.combat_layers.shell_salvos.availability.clone()
                } else {
                    Availability::Unknown
                },
                shell_salvos: self
                    .chunk
                    .combat_layers
                    .shell_salvos
                    .samples
                    .iter()
                    .filter(|sample| {
                        sample.start_t_s <= t_s
                            && t_s < sample.effective_end_t_s.unwrap_or(sample.nominal_end_t_s)
                    })
                    .cloned()
                    .map(|mut sample| {
                        if sample.effective_end_t_s.is_some_and(|end| end > t_s) {
                            sample.effective_end_t_s = None;
                            sample.end_reason = None;
                        }
                        sample
                    })
                    .collect(),
                torpedoes_availability: if self
                    .chunk
                    .combat_layers
                    .torpedoes
                    .samples
                    .iter()
                    .any(|sample| sample.start_t_s <= t_s)
                {
                    self.chunk.combat_layers.torpedoes.availability.clone()
                } else {
                    Availability::Unknown
                },
                torpedoes: self
                    .chunk
                    .combat_layers
                    .torpedoes
                    .samples
                    .iter()
                    .filter(|sample| {
                        sample.start_t_s <= t_s && sample.end_t_s.is_none_or(|end| t_s < end)
                    })
                    .cloned()
                    .map(|mut sample| {
                        sample.samples.retain(|point| point.t_s <= t_s);
                        // updates 带制导起点／方向，同样只能保留 t 之前的部分。
                        sample.updates.retain(|update| update.t_s <= t_s);
                        if sample.end_t_s.is_some_and(|end| end > t_s) {
                            sample.end_t_s = None;
                            sample.end_reason = None;
                        }
                        sample
                    })
                    .collect(),
                planes_availability: if self.chunk.combat_layers.planes.samples.iter().any(
                    |sample| {
                        sample
                            .active_intervals
                            .iter()
                            .any(|interval| interval.start_t_s <= t_s)
                    },
                ) {
                    self.chunk.combat_layers.planes.availability.clone()
                } else {
                    Availability::Unknown
                },
                planes: self
                    .chunk
                    .combat_layers
                    .planes
                    .samples
                    .iter()
                    .filter_map(|sample| {
                        let mut clipped = sample.clone();
                        clipped.active_intervals.retain(|interval| {
                            interval.start_t_s <= t_s
                                && interval.end_t_s.is_none_or(|end| t_s < end)
                        });
                        if clipped.active_intervals.is_empty() {
                            return None;
                        }
                        for interval in &mut clipped.active_intervals {
                            if interval.end_t_s.is_some_and(|end| end > t_s) {
                                interval.end_t_s = None;
                                interval.end_reason = None;
                            }
                        }
                        for segment in &mut clipped.segments {
                            segment.retain(|point| point.t_s <= t_s);
                        }
                        clipped.segments.retain(|segment| !segment.is_empty());
                        Some(clipped)
                    })
                    .collect(),
            };

        ReplaySnapshot {
            t_s,
            tracks,
            positions,
            observations,
            events,
            scores,
            telemetry,
            state_layers,
            live_stats,
            combat_layers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ReplayDataset {
        let position = Position::WorldMeters {
            x_m: 30.0,
            z_m: 60.0,
        };
        let state_layers = StateLayers {
            smoke: StateLayer {
                availability: Availability::Partial,
                source: Some("smoke_fixture_source".to_string()),
                reason: None,
                samples: vec![SmokeObservation {
                    smoke_id: "smoke:1".to_string(),
                    observed_start_t_s: 1.0,
                    observed_end_t_s: None,
                    end_reason: None,
                    radius_m: Some(450.0),
                    radius_observed_t_s: Some(3.0),
                    center_samples: vec![PositionSample {
                        t_s: 1.0,
                        position: position.clone(),
                        heading: None,
                    }],
                    geometry_samples: vec![SmokeGeometrySample {
                        t_s: 3.0,
                        points: vec![position.clone()],
                    }],
                    source: "fixture".to_string(),
                }],
            },
            radar: StateLayer {
                availability: Availability::Unknown,
                source: None,
                reason: None,
                samples: Vec::new(),
            },
            visibility: StateLayer {
                availability: Availability::Partial,
                source: Some("visibility_fixture_source".to_string()),
                reason: None,
                samples: vec![
                    VisibilitySample {
                        object_id: "ship:1".to_string(),
                        t_s: 1.0,
                        scope: "opposing_team_detection_reasons".to_string(),
                        status: "detected".to_string(),
                        known_reasons: vec!["BY_RLS".to_string()],
                        visibility_flags: Some(1),
                        visibility_flags_observed_at_t_s: Some(1.0),
                        visibility_flags_valid_until_t_s: None,
                        unknown_bits: Some(0),
                        is_invisible: Some(false),
                        is_invisible_observed_at_t_s: Some(1.0),
                        is_invisible_valid_until_t_s: None,
                        reason: None,
                        source: "fixture".to_string(),
                    },
                    VisibilitySample {
                        object_id: "ship:1".to_string(),
                        t_s: 3.0,
                        scope: "opposing_team_detection_reasons".to_string(),
                        status: "unknown".to_string(),
                        known_reasons: vec![],
                        visibility_flags: Some(1),
                        visibility_flags_observed_at_t_s: Some(1.0),
                        visibility_flags_valid_until_t_s: None,
                        unknown_bits: None,
                        is_invisible: Some(false),
                        is_invisible_observed_at_t_s: Some(1.0),
                        is_invisible_valid_until_t_s: None,
                        reason: Some("entity_leave_packet".to_string()),
                        source: "entity_leave_packet".to_string(),
                    },
                ],
            },
            consumables: StateLayer {
                availability: Availability::Partial,
                source: Some("consumable_fixture_source".to_string()),
                reason: None,
                samples: vec![ConsumableActivation {
                    object_id: "ship:1".to_string(),
                    kind: "DamageControl".to_string(),
                    start_t_s: 1.0,
                    nominal_end_t_s: 10.0,
                    effective_end_t_s: Some(4.0),
                    end_reason: Some("ship_destroyed".to_string()),
                    end_scope: EndScope::Final,
                    receipt: None,
                    source: "fixture".to_string(),
                }],
            },
            capture_zones: StateLayer {
                availability: Availability::Partial,
                source: Some("capture_fixture_source".to_string()),
                reason: None,
                samples: vec![CaptureZone {
                    object_id: "capture_zone:0".to_string(),
                    index: None,
                    label: None,
                    center: position.clone(),
                    radius_m: 12000.0,
                    control_point_type: Some("Domination".to_string()),
                    samples: vec![
                        CaptureZoneStateSample {
                            t_s: 1.0,
                            team_id: Some(0),
                            invader_team_id: None,
                            capture_progress_fraction: 0.0,
                            capture_time_remaining_s: 60.0,
                            has_invaders: false,
                            both_inside: false,
                            is_enabled: true,
                            receipt: None,
                        },
                        CaptureZoneStateSample {
                            t_s: 4.0,
                            team_id: Some(1),
                            invader_team_id: Some(0),
                            capture_progress_fraction: 0.25,
                            capture_time_remaining_s: 45.0,
                            has_invaders: true,
                            both_inside: false,
                            is_enabled: true,
                            receipt: None,
                        },
                    ],
                    source: "fixture".to_string(),
                    identity: None,
                }],
            },
            burning_flags: StateLayer::default(),
        };
        ReplayDataset {
            chat_messages: Vec::new(),
            manifest: ReplayManifest {
                schema_version: SCHEMA_VERSION.to_string(),
                metadata: ReplayMetadata {
                    map: MapMetadata {
                        name: "fixture".to_string(),
                        display_name: None,
                        space_size_bw: None,
                        space_size_m: None,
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
                    game_mode: None,
                    game_type: None,
                    match_group: None,
                    scenario: None,
                    start_time_raw: None,
                    timezone: None,
                    timezone_source: "fixture".to_string(),
                    client_version: "15,9,0,13357625".to_string(),
                    requested_locale: "zh".to_string(),
                    translation_locale: Some("zh_cn".to_string()),
                    version: ReplayVersion {
                        major: 15,
                        minor: 9,
                        patch: 0,
                        build: Some(13_357_625),
                    },
                    players_per_team: 1,
                    teams_count: 2,
                    recording_view: "fixture".to_string(),
                },
                timing: BattleTiming {
                    time_unit: "seconds".to_string(),
                    time_basis: TimeBasis::BattleStartClock,
                    time_basis_source: "fixture".to_string(),
                    battle_start_game_clock_s: Some(10.0),
                    recorded_end_t_s: 5.0,
                    battle_end_t_s: Some(4.0),
                    battle_result_t_s: Some(4.1),
                    metadata_limit_t_s: Some(10.0),
                    recording_end_reason: RecordingEndReason::PacketStreamEnded,
                    recorded_end_receipt: None,
                },
                roster: vec![],
                capabilities: vec![],
                chunks: vec![],
                diagnostics: vec![],
            },
            chunk: DatasetChunk {
                analysis: None,
                schema_version: SCHEMA_VERSION.to_string(),
                tracks: vec![TrackSegment {
                    object_id: "ship:1".to_string(),
                    source: TrackSource::WorldPosition,
                    start_t_s: 1.0,
                    end_t_s: 5.0,
                    end_reason: TrackEndReason::RecordedEnd,
                    samples: vec![
                        PositionSample {
                            t_s: 1.0,
                            position: position.clone(),
                            heading: None,
                        },
                        PositionSample {
                            t_s: 4.0,
                            position: Position::WorldMeters {
                                x_m: 120.0,
                                z_m: 180.0,
                            },
                            heading: None,
                        },
                    ],
                }],
                observations: vec![
                    ObservationSample {
                        object_id: "ship:1".to_string(),
                        t_s: 1.0,
                        source: TrackSource::MinimapVision,
                        status: ObservationStatus::Observed,
                        last_observed_t_s: Some(1.0),
                        position: Some(position.clone()),
                        reason: None,
                    },
                    ObservationSample {
                        object_id: "ship:1".to_string(),
                        t_s: 4.0,
                        source: TrackSource::MinimapVision,
                        status: ObservationStatus::Dead,
                        last_observed_t_s: Some(4.0),
                        position: None,
                        reason: Some("death".to_string()),
                    },
                ],
                events: vec![
                    BattleEvent {
                        event_id: "event:1".to_string(),
                        t_s: 1.0,
                        stable_order: 0,
                        kind: "fire_started".to_string(),
                        actor_object_id: Some("ship:1".to_string()),
                        target_object_id: None,
                        related_object_ids: vec![],
                        position: None,
                        cause: None,
                        detail: None,
                        source: "fixture".to_string(),
                        quality: "packet_observed".to_string(),
                        receipt: None,
                    },
                    BattleEvent {
                        event_id: "event:2".to_string(),
                        t_s: 4.0,
                        stable_order: 1,
                        kind: "ship_destroyed".to_string(),
                        actor_object_id: None,
                        target_object_id: Some("ship:1".to_string()),
                        related_object_ids: vec![],
                        position: None,
                        cause: None,
                        detail: None,
                        source: "fixture".to_string(),
                        quality: "packet_observed".to_string(),
                        receipt: None,
                    },
                ],
                scores: vec![TeamScoreTrack {
                    team_index: 0,
                    team_id: Some(0),
                    relation: TeamRelation::Friendly,
                    mapping_source: "fixture".to_string(),
                    source: "fixture".to_string(),
                    team_win_score: None,
                    team_win_score_source: None,
                    samples: vec![
                        ScoreSample {
                            t_s: 0.0,
                            value: 0,
                            source: "fixture".to_string(),
                            receipt: None,
                        },
                        ScoreSample {
                            t_s: 4.0,
                            value: 10,
                            source: "fixture".to_string(),
                            receipt: None,
                        },
                    ],
                    opening: None,
                }],
                telemetry: vec![ShipTelemetry {
                    object_id: "ship:1".to_string(),
                    health_availability: Availability::Partial,
                    speed_availability: Availability::Partial,
                    max_health_source: None,
                    source: "fixture".to_string(),
                    samples: vec![
                        TelemetrySample {
                            t_s: 1.0,
                            hp: Some(0.0),
                            max_hp: Some(100.0),
                            speed_raw: Some(0),
                            position: None,
                            source: "fixture".to_string(),
                            valid_until_t_s: None,
                        },
                        TelemetrySample {
                            t_s: 4.0,
                            hp: Some(80.0),
                            max_hp: Some(100.0),
                            speed_raw: Some(10),
                            position: None,
                            source: "fixture".to_string(),
                            valid_until_t_s: None,
                        },
                    ],
                }],
                live_stats: LiveStatistics::default(),
                state_layers,
                combat_layers: CombatLayers {
                    shell_salvos: StateLayer {
                        availability: Availability::Partial,
                        source: Some("shell_fixture_source".to_string()),
                        reason: None,
                        samples: vec![ShellSalvo {
                            object_id: "salvo:1:1:1".to_string(),
                            owner_object_id: "ship:1".to_string(),
                            salvo_id: 1,
                            start_t_s: 1.0,
                            nominal_end_t_s: 5.0,
                            effective_end_t_s: Some(5.0),
                            end_reason: Some("nominal_duration_elapsed".to_string()),
                            weapon_kind: "main".to_string(),
                            shot_count: 3,
                            origin: position.clone(),
                            aim: Position::WorldMeters {
                                x_m: 90.0,
                                z_m: 120.0,
                            },
                            source: "fixture".to_string(),
                            trajectory_kind: "aim_projection".to_string(),
                            shots: Vec::new(),
                        }],
                    },
                    torpedoes: StateLayer {
                        availability: Availability::Partial,
                        source: Some("torpedo_fixture_source".to_string()),
                        reason: None,
                        samples: vec![TorpedoTrack {
                            object_id: "torpedo:1:1:1".to_string(),
                            owner_object_id: "ship:1".to_string(),
                            salvo_id: 1,
                            start_t_s: 1.0,
                            end_t_s: Some(5.0),
                            end_reason: Some("active_disappeared".to_string()),
                            updates: vec![TorpedoUpdate {
                                t_s: 1.0,
                                origin: position.clone(),
                                direction_world: [1.0, 0.0, 0.0],
                                has_maneuver: false,
                                has_acoustic_guidance: false,
                            }],
                            samples: vec![
                                PositionSample {
                                    t_s: 1.0,
                                    position: position.clone(),
                                    heading: None,
                                },
                                PositionSample {
                                    t_s: 4.0,
                                    position: Position::WorldMeters {
                                        x_m: 90.0,
                                        z_m: 120.0,
                                    },
                                    heading: None,
                                },
                            ],
                            source: "fixture".to_string(),
                        }],
                    },
                    planes: StateLayer {
                        availability: Availability::Partial,
                        source: Some("plane_fixture_source".to_string()),
                        reason: None,
                        samples: vec![PlaneTrack {
                            object_id: "plane:1".to_string(),
                            owner_object_id: "ship:1".to_string(),
                            packet_receiver_object_id: Some("avatar:1".to_string()),
                            team_id: Some(0),
                            params_id: 1,
                            plane_type: None,
                            active_intervals: vec![ActivityInterval {
                                start_t_s: 1.0,
                                end_t_s: Some(4.0),
                                end_reason: Some("active_disappeared".to_string()),
                            }],
                            segments: vec![vec![
                                PositionSample {
                                    t_s: 1.0,
                                    position: position.clone(),
                                    heading: None,
                                },
                                PositionSample {
                                    t_s: 4.0,
                                    position: Position::WorldMeters {
                                        x_m: 90.0,
                                        z_m: 120.0,
                                    },
                                    heading: None,
                                },
                            ]],
                            source: "fixture".to_string(),
                        }],
                    },
                },
                settlement: Settlement {
                    availability: Availability::Available,
                    source: "fixture".to_string(),
                    final_result: Some("victory".to_string()),
                    final_result_source: "fixture".to_string(),
                    winning_team_id: Some(0),
                    finish_reason: None,
                    finish_reason_source: "unavailable".to_string(),
                    players: vec![],
                    self_rewards: Rewards {
                        base_xp: FieldValue {
                            availability: Availability::Available,
                            source: "fixture".to_string(),
                            value: Some(0),
                            reason: None,
                        },
                        total_xp: FieldValue {
                            availability: Availability::Unavailable,
                            source: "unavailable".to_string(),
                            value: None,
                            reason: None,
                        },
                        credits: FieldValue {
                            availability: Availability::Unavailable,
                            source: "unavailable".to_string(),
                            value: None,
                            reason: None,
                        },
                    },
                },
            },
        }
    }

    #[test]
    fn snapshot_at_excludes_future_values_and_keeps_zero_distinct_from_missing() {
        let dataset = fixture();
        let snapshot = dataset.snapshot_at(2.0);
        assert_eq!(snapshot.tracks.len(), 1);
        assert_eq!(snapshot.tracks[0].samples.len(), 1);
        assert_eq!(snapshot.tracks[0].end_t_s, 2.0);
        assert_eq!(snapshot.tracks[0].end_reason, TrackEndReason::Unknown);
        assert_eq!(snapshot.events.len(), 1);
        assert_eq!(snapshot.scores[0].value, Some(0));
        assert_eq!(
            snapshot.telemetry[0].hp.as_ref().map(|value| value.value),
            Some(0.0)
        );
        assert_eq!(
            snapshot.telemetry[0]
                .speed_raw
                .as_ref()
                .map(|value| value.value),
            Some(0)
        );
        assert_eq!(snapshot.observations[0].status, ObservationStatus::Observed);
        assert_eq!(snapshot.state_layers.smoke.len(), 1);
        assert_eq!(snapshot.state_layers.smoke[0].radius_m, None);
        assert!(snapshot.state_layers.smoke[0].geometry_samples.is_empty());
        assert_eq!(
            snapshot.state_layers.smoke_availability,
            Availability::Partial
        );
        assert_eq!(snapshot.state_layers.visibility[0].status, "detected");
        assert_eq!(
            snapshot.state_layers.visibility_availability,
            Availability::Partial
        );
        assert_eq!(snapshot.state_layers.consumables.len(), 1);
        assert_eq!(snapshot.state_layers.consumables[0].effective_end_t_s, None);
        assert_eq!(snapshot.state_layers.consumables[0].end_reason, None);
        assert_eq!(snapshot.state_layers.capture_zones.len(), 1);
        assert_eq!(
            snapshot.state_layers.capture_zones[0]
                .state
                .as_ref()
                .and_then(|state| state.team_id),
            Some(0)
        );
        assert_eq!(snapshot.combat_layers.shell_salvos.len(), 1);
        assert_eq!(
            snapshot.combat_layers.shell_salvos[0].effective_end_t_s,
            None
        );
        assert_eq!(snapshot.combat_layers.torpedoes[0].samples.len(), 1);
        assert_eq!(snapshot.combat_layers.planes.len(), 1);
        assert_eq!(snapshot.combat_layers.planes[0].segments[0].len(), 1);
        assert_eq!(
            dataset.chunk.settlement.final_result.as_deref(),
            Some("victory")
        );
    }

    #[test]
    fn snapshot_marks_old_observations_stale_and_does_not_expose_future_state() {
        let dataset = fixture();
        let snapshot = dataset.snapshot_at(4.0);
        assert_eq!(snapshot.observations[0].status, ObservationStatus::Dead);
        assert_eq!(snapshot.state_layers.visibility[0].status, "unknown");
        assert!(snapshot.state_layers.visibility[0].known_reasons.is_empty());
        assert!(snapshot.state_layers.consumables.is_empty());
        assert_eq!(
            snapshot.state_layers.capture_zones[0]
                .state
                .as_ref()
                .and_then(|state| state.team_id),
            Some(1)
        );
        assert!(snapshot.combat_layers.planes.is_empty());
        assert_eq!(
            snapshot.telemetry[0].hp.as_ref().map(|value| value.value),
            Some(80.0)
        );
        assert_eq!(snapshot.telemetry[0].speed_raw, None);
        assert_eq!(snapshot.events.len(), 2);
        assert_eq!(snapshot.scores[0].value, Some(10));
    }

    #[test]
    fn position_serde_tags_match_frontend_contract() {
        let world = serde_json::to_value(Position::WorldMeters { x_m: 1.0, z_m: 2.0 }).unwrap();
        assert_eq!(world["coordinate_system"], "world_m");
        let minimap = serde_json::to_value(Position::Minimap11Bit {
            x_raw_11bit: 1024,
            y_raw_11bit: 512,
        })
        .unwrap();
        assert_eq!(minimap["coordinate_system"], "minimap_11bit");
        assert_eq!(minimap["x_raw_11bit"], 1024);
    }

    #[test]
    fn snapshot_freezes_dead_position_and_never_leaks_future_torpedo_updates() {
        let mut dataset = fixture();
        let death_t_s = 4.0;
        dataset.chunk.events.push(BattleEvent {
            event_id: "event:test:death".to_string(),
            t_s: death_t_s,
            stable_order: 99,
            kind: "ship_destroyed".to_string(),
            actor_object_id: Some("ship:9".to_string()),
            target_object_id: Some("ship:1".to_string()),
            related_object_ids: Vec::new(),
            position: None,
            cause: None,
            detail: None,
            source: "test".to_string(),
            quality: "packet_observed".to_string(),
            receipt: None,
        });
        // 上游 world 在击沉后仍保留 Vehicle 实体：t=9 的坐标不得被采用。
        dataset.chunk.tracks.push(TrackSegment {
            object_id: "ship:1".to_string(),
            source: TrackSource::WorldPosition,
            start_t_s: 2.0,
            end_t_s: 9.0,
            end_reason: TrackEndReason::EntityLeave,
            samples: vec![
                PositionSample {
                    t_s: 2.0,
                    position: Position::WorldMeters {
                        x_m: 10.0,
                        z_m: 10.0,
                    },
                    heading: None,
                },
                PositionSample {
                    t_s: 9.0,
                    position: Position::WorldMeters {
                        x_m: 900.0,
                        z_m: 900.0,
                    },
                    heading: None,
                },
            ],
        });
        let torpedo = &mut dataset.chunk.combat_layers.torpedoes.samples[0];
        torpedo.updates.push(TorpedoUpdate {
            t_s: 8.0,
            origin: Position::WorldMeters {
                x_m: 800.0,
                z_m: 800.0,
            },
            direction_world: [0.0, 0.0, 1.0],
            has_maneuver: true,
            has_acoustic_guidance: true,
        });
        torpedo.samples.push(PositionSample {
            t_s: 8.0,
            position: Position::WorldMeters {
                x_m: 800.0,
                z_m: 800.0,
            },
            heading: None,
        });

        let snapshot = dataset.snapshot_at(4.5);
        let ship = snapshot
            .positions
            .iter()
            .find(|entry| entry.object_id == "ship:1")
            .expect("ship:1 必须有位置视图");
        assert_eq!(ship.state, PositionState::Dead);
        assert_eq!(ship.reason.as_deref(), Some("ship_destroyed"));
        let observed = ship.last_observed_t_s.expect("死亡前必须有观测");
        assert!(observed <= death_t_s, "死亡冻结时刻越界：{observed}");
        assert_ne!(
            ship.position,
            Some(Position::WorldMeters {
                x_m: 900.0,
                z_m: 900.0
            }),
            "不得采用死亡之后的坐标"
        );

        let torpedo = &snapshot.combat_layers.torpedoes[0];
        assert!(
            torpedo.updates.iter().all(|update| update.t_s <= 4.5),
            "鱼雷制导更新泄漏了未来时刻"
        );
        assert!(torpedo.samples.iter().all(|sample| sample.t_s <= 4.5));
        assert!(
            !torpedo
                .updates
                .iter()
                .any(|update| update.has_acoustic_guidance),
            "t=8 的制导标志泄漏到了 t=6 快照"
        );
    }

    #[test]
    fn snapshot_uses_only_heading_observed_by_requested_time() {
        let mut dataset = fixture();
        dataset.chunk.tracks[0].samples[0].heading = Some(HeadingSample {
            source: HeadingSource::PlayerOrientation,
            value: 1.25,
            unit: HeadingUnit::Radians,
            observed_at_t_s: -0.25,
        });
        dataset.chunk.tracks[0].samples[1].heading = Some(HeadingSample {
            source: HeadingSource::PositionPacket,
            value: 180.0,
            unit: HeadingUnit::Degrees,
            observed_at_t_s: 4.0,
        });

        let snapshot = dataset.snapshot_at(2.0);
        let ship = snapshot
            .positions
            .iter()
            .find(|entry| entry.object_id == "ship:1")
            .expect("ship:1 必须有位置视图");
        assert_eq!(
            ship.heading,
            Some(HeadingSample {
                source: HeadingSource::PlayerOrientation,
                value: 1.25,
                unit: HeadingUnit::Radians,
                observed_at_t_s: -0.25,
            })
        );
    }

    #[test]
    fn snapshot_expires_dynamic_state_but_keeps_static_max_hp() {
        let mut dataset = fixture();
        dataset.chunk.telemetry[0].samples[0].valid_until_t_s = Some(3.0);
        dataset.chunk.telemetry[0].samples[1].valid_until_t_s = Some(5.0);
        dataset.chunk.state_layers.visibility.samples.truncate(1);
        dataset.chunk.state_layers.visibility.samples[0].visibility_flags_valid_until_t_s =
            Some(2.0);
        dataset.chunk.state_layers.visibility.samples[0].is_invisible_valid_until_t_s = Some(2.0);
        dataset.chunk.state_layers.burning_flags = StateLayer {
            availability: Availability::Available,
            source: Some("burningFlags_property".to_string()),
            reason: None,
            samples: vec![
                BurningFlagsSample {
                    object_id: "ship:1".to_string(),
                    t_s: 1.0,
                    raw_flags: 0x12,
                    fire_sections: 0x2,
                    flood_sections: 0x1,
                    acid: false,
                    wildfire: false,
                    valid_until_t_s: 3.0,
                    source: "EntityProperty.burningFlags".to_string(),
                },
                BurningFlagsSample {
                    object_id: "ship:1".to_string(),
                    t_s: 4.0,
                    raw_flags: 0,
                    fire_sections: 0,
                    flood_sections: 0,
                    acid: false,
                    wildfire: false,
                    valid_until_t_s: 5.0,
                    source: "EntityProperty.burningFlags".to_string(),
                },
            ],
        };

        let at_boundary = dataset.snapshot_at(3.0);
        assert_eq!(
            at_boundary.telemetry[0]
                .hp
                .as_ref()
                .map(|value| value.value),
            Some(0.0),
            "valid_until 是最后有效时刻，边界值必须仍可见"
        );
        assert_eq!(at_boundary.state_layers.burning_flags[0].fire_sections, 0x2);
        assert_eq!(
            at_boundary.state_layers.burning_flags[0].flood_sections,
            0x1
        );
        let visibility_boundary = dataset.snapshot_at(2.0);
        assert_eq!(
            visibility_boundary.state_layers.visibility[0].visibility_flags,
            Some(1),
            "visibility 的最后有效时刻也应包含边界"
        );

        let expired = dataset.snapshot_at(3.01);
        assert_eq!(expired.telemetry[0].hp, None);
        assert_eq!(
            expired.telemetry[0]
                .max_hp
                .as_ref()
                .map(|value| value.value),
            Some(100.0),
            "max HP 是静态值，不应随动态 Presence 窗口过期"
        );
        assert!(expired.state_layers.burning_flags.is_empty());
        assert_eq!(
            expired.state_layers.burning_flags_availability,
            Availability::Unknown
        );

        let visibility = expired
            .state_layers
            .visibility
            .iter()
            .find(|sample| sample.object_id == "ship:1")
            .expect("过期 visibility 应以 unknown 保留状态行");
        assert_eq!(visibility.status, "unknown");
        assert_eq!(visibility.visibility_flags, None);
        assert_eq!(visibility.is_invisible, None);
    }

    #[test]
    fn initial_full_health_seed_expires_at_inclusive_presence_boundary() {
        let mut dataset = fixture();
        dataset.chunk.telemetry[0].samples = vec![TelemetrySample {
            t_s: 0.0,
            hp: Some(100.0),
            max_hp: Some(100.0),
            speed_raw: None,
            position: None,
            source: "domain_rule_initial_full_health".to_string(),
            valid_until_t_s: Some(4.0),
        }];

        let start = dataset.snapshot_at(0.0);
        assert_eq!(
            start.telemetry[0].hp.as_ref().map(|value| value.value),
            Some(100.0)
        );
        assert_eq!(
            start.telemetry[0]
                .hp
                .as_ref()
                .map(|value| value.source.as_str()),
            Some("domain_rule_initial_full_health")
        );

        let boundary = dataset.snapshot_at(4.0);
        assert_eq!(
            boundary.telemetry[0].hp.as_ref().map(|value| value.value),
            Some(100.0),
            "valid_until 是含边界的最后有效时刻"
        );

        let after_boundary = dataset.snapshot_at(4.01);
        assert_eq!(after_boundary.telemetry[0].hp, None);
        assert_eq!(
            after_boundary.telemetry[0]
                .max_hp
                .as_ref()
                .map(|value| value.value),
            Some(100.0),
            "max HP 是静态值，即使初始 HP 推断失效也应保留"
        );

        dataset.chunk.telemetry[0].samples.push(TelemetrySample {
            t_s: 2.0,
            hp: Some(70.0),
            max_hp: None,
            speed_raw: None,
            position: None,
            source: "real_health_packet".to_string(),
            valid_until_t_s: Some(4.0),
        });
        let real_hp_at_boundary = dataset.snapshot_at(2.0);
        assert_eq!(
            real_hp_at_boundary.telemetry[0]
                .hp
                .as_ref()
                .map(|value| value.value),
            Some(70.0),
            "同刻真实 HP 覆盖开局规则种子"
        );
        assert_eq!(
            real_hp_at_boundary.telemetry[0]
                .hp
                .as_ref()
                .map(|value| value.source.as_str()),
            Some("real_health_packet")
        );
    }

    #[test]
    fn snapshot_accumulates_only_self_ribbon_events_as_of_time() {
        let mut dataset = fixture();
        dataset.manifest.roster.push(RosterEntry {
            object_id: "ship:1".to_string(),
            display_name: Some("self".to_string()),
            ship_name: Some("ship".to_string()),
            ship_name_fallback: None,
            ship_name_source: "fixture".to_string(),
            ship_asset_key: None,
            ship_tier: None,
            is_supership: None,
            ship_class: Some("cruiser".to_string()),
            team_id: Some(0),
            relation: TeamRelation::Friendly,
            is_self: true,
            is_bot: false,
        });
        dataset.chunk.live_stats.self_enemy_damage = StateLayer {
            availability: Availability::Available,
            source: Some("receiveDamageStat_enemy_cumulative_totals".to_string()),
            reason: None,
            samples: vec![
                LiveDamageSample {
                    object_id: "ship:1".to_string(),
                    t_s: 1.0,
                    enemy_total: 125.0,
                },
                LiveDamageSample {
                    object_id: "ship:2".to_string(),
                    t_s: 2.0,
                    enemy_total: 900.0,
                },
                LiveDamageSample {
                    object_id: "ship:1".to_string(),
                    t_s: 4.0,
                    enemy_total: 300.0,
                },
            ],
        };
        dataset.chunk.live_stats.self_ribbons = StateLayer {
            availability: Availability::Available,
            source: Some("RibbonLog".to_string()),
            reason: None,
            samples: vec![
                LiveRibbonIncrement {
                    object_id: "ship:1".to_string(),
                    t_s: 1.0,
                    ribbon_key: "main_battery_hit".to_string(),
                    count: 2,
                },
                LiveRibbonIncrement {
                    object_id: "ship:1".to_string(),
                    t_s: 1.0,
                    ribbon_key: "main_battery_hit".to_string(),
                    count: 1,
                },
                LiveRibbonIncrement {
                    object_id: "ship:2".to_string(),
                    t_s: 1.0,
                    ribbon_key: "main_battery_hit".to_string(),
                    count: 99,
                },
                LiveRibbonIncrement {
                    object_id: "ship:1".to_string(),
                    t_s: 4.0,
                    ribbon_key: "capture_assist".to_string(),
                    count: 1,
                },
            ],
        };

        let snapshot = dataset.snapshot_at(1.0);
        assert_eq!(
            snapshot
                .live_stats
                .self_enemy_damage
                .as_ref()
                .map(|value| value.value),
            Some(125.0)
        );
        assert_eq!(snapshot.live_stats.self_ribbons.len(), 1);
        assert_eq!(
            snapshot.live_stats.self_ribbons[0].ribbon_key,
            "main_battery_hit"
        );
        assert_eq!(snapshot.live_stats.self_ribbons[0].count, 3);
        assert_eq!(snapshot.live_stats.self_ribbons[0].observed_at_t_s, 1.0);
    }

    #[test]
    fn capture_zone_label_follows_upstream_letter_rule() {
        assert_eq!(
            capture_zone_label(0, Some("Known(Control)")).as_deref(),
            Some("A")
        );
        assert_eq!(
            capture_zone_label(3, Some("Known(Control)")).as_deref(),
            Some("D")
        );
        assert_eq!(
            capture_zone_label(25, Some("Known(Control)")).as_deref(),
            Some("Z")
        );
        // 越界与基地类都不猜字母，也不按数组序补。
        assert_eq!(capture_zone_label(26, Some("Known(Control)")), None);
        assert_eq!(capture_zone_label(0, Some("Known(Base)")), None);
        assert_eq!(capture_zone_label(0, Some("Known(MegaBase)")), None);
        assert_eq!(capture_zone_label(0, Some("Unknown(4)")), None);
        assert_eq!(capture_zone_label(0, None), None);
    }

    #[test]
    fn capture_zone_snapshot_derives_label_from_packet_index() {
        let mut dataset = fixture();
        let zone = &mut dataset.chunk.state_layers.capture_zones.samples[0];
        zone.index = Some(1);
        zone.label = None;
        zone.control_point_type = Some("Known(Control)".to_string());

        let snapshot = dataset.snapshot_at(5.0);
        assert_eq!(snapshot.state_layers.capture_zones[0].index, Some(1));
        assert_eq!(
            snapshot.state_layers.capture_zones[0].label.as_deref(),
            Some("B")
        );
    }

    #[test]
    fn old_dataset_chunk_without_analysis_keeps_base_contract() {
        let original = fixture().chunk;
        let mut value = serde_json::to_value(&original).unwrap();
        value.as_object_mut().unwrap().remove("analysis");
        let decoded: DatasetChunk = serde_json::from_value(value.clone()).unwrap();
        assert!(decoded.analysis.is_none());
        assert_eq!(decoded, original);
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
    }

    #[test]
    fn dataset_chunk_preserves_published_v2_and_future_fields() {
        use serde_json::json;

        let dataset = fixture();
        let base = serde_json::to_value(&dataset.chunk).unwrap();
        // DTO 不解释 v2 语义，只做完整 Value 透传；未知名与嵌套对象必须原样保留。
        let published = json!({
            "schema_version": "wbr.analysis/v2",
            "identity": {
                "rules_version": "wbr.analysis.rules.1",
                "revision_version": "wbr.analysis.revision.1",
                "merge_parameters": null,
                "parameters_identity": null,
                "input_digest": "sha256:dto-test"
            },
            "input": {
                "schema_version": "wbr.analysis/v1",
                "source_id": "dto-test",
                "generation_state": "partial",
                "channels": [],
                "facts": [],
                "metrics": [],
                "revisions": [],
                "diagnostics": [],
                "result_available_at": null
            },
            "derivation": {
                "samples": [],
                "summary": [],
                "coverage": [],
                "diagnostics": [],
                "truncated_at": null
            },
            "segments": {
                "definitions": [],
                "revisions": [],
                "build": {
                    "complete": true,
                    "covered": null,
                    "interrupted_at": null,
                    "diagnostics": [],
                    "usage": {}
                }
            },
            "future_field": { "nested": [1, 2, 3] }
        });
        let mut value = base.clone();
        value["analysis"] = published.clone();
        let mut decoded: DatasetChunk = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(decoded.analysis.as_ref().unwrap().0, published);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
        // 分析子树与基础播放数据正交：去掉分析后与原 chunk 完全一致。
        decoded.analysis = None;
        assert_eq!(decoded, dataset.chunk);
        // 同一 JSON 再次反序列化仍保留完整 v2 与未来字段，不因强类型往返丢字段。
        let again: DatasetChunk = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(again.analysis.as_ref().unwrap().0, published);
    }

    #[test]
    fn dataset_chunk_preserves_invalid_and_unknown_analysis_without_breaking_playback() {
        use crate::analysis::{AnalysisValidationError, ValidationContext};
        use serde_json::json;

        let dataset = fixture();
        let objects = dataset
            .manifest
            .roster
            .iter()
            .map(|r| r.object_id.clone())
            .collect();
        let context = ValidationContext {
            object_ids: &objects,
            self_object_id: dataset
                .manifest
                .roster
                .iter()
                .find(|r| r.is_self)
                .map(|r| r.object_id.as_str()),
            recorded_end_s: None,
        };
        let base = serde_json::to_value(&dataset.chunk).unwrap();
        for (raw, expected) in [
            (json!(null), AnalysisValidationError::InvalidStructure),
            (json!(false), AnalysisValidationError::InvalidStructure),
            (json!([1, "bad"]), AnalysisValidationError::InvalidStructure),
            (
                json!({"schema_version":"wbr.analysis/v1", "facts":"invalid"}),
                AnalysisValidationError::InvalidStructure,
            ),
            (
                json!({"schema_version":"wbr.analysis/v999", "arbitrary_future":{"a":[1,2,3]}}),
                AnalysisValidationError::UnsupportedVersion,
            ),
        ] {
            let mut value = base.clone();
            value["analysis"] = raw.clone();
            let mut decoded: DatasetChunk = serde_json::from_value(value.clone()).unwrap();
            let analysis = decoded
                .analysis
                .as_ref()
                .expect("字段存在时，连显式 null 也要保留");
            assert_eq!(analysis.0, raw);
            assert_eq!(analysis.validated(&context), Err(expected));
            assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
            // 分析不可用与基础播放数据正交，tracks/events/telemetry等字段未被清理。
            decoded.analysis = None;
            assert_eq!(decoded, dataset.chunk);
        }
    }

    #[test]
    fn old_chunk_without_score_target_and_capture_index_deserializes_as_unknown() {
        let dataset = fixture();
        let mut old_chunk = serde_json::to_value(dataset.chunk).unwrap();
        let object = old_chunk.as_object_mut().unwrap();
        for track in object["scores"].as_array_mut().unwrap() {
            let track = track.as_object_mut().unwrap();
            track.remove("team_win_score");
            track.remove("team_win_score_source");
        }
        for zone in object["state_layers"]["capture_zones"]["samples"]
            .as_array_mut()
            .unwrap()
        {
            let zone = zone.as_object_mut().unwrap();
            zone.remove("index");
            zone.remove("label");
        }

        let decoded: DatasetChunk = serde_json::from_value(old_chunk).unwrap();
        assert_eq!(decoded.scores[0].team_win_score, None);
        assert_eq!(decoded.scores[0].team_win_score_source, None);
        assert_eq!(decoded.state_layers.capture_zones.samples[0].index, None);
        assert_eq!(decoded.state_layers.capture_zones.samples[0].label, None);
    }

    #[test]
    fn old_chunk_without_new_live_state_fields_deserializes_as_unknown() {
        let dataset = fixture();
        let mut old_chunk = serde_json::to_value(dataset.chunk).unwrap();
        let object = old_chunk.as_object_mut().unwrap();
        object.remove("live_stats");
        let state_layers = object["state_layers"].as_object_mut().unwrap();
        state_layers.remove("burning_flags");
        for track in object["tracks"].as_array_mut().unwrap() {
            for sample in track["samples"].as_array_mut().unwrap() {
                sample.as_object_mut().unwrap().remove("heading");
            }
        }
        for ship in object["telemetry"].as_array_mut().unwrap() {
            for sample in ship["samples"].as_array_mut().unwrap() {
                sample.as_object_mut().unwrap().remove("valid_until_t_s");
            }
        }
        let state_layers = object["state_layers"].as_object_mut().unwrap();
        for sample in state_layers["visibility"]["samples"]
            .as_array_mut()
            .unwrap()
        {
            let visibility = sample.as_object_mut().unwrap();
            visibility.remove("visibility_flags_valid_until_t_s");
            visibility.remove("is_invisible_valid_until_t_s");
        }

        let decoded: DatasetChunk = serde_json::from_value(old_chunk).unwrap();
        assert_eq!(
            decoded.live_stats.self_enemy_damage.availability,
            Availability::Unknown
        );
        assert!(decoded.state_layers.burning_flags.samples.is_empty());
        assert_eq!(decoded.tracks[0].samples[0].heading, None);
        assert_eq!(decoded.telemetry[0].samples[0].valid_until_t_s, None);
        assert_eq!(
            decoded.state_layers.visibility.samples[0].visibility_flags_valid_until_t_s,
            None
        );
    }

    #[test]
    fn old_chunk_without_plane_type_deserializes_as_none() {
        let dataset = fixture();
        let mut old_chunk = serde_json::to_value(dataset.chunk).unwrap();
        let object = old_chunk.as_object_mut().unwrap();
        for plane in object["combat_layers"]["planes"]["samples"]
            .as_array_mut()
            .unwrap()
        {
            plane.as_object_mut().unwrap().remove("plane_type");
        }

        let decoded: DatasetChunk = serde_json::from_value(old_chunk).unwrap();
        assert_eq!(decoded.combat_layers.planes.samples[0].plane_type, None);
    }

    #[test]
    fn plane_type_roundtrips_through_chunk_json() {
        let mut dataset = fixture();
        let expected = PlaneTypeInfo {
            category: Some("consumable".to_string()),
            species: Some("Fighter".to_string()),
            ammo_type: Some(String::new()),
        };
        dataset.chunk.combat_layers.planes.samples[0].plane_type = Some(expected.clone());

        let json = serde_json::to_value(&dataset.chunk).unwrap();
        let decoded: DatasetChunk = serde_json::from_value(json).unwrap();
        assert_eq!(
            decoded.combat_layers.planes.samples[0].plane_type,
            Some(expected)
        );
    }
}
