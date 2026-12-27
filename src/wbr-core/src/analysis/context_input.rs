//! D28 R04.2 上下文确定投影：把播放侧 DTO 收敛成可独立重建的上下文输入，并按查询
//! 前缀裁剪。
//!
//! 本模块只做可信输入与前缀投影，不计算 `context_input_digest`、不发布 v3，也不判断
//! 内容覆盖。可见性分两条轴：语义时刻 `t_s` 决定时间线位置；采集回执
//! `(receipt.t_s, receipt.record_index)` 决定“该记录当时是否已收到”。两者都必须满足
//! 前缀，且不得假定包时钟与包序号单调。
//!
//! 身份与顺序分离：`source_ref` 一律是**有界 DTO 数组引用**（流名＋数组下标＋字段＋
//! 子下标），不把它当作包顺序；包顺序只由 `receipt` 承担。这样混合新旧产物、重复
//! 回执与同包同字段都不会拼出同一身份。

use std::collections::{BTreeMap, BTreeSet};

use super::MAX_RECORD_INDEX;
use super::derive::BatchKey;
use super::reading::ReadingPhase;
use crate::dataset::{
    Availability, EndScope, PacketReceipt, Position, RecordingEndReason, ReplayDataset,
    TeamRelation, ZoneIdentityState,
};
use sha2::{Digest, Sha256};

/// 上下文输入合同版本；进入逻辑身份前必须一起编码。
pub const CONTEXT_INPUT_RULES_VERSION: &str = "wbr.analysis.context_input.2";
/// 内容条目上限；沿用现行派生条目上限（400,000）。
pub const MAX_CONTEXT_ENTRIES: usize = 400_000;
/// 引用槽上限；沿用现行对照槽上限（2,000,000）。
pub const MAX_CONTEXT_REFERENCES: usize = 2_000_000;
/// 工作计数上限；按“条目＋引用槽”累计的保守近似（2,000,000），**不是**实测指令数。
pub const MAX_CONTEXT_WORK: usize = 2_000_000;
/// 字符串与固定结构的**估算**字节上限（64 MiB）；不宣称是精确堆峰值或 wire 实际字节。
pub const MAX_CONTEXT_BYTES: usize = 64 * 1024 * 1024;
/// 每条记录的固定结构开销估算（`source_ref` 常量串、枚举与对齐）；不做精确 wire 计算，
/// 也不宣称覆盖实际堆布局。
const CONTEXT_ENTRY_OVERHEAD_BYTES: usize = 64;
/// 兼容旧名：内容条目上限。
pub const MAX_CONTEXT_EVENTS: usize = MAX_CONTEXT_ENTRIES;
/// 事件身份前缀；`ctx:v1:` 与版本化 `source_ref` 编码共同固定。
pub const CONTEXT_ID_PREFIX: &str = "ctx:v1:";
const CONTEXT_REF_ENCODING_VERSION: &[u8] = b"wbr.ctx.ref/1";

/// 构造期预算；低值可注入以验证“先预检再分配”的早停。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub entries: usize,
    pub references: usize,
    pub work: usize,
    pub bytes: usize,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            entries: MAX_CONTEXT_ENTRIES,
            references: MAX_CONTEXT_REFERENCES,
            work: MAX_CONTEXT_WORK,
            bytes: MAX_CONTEXT_BYTES,
        }
    }
}

/// 事件身份：`ctx:v1:` ＋ `sha256(长度前缀(source_id) | 版本化(source_ref))`。
///
/// 版本化编码固定字段序、整数宽度与长度前缀，保证不同引用不会拼出同一字节流；
/// `source_id` 同样用长度前缀，避免“短 source_id ＋ 长引用”与“长 source_id ＋ 短引用”
/// 的混合拼接碰撞。
pub fn context_event_id(source_id: &str, source: &ContextSourceRef) -> String {
    let mut encoded = Vec::with_capacity(64);
    encoded.extend_from_slice(CONTEXT_REF_ENCODING_VERSION);
    push_len_prefixed(&mut encoded, source_id.as_bytes());
    push_len_prefixed(&mut encoded, source.source_stream.as_bytes());
    encoded.extend_from_slice(&source.index.to_be_bytes());
    push_len_prefixed(&mut encoded, source.field.as_bytes());
    encoded.extend_from_slice(&source.sub_index.to_be_bytes());
    let mut hasher = Sha256::new();
    hasher.update(&encoded);
    format!("{CONTEXT_ID_PREFIX}{:x}", hasher.finalize())
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// 上下文引用的来源流；只作身份，不当作包顺序或时间顺序。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContextSourceRef {
    pub source_stream: String,
    pub index: u64,
    pub field: String,
    pub sub_index: u32,
}

impl ContextSourceRef {
    /// 有界 DTO 数组引用：`index` 是源数组下标，`sub_index` 是子结构内下标。
    pub fn dto(source_stream: &str, index: usize, field: &str, sub_index: u32) -> Self {
        Self {
            source_stream: source_stream.to_string(),
            index: index as u64,
            field: field.to_string(),
            sub_index,
        }
    }

    /// manifest 单值字段引用。
    pub fn manifest(field: &str) -> Self {
        Self::dto("manifest.timing", 0, field, 0)
    }

    /// 分析输入单值字段引用。
    pub fn analysis_input(field: &str) -> Self {
        Self::dto("analysis.input", 0, field, 0)
    }
}

/// 全部记录的采集回执状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextOrderState {
    Verified,
    Unverified,
    Mixed,
}

/// 结果批次的证据强度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextResultState {
    /// 有分析结果批次。
    BatchVerified,
    /// 只有播放结果秒，只能保守裁阶段。
    PlaybackOnly,
    Absent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextResultInput {
    pub batch: Option<BatchKey>,
    pub batch_source_ref: Option<ContextSourceRef>,
    pub playback_t_s: Option<f64>,
    pub playback_source_ref: Option<ContextSourceRef>,
    pub state: ContextResultState,
    /// 自然截断时刻；只在解析器明确报告截断时给出，否则 `None`。
    pub truncated_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextEventInput {
    pub id: String,
    pub source_ref: ContextSourceRef,
    /// 原 DTO `event_id`；只作包内引用保留，不参与新身份。
    pub original_event_id: String,
    /// 原 DTO `stable_order`；解析器内部序，不当作包序号。
    pub stable_order: u64,
    pub kind: String,
    pub t_s: f64,
    pub receipt: Option<PacketReceipt>,
    pub actor_object_id: Option<String>,
    pub target_object_id: Option<String>,
    pub related_object_ids: Vec<String>,
    pub position: Option<Position>,
    pub cause: Option<String>,
    pub detail: Option<String>,
    pub source: String,
    pub quality: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextOpeningInput {
    /// 战斗起点可见时刻，固定 0.0；不是采集时刻。
    pub t_s: f64,
    pub value: i64,
    pub source: String,
    pub receipt: PacketReceipt,
    pub source_ref: ContextSourceRef,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextScoreSampleInput {
    pub t_s: f64,
    pub value: i64,
    pub source: String,
    pub receipt: Option<PacketReceipt>,
    pub source_ref: ContextSourceRef,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextScoreTrackInput {
    pub team_index: usize,
    pub team_id: Option<i64>,
    pub relation: TeamRelation,
    pub mapping_source: String,
    pub source: String,
    pub team_win_score: Option<i64>,
    pub team_win_score_source: Option<String>,
    pub source_ref: ContextSourceRef,
    pub opening: Option<ContextOpeningInput>,
    pub samples: Vec<ContextScoreSampleInput>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextZoneEvidenceInput {
    pub entity_id: u32,
    pub index: usize,
    pub receipt: PacketReceipt,
    pub source_ref: ContextSourceRef,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextZoneStateSampleInput {
    pub t_s: f64,
    pub team_id: Option<i64>,
    pub invader_team_id: Option<i64>,
    pub capture_progress_fraction: f64,
    pub capture_time_remaining_s: f64,
    pub has_invaders: bool,
    pub both_inside: bool,
    pub is_enabled: bool,
    pub receipt: Option<PacketReceipt>,
    pub source_ref: ContextSourceRef,
}

/// 一段已采集范围；空集合不构造该值（不用 `0` 冒充）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextObservedRange {
    pub start_t_s: f64,
    pub end_t_s: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextZoneInput {
    pub object_id: String,
    pub source_ref: ContextSourceRef,
    pub index: Option<usize>,
    /// 整局派生的字母标签；**不是**前缀已知识别，查询时刻不得声称可见。
    pub final_label: Option<String>,
    /// 整局聚合的控制点类型；同样不是前缀已知。
    pub final_control_point_type: Option<String>,
    /// 区域几何与状态的整局来源；与映射来源 `identity_source` 分开。
    pub source: String,
    pub samples: Vec<ContextZoneStateSampleInput>,
    /// 整局已采集范围；前缀投影按可见样本重新计算，不把它当查询时刻覆盖。
    pub whole_observed_range: Option<ContextObservedRange>,
    /// 整局没有任何状态样本时的缺失原因；供整局视图使用，**前缀投影不读取**
    /// （前缀只看当前可见证据，避免用未来有无样本区分缺失原因）。
    pub whole_missing_reason: Option<String>,
    /// 该区域的全部创建证据；前缀投影只取可见部分。
    pub evidence: Vec<ContextZoneEvidenceInput>,
    pub mapping_version: Option<String>,
    pub identity_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextConsumableInput {
    pub object_id: String,
    pub kind: String,
    pub start_t_s: f64,
    pub nominal_end_t_s: f64,
    pub receipt: Option<PacketReceipt>,
    pub source_ref: ContextSourceRef,
    /// 名义结束时间的来源引用；`Expired` 必须带回该引用。
    pub nominal_end_source_ref: ContextSourceRef,
    /// 整局终态结束时间；只供整局视图，**不参与当前时刻判定**。
    pub final_end_t_s: Option<f64>,
    pub final_end_reason: Option<String>,
    pub final_end_scope: EndScope,
    pub source: String,
}

impl ContextConsumableInput {
    /// 当前前缀可用的安全激活视图：只含激活当时可知字段，**不含**整局终态
    /// `final_end_t_s`／`final_end_reason`／`final_end_scope`。
    ///
    /// 整局 final 字段仍保留在输入里供 R04.3 摘要使用，但当前前缀的可见列表与状态
    /// 判定只消费本视图，避免未来死亡信息从接口旁路泄出。
    pub fn safe_view(&self) -> ContextActivationView {
        ContextActivationView {
            object_id: self.object_id.clone(),
            kind: self.kind.clone(),
            start_t_s: self.start_t_s,
            nominal_end_t_s: self.nominal_end_t_s,
            receipt: self.receipt,
            source_ref: self.source_ref.clone(),
            nominal_end_source_ref: self.nominal_end_source_ref.clone(),
            source: self.source.clone(),
        }
    }
}

/// 当前前缀可见的消耗品激活安全视图。
///
/// 字段只覆盖激活当时可知的信息；整局终态 `final_end_t_s`／`final_end_reason`／
/// `final_end_scope` 不在其中。`consumable_state_at` 只消费该视图。
#[derive(Debug, Clone, PartialEq)]
pub struct ContextActivationView {
    pub object_id: String,
    pub kind: String,
    pub start_t_s: f64,
    pub nominal_end_t_s: f64,
    pub receipt: Option<PacketReceipt>,
    pub source_ref: ContextSourceRef,
    pub nominal_end_source_ref: ContextSourceRef,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextInput {
    pub rules_version: String,
    pub source_id: String,
    pub events: Vec<ContextEventInput>,
    pub scores: Vec<ContextScoreTrackInput>,
    pub zones: Vec<ContextZoneInput>,
    pub consumables: Vec<ContextConsumableInput>,
    pub result: ContextResultInput,
    pub recorded_end_t_s: f64,
    /// 最后成功解码包的采集批次；旧产物缺失时为 `None`。其时钟可能低于
    /// `recorded_end_t_s`（时钟回退），只证明扫描到达该包。
    pub recorded_end_receipt: Option<PacketReceipt>,
    pub recording_end_reason: String,
    pub order_state: ContextOrderState,
    /// 区域实体→index 的有界反查索引；只用于前缀冲突检测，避免 N² 扫描。
    zone_bindings: BTreeMap<u32, Vec<ZoneBinding>>,
}

#[derive(Debug, Clone, PartialEq)]
struct ZoneBinding {
    index: usize,
    receipt: PacketReceipt,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ContextInputError {
    #[error("事件 {index} 的时间不是有限值")]
    NonFiniteEventTime { index: usize },
    #[error("事件 {index} 的时间为负")]
    NegativeEventTime { index: usize },
    #[error("{stream} 第 {index} 条记录的时间不是有限值")]
    NonFiniteTime { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的时间为负")]
    NegativeTime { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的包序号为 0")]
    ZeroRecordIndex { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的包序号超出安全整数")]
    RecordIndexOutOfRange { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的采集时刻不是有限值")]
    NonFiniteReceiptTime { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的采集时刻为负，且不是开局或零时钟创建证据")]
    NegativeReceiptTime { stream: &'static str, index: usize },
    #[error("{stream} 第 {index} 条记录的子下标超出 u32")]
    SubIndexOutOfRange { stream: &'static str, index: usize },
    #[error("队伍 {team_index} 的开局时刻必须固定为 0.0，实际 {t_s}")]
    InvalidOpeningTime { team_index: usize, t_s: f64 },
    #[error("区域 index {zone_index:?} 与证据 index {evidence_index} 不一致")]
    ZoneIndexMismatch {
        zone_index: Option<usize>,
        evidence_index: usize,
    },
    #[error("消耗品 {index} 的名义结束 {nominal_end_t_s} 早于开始 {start_t_s}")]
    InvalidConsumableRange {
        index: usize,
        start_t_s: f64,
        nominal_end_t_s: f64,
    },
    #[error("记录终点时间不是有限值")]
    NonFiniteRecordedEnd,
    #[error("记录终点时间为负")]
    NegativeRecordedEnd,
    #[error("结果时间不是有限值")]
    NonFiniteResultTime,
    #[error("结果时间为负")]
    NegativeResultTime,
    #[error("分析结果批次 {batch_t_s} 与播放结果秒 {playback_t_s} 不一致")]
    ResultTimeMismatch { batch_t_s: f64, playback_t_s: f64 },
    #[error("{stage} 预算 {count} 超出上限 {limit}")]
    BudgetExceeded {
        stage: &'static str,
        count: usize,
        limit: usize,
    },
    #[error("{stage} 计数溢出")]
    BudgetOverflow { stage: &'static str },
    #[error("事件数 {count} 超出上限 {limit}")]
    TooManyEvents { count: usize, limit: usize },
    #[error("引用槽 {count} 超出上限 {limit}")]
    TooManyReferences { count: usize, limit: usize },
}

/// `as_of` 的上下文侧取值；只影响旧包（无回执）的严格裁剪。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAsOf {
    WholePublished,
    Batch,
    Snapshot,
}

/// 上下文查询。
///
/// 结果批次不在这里传入：调用方不能伪造或提前使用结果。结果只从
/// [`ContextInput::result`] 取，并按本前缀的可见性过滤。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextQuery {
    pub key: BatchKey,
    pub as_of: ContextAsOf,
    pub phase: ReadingPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContextViewError {
    #[error("结果未可见，无法给出尾段内容")]
    PhaseUnavailable,
    #[error("非法查询字段：{field}")]
    InvalidQuery { field: &'static str },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextEventView<'a> {
    pub event: &'a ContextEventInput,
    pub order_unverified: bool,
    pub sub_index_unverified: bool,
    /// 阶段判定使用了本前缀可见的播放秒，而不是已核实的结果批次。
    ///
    /// 已知但尚未到达当前前缀的结果批次不会被播放秒替代，也不会置位该标记。
    pub result_batch_unverified: bool,
    /// 结果同钟或阶段无法判定；`Both` 下保留并标记，`Battle`／`Tail` 下列边界。
    pub phase_unverified: bool,
}

/// 比分前缀投影。
///
/// **不返回整条 `ContextScoreTrackInput`**：整轨包含未来的 `opening` 与 `samples`，
/// 公开引用会把未来比分泄露给当前前缀。这里只保留轨道级安全元数据，并只给裁剪后
/// 的可见 `opening`／`samples`。
#[derive(Debug, Clone, PartialEq)]
pub struct ContextScoreView<'a> {
    pub team_index: usize,
    pub team_id: Option<i64>,
    pub relation: TeamRelation,
    pub mapping_source: String,
    pub source: String,
    pub team_win_score: Option<i64>,
    pub team_win_score_source: Option<String>,
    pub track_source_ref: ContextSourceRef,
    pub opening: Option<&'a ContextOpeningInput>,
    pub samples: Vec<&'a ContextScoreSampleInput>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextZoneProjection {
    pub index: usize,
    pub entity_ids: Vec<u32>,
    pub state: ZoneIdentityState,
    /// 映射版本；只在前缀存在可见创建证据时给出，否则 `None`（不返回未来 identity）。
    pub mapping_version: Option<String>,
    /// 映射来源；与 `mapping_version` 同样只来自前缀可见证据。
    pub identity_source: Option<String>,
    pub evidence: Vec<ContextZoneEvidenceInput>,
    /// 前缀可见的状态样本；整局聚合几何与标签不进入该投影。
    pub samples: Vec<ContextZoneStateSampleInput>,
    pub observed_range: Option<ContextObservedRange>,
    /// 缺失原因只用当前前缀证据判定：有证据无样本 / 无任何前缀证据；不区分区域是否
    /// 在未来才出现。
    pub missing_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumableTerminationReason {
    ShipDestroyed,
    RecordedEnd,
}

/// 消耗品在当前前缀的状态。
///
/// 终止与名义结束都带非可选来源引用；`unknown` 是终态而不是错误，也不表示“仍然
/// 激活”。
#[derive(Debug, Clone, PartialEq)]
pub enum ConsumableState {
    NotStarted,
    Expired {
        t_s: f64,
        source_ref: ContextSourceRef,
    },
    Terminated {
        reason: ConsumableTerminationReason,
        t_s: f64,
        source_ref: ContextSourceRef,
    },
    Unknown {
        reason: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiptSign {
    NonNegative,
    AllowNegative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseDecision {
    Battle,
    Tail,
    Unverified,
}

#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    entries: usize,
    references: usize,
    work: usize,
    bytes: usize,
}

impl Counts {
    fn add(
        &mut self,
        entries: usize,
        references: usize,
        bytes: usize,
        budget: &ContextBudget,
    ) -> Result<(), ContextInputError> {
        self.entries = self
            .entries
            .checked_add(entries)
            .ok_or(ContextInputError::BudgetOverflow { stage: "entries" })?;
        self.references =
            self.references
                .checked_add(references)
                .ok_or(ContextInputError::BudgetOverflow {
                    stage: "references",
                })?;
        self.work = self
            .work
            .checked_add(entries)
            .and_then(|work| work.checked_add(references))
            .ok_or(ContextInputError::BudgetOverflow { stage: "work" })?;
        let overhead = entries
            .checked_mul(CONTEXT_ENTRY_OVERHEAD_BYTES)
            .ok_or(ContextInputError::BudgetOverflow { stage: "bytes" })?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .and_then(|total| total.checked_add(overhead))
            .ok_or(ContextInputError::BudgetOverflow { stage: "bytes" })?;
        if self.entries > budget.entries {
            return Err(ContextInputError::BudgetExceeded {
                stage: "entries",
                count: self.entries,
                limit: budget.entries,
            });
        }
        if self.references > budget.references {
            return Err(ContextInputError::BudgetExceeded {
                stage: "references",
                count: self.references,
                limit: budget.references,
            });
        }
        if self.work > budget.work {
            return Err(ContextInputError::BudgetExceeded {
                stage: "work",
                count: self.work,
                limit: budget.work,
            });
        }
        if self.bytes > budget.bytes {
            return Err(ContextInputError::BudgetExceeded {
                stage: "bytes",
                count: self.bytes,
                limit: budget.bytes,
            });
        }
        Ok(())
    }
}

/// 构造前只读预检：全部上下文条目、引用槽、工作计数与字符串字节都计入，
/// 任一超限在**分配与逐条校验之前**返回。
///
/// `bytes` 是字符串长度与固定结构开销的估算，`work` 是“条目＋引用槽”的保守近似；
/// 两者都**不宣称**是精确堆峰值或实测指令数。
fn precheck(dataset: &ReplayDataset, budget: &ContextBudget) -> Result<Counts, ContextInputError> {
    let chunk = &dataset.chunk;
    let mut counts = Counts::default();
    for event in &chunk.events {
        counts.add(
            1,
            1 + usize::from(event.actor_object_id.is_some())
                + usize::from(event.target_object_id.is_some())
                + event.related_object_ids.len(),
            event_bytes(event),
            budget,
        )?;
    }
    for track in &chunk.scores {
        counts.add(
            1,
            1,
            string_bytes(&track.mapping_source)
                + string_bytes(&track.source)
                + track
                    .team_win_score_source
                    .as_deref()
                    .map_or(0, string_bytes),
            budget,
        )?;
        if let Some(opening) = &track.opening {
            counts.add(1, 1, string_bytes(&opening.source), budget)?;
        }
        for sample in &track.samples {
            counts.add(1, 1, string_bytes(&sample.source), budget)?;
        }
    }
    for zone in &chunk.state_layers.capture_zones.samples {
        counts.add(
            1,
            1,
            string_bytes(&zone.object_id)
                + string_bytes(&zone.source)
                + zone.label.as_deref().map_or(0, string_bytes)
                + zone.control_point_type.as_deref().map_or(0, string_bytes)
                + zone.identity.as_ref().map_or(0, |identity| {
                    string_bytes(&identity.mapping_version) + string_bytes(&identity.source)
                }),
            budget,
        )?;
        if let Some(identity) = &zone.identity {
            for _ in &identity.evidence {
                counts.add(1, 1, 0, budget)?;
            }
        }
        for _ in &zone.samples {
            counts.add(1, 1, 0, budget)?;
        }
    }
    for activation in &chunk.state_layers.consumables.samples {
        counts.add(
            1,
            1,
            string_bytes(&activation.object_id)
                + string_bytes(&activation.kind)
                + string_bytes(&activation.source)
                + activation.end_reason.as_deref().map_or(0, string_bytes),
            budget,
        )?;
    }
    let timing = &dataset.manifest.timing;
    counts.add(
        1,
        1,
        string_bytes(&timing.time_basis_source) + string_bytes(&dataset.manifest.timing.time_unit),
        budget,
    )?;
    Ok(counts)
}

fn string_bytes(value: &str) -> usize {
    value.len()
}

fn event_bytes(event: &crate::dataset::BattleEvent) -> usize {
    string_bytes(&event.event_id)
        + string_bytes(&event.kind)
        + string_bytes(&event.source)
        + string_bytes(&event.quality)
        + event.actor_object_id.as_deref().map_or(0, string_bytes)
        + event.target_object_id.as_deref().map_or(0, string_bytes)
        + event.cause.as_deref().map_or(0, string_bytes)
        + event.detail.as_deref().map_or(0, string_bytes)
        + event
            .related_object_ids
            .iter()
            .map(|value| value.len())
            .sum::<usize>()
}

impl ContextInput {
    /// 从已验证的播放数据集构造上下文输入。
    ///
    /// `source_id` 来自回放原字节摘要；`result_batch` 由分析侧提供，缺失时只能用
    /// 播放结果秒保守裁阶段并标 `result_batch_unverified`。
    pub fn from_dataset(
        dataset: &ReplayDataset,
        source_id: &str,
        result_batch: Option<BatchKey>,
    ) -> Result<Self, ContextInputError> {
        Self::from_dataset_with_budget(dataset, source_id, result_batch, ContextBudget::default())
    }

    /// 与 [`Self::from_dataset`] 相同，但允许注入更低的预算以验证先预检、后分配。
    pub fn from_dataset_with_budget(
        dataset: &ReplayDataset,
        source_id: &str,
        result_batch: Option<BatchKey>,
        budget: ContextBudget,
    ) -> Result<Self, ContextInputError> {
        // 预算必须先于任何分配与逐条校验；低预算时即使后面有坏数据也应先报预算。
        precheck(dataset, &budget)?;
        // 结果批次也来自外部：负时刻与 0 包号不能进入阶段判定。
        let result_batch = match result_batch {
            Some(batch) => {
                if batch.t_s() < 0.0 {
                    return Err(ContextInputError::NegativeResultTime);
                }
                if batch.record_index() == 0 {
                    return Err(ContextInputError::ZeroRecordIndex {
                        stream: "analysis.input",
                        index: 0,
                    });
                }
                Some(batch)
            }
            None => None,
        };
        let chunk = &dataset.chunk;

        let mut events = Vec::with_capacity(chunk.events.len());
        for (source_index, event) in chunk.events.iter().enumerate() {
            if !event.t_s.is_finite() {
                return Err(ContextInputError::NonFiniteEventTime {
                    index: source_index,
                });
            }
            if event.t_s < 0.0 {
                return Err(ContextInputError::NegativeEventTime {
                    index: source_index,
                });
            }
            if let Some(receipt) = event.receipt {
                validate_receipt(
                    "dataset.chunk.events",
                    source_index,
                    receipt,
                    ReceiptSign::NonNegative,
                )?;
            }
            let source_ref =
                ContextSourceRef::dto("dataset.chunk.events", source_index, "BattleEvent", 0);
            events.push(ContextEventInput {
                id: context_event_id(source_id, &source_ref),
                source_ref,
                original_event_id: event.event_id.clone(),
                stable_order: event.stable_order,
                kind: event.kind.clone(),
                t_s: event.t_s,
                receipt: event.receipt,
                actor_object_id: event.actor_object_id.clone(),
                target_object_id: event.target_object_id.clone(),
                related_object_ids: event.related_object_ids.clone(),
                position: event.position.clone(),
                cause: event.cause.clone(),
                detail: event.detail.clone(),
                source: event.source.clone(),
                quality: event.quality.clone(),
            });
        }
        // Design §4.5：事件按 `(t_s, stable_order, event_id)` 排序。`source_ref` 已按
        // 源 DTO 下标生成，排序不会让它漂移。
        events.sort_by(|left, right| {
            left.t_s
                .total_cmp(&right.t_s)
                .then(left.stable_order.cmp(&right.stable_order))
                .then_with(|| left.original_event_id.cmp(&right.original_event_id))
        });

        let mut scores = Vec::with_capacity(chunk.scores.len());
        for (track_index, track) in chunk.scores.iter().enumerate() {
            let source_ref =
                ContextSourceRef::dto("dataset.chunk.scores", track_index, "TeamScoreTrack", 0);
            let opening = match &track.opening {
                Some(opening) => {
                    if !opening.t_s.is_finite() || opening.t_s != 0.0 {
                        return Err(ContextInputError::InvalidOpeningTime {
                            team_index: track.team_index,
                            t_s: opening.t_s,
                        });
                    }
                    validate_receipt(
                        "dataset.chunk.scores",
                        track_index,
                        opening.receipt,
                        ReceiptSign::AllowNegative,
                    )?;
                    Some(ContextOpeningInput {
                        t_s: opening.t_s,
                        value: opening.value,
                        source: opening.source.clone(),
                        receipt: opening.receipt,
                        source_ref: ContextSourceRef::dto(
                            "dataset.chunk.scores",
                            track_index,
                            "TeamScoreTrack.opening",
                            0,
                        ),
                    })
                }
                None => None,
            };
            let mut samples = Vec::with_capacity(track.samples.len());
            for (sample_index, sample) in track.samples.iter().enumerate() {
                if !sample.t_s.is_finite() {
                    return Err(ContextInputError::NonFiniteTime {
                        stream: "dataset.chunk.scores",
                        index: sample_index,
                    });
                }
                if sample.t_s < 0.0 {
                    return Err(ContextInputError::NegativeTime {
                        stream: "dataset.chunk.scores",
                        index: sample_index,
                    });
                }
                // 真实产物会把 structured opening 同时写成 `samples[0]` 的独立 t=0
                // 样本。仅当该样本与 opening 的 t/value/source/receipt 逐字段一致时，
                // 才继承 opening 的负回执许可；普通样本（包括仅 source 像 opening
                // 的）仍要求非负回执，不用 source 字符串前缀单独豁免。
                let opening_mirror = opening.as_ref().is_some_and(|opening| {
                    sample.t_s == opening.t_s
                        && sample.value == opening.value
                        && sample.source == opening.source
                        && sample.receipt == Some(opening.receipt)
                });
                if let Some(receipt) = sample.receipt {
                    validate_receipt(
                        "dataset.chunk.scores",
                        sample_index,
                        receipt,
                        if opening_mirror {
                            ReceiptSign::AllowNegative
                        } else {
                            ReceiptSign::NonNegative
                        },
                    )?;
                }
                samples.push(ContextScoreSampleInput {
                    t_s: sample.t_s,
                    value: sample.value,
                    source: sample.source.clone(),
                    receipt: sample.receipt,
                    source_ref: ContextSourceRef::dto(
                        "dataset.chunk.scores",
                        track_index,
                        "TeamScoreTrack.samples",
                        checked_sub_index("dataset.chunk.scores", sample_index)?,
                    ),
                });
            }
            samples.sort_by(|left, right| left.t_s.total_cmp(&right.t_s));
            scores.push(ContextScoreTrackInput {
                team_index: track.team_index,
                team_id: track.team_id,
                relation: track.relation.clone(),
                mapping_source: track.mapping_source.clone(),
                source: track.source.clone(),
                team_win_score: track.team_win_score,
                team_win_score_source: track.team_win_score_source.clone(),
                source_ref,
                opening,
                samples,
            });
        }
        scores.sort_by_key(|track| track.team_index);

        let zone_layer = &chunk.state_layers.capture_zones;
        let mut zones = Vec::with_capacity(zone_layer.samples.len());
        for (zone_index, zone) in zone_layer.samples.iter().enumerate() {
            let mut evidence = Vec::new();
            let (mapping_version, identity_source) = match &zone.identity {
                Some(identity) => {
                    if zone.index != Some(identity.index) {
                        return Err(ContextInputError::ZoneIndexMismatch {
                            zone_index: zone.index,
                            evidence_index: identity.index,
                        });
                    }
                    for (evidence_index, item) in identity.evidence.iter().enumerate() {
                        if item.index != identity.index {
                            return Err(ContextInputError::ZoneIndexMismatch {
                                zone_index: zone.index,
                                evidence_index: item.index,
                            });
                        }
                        validate_receipt(
                            "dataset.chunk.state_layers.capture_zones",
                            evidence_index,
                            item.receipt,
                            ReceiptSign::AllowNegative,
                        )?;
                        evidence.push(ContextZoneEvidenceInput {
                            entity_id: item.entity_id,
                            index: item.index,
                            receipt: item.receipt,
                            source_ref: ContextSourceRef::dto(
                                "dataset.chunk.state_layers.capture_zones",
                                zone_index,
                                "CaptureZone.identity.evidence",
                                checked_sub_index(
                                    "dataset.chunk.state_layers.capture_zones",
                                    evidence_index,
                                )?,
                            ),
                        });
                    }
                    (
                        Some(identity.mapping_version.clone()),
                        Some(identity.source.clone()),
                    )
                }
                None => (None, None),
            };
            let mut samples = Vec::with_capacity(zone.samples.len());
            for (sample_index, sample) in zone.samples.iter().enumerate() {
                if !sample.t_s.is_finite() {
                    return Err(ContextInputError::NonFiniteTime {
                        stream: "dataset.chunk.state_layers.capture_zones",
                        index: sample_index,
                    });
                }
                if sample.t_s < 0.0 {
                    return Err(ContextInputError::NegativeTime {
                        stream: "dataset.chunk.state_layers.capture_zones",
                        index: sample_index,
                    });
                }
                if let Some(receipt) = sample.receipt {
                    validate_receipt(
                        "dataset.chunk.state_layers.capture_zones",
                        sample_index,
                        receipt,
                        ReceiptSign::NonNegative,
                    )?;
                }
                samples.push(ContextZoneStateSampleInput {
                    t_s: sample.t_s,
                    team_id: sample.team_id,
                    invader_team_id: sample.invader_team_id,
                    capture_progress_fraction: sample.capture_progress_fraction,
                    capture_time_remaining_s: sample.capture_time_remaining_s,
                    has_invaders: sample.has_invaders,
                    both_inside: sample.both_inside,
                    is_enabled: sample.is_enabled,
                    receipt: sample.receipt,
                    source_ref: ContextSourceRef::dto(
                        "dataset.chunk.state_layers.capture_zones",
                        zone_index,
                        "CaptureZone.samples",
                        checked_sub_index(
                            "dataset.chunk.state_layers.capture_zones",
                            sample_index,
                        )?,
                    ),
                });
            }
            samples.sort_by(|left, right| left.t_s.total_cmp(&right.t_s));
            let observed_range = zone_observed_range(&samples);
            let missing_reason = if samples.is_empty() {
                Some(missing_reason_for_layer(
                    zone_layer.availability.clone(),
                    zone_layer.reason.as_deref(),
                ))
            } else {
                None
            };
            zones.push(ContextZoneInput {
                object_id: zone.object_id.clone(),
                source_ref: ContextSourceRef::dto(
                    "dataset.chunk.state_layers.capture_zones",
                    zone_index,
                    "CaptureZone",
                    0,
                ),
                index: zone.index,
                final_label: zone.label.clone(),
                final_control_point_type: zone.control_point_type.clone(),
                source: zone.source.clone(),
                samples,
                whole_observed_range: observed_range,
                whole_missing_reason: missing_reason,
                evidence,
                mapping_version,
                identity_source,
            });
        }
        zones.sort_by(|left, right| left.object_id.cmp(&right.object_id));

        let consumable_layer = &chunk.state_layers.consumables;
        let mut consumables = Vec::with_capacity(consumable_layer.samples.len());
        for (index, activation) in consumable_layer.samples.iter().enumerate() {
            if !activation.start_t_s.is_finite() || !activation.nominal_end_t_s.is_finite() {
                return Err(ContextInputError::NonFiniteTime {
                    stream: "dataset.chunk.state_layers.consumables",
                    index,
                });
            }
            if activation.start_t_s < 0.0 {
                return Err(ContextInputError::NegativeTime {
                    stream: "dataset.chunk.state_layers.consumables",
                    index,
                });
            }
            if activation.nominal_end_t_s < activation.start_t_s {
                return Err(ContextInputError::InvalidConsumableRange {
                    index,
                    start_t_s: activation.start_t_s,
                    nominal_end_t_s: activation.nominal_end_t_s,
                });
            }
            if let Some(final_end) = activation.effective_end_t_s
                && !final_end.is_finite()
            {
                return Err(ContextInputError::NonFiniteTime {
                    stream: "dataset.chunk.state_layers.consumables",
                    index,
                });
            }
            if let Some(receipt) = activation.receipt {
                validate_receipt(
                    "dataset.chunk.state_layers.consumables",
                    index,
                    receipt,
                    ReceiptSign::NonNegative,
                )?;
            }
            let source_ref = ContextSourceRef::dto(
                "dataset.chunk.state_layers.consumables",
                index,
                "ConsumableActivation",
                0,
            );
            consumables.push(ContextConsumableInput {
                object_id: activation.object_id.clone(),
                kind: activation.kind.clone(),
                start_t_s: activation.start_t_s,
                nominal_end_t_s: activation.nominal_end_t_s,
                receipt: activation.receipt,
                source_ref,
                nominal_end_source_ref: ContextSourceRef::dto(
                    "dataset.chunk.state_layers.consumables",
                    index,
                    "ConsumableActivation.nominal_end_t_s",
                    0,
                ),
                final_end_t_s: activation.effective_end_t_s,
                final_end_reason: activation.end_reason.clone(),
                final_end_scope: activation.end_scope,
                source: activation.source.clone(),
            });
        }
        consumables.sort_by(|left, right| {
            left.object_id
                .cmp(&right.object_id)
                .then(left.start_t_s.total_cmp(&right.start_t_s))
                .then_with(|| left.kind.cmp(&right.kind))
        });

        let timing = &dataset.manifest.timing;
        let recorded_end_t_s = timing.recorded_end_t_s;
        if !recorded_end_t_s.is_finite() {
            return Err(ContextInputError::NonFiniteRecordedEnd);
        }
        if recorded_end_t_s < 0.0 {
            return Err(ContextInputError::NegativeRecordedEnd);
        }
        let recorded_end_receipt = match timing.recorded_end_receipt {
            Some(receipt) => {
                validate_receipt("manifest.timing", 0, receipt, ReceiptSign::AllowNegative)?;
                Some(receipt)
            }
            None => None,
        };
        let playback_t_s = match timing.battle_result_t_s {
            Some(value) => {
                if !value.is_finite() {
                    return Err(ContextInputError::NonFiniteResultTime);
                }
                if value < 0.0 {
                    return Err(ContextInputError::NegativeResultTime);
                }
                Some(value)
            }
            None => None,
        };
        if let (Some(batch), Some(playback)) = (result_batch, playback_t_s)
            && (batch.t_s() - playback).abs() > 1e-9
        {
            return Err(ContextInputError::ResultTimeMismatch {
                batch_t_s: batch.t_s(),
                playback_t_s: playback,
            });
        }
        let result_state = match (result_batch, playback_t_s) {
            (Some(_), _) => ContextResultState::BatchVerified,
            (None, Some(_)) => ContextResultState::PlaybackOnly,
            (None, None) => ContextResultState::Absent,
        };
        let recording_end_reason = match &timing.recording_end_reason {
            RecordingEndReason::PacketStreamEnded => "packet_stream_ended".to_string(),
            RecordingEndReason::ParserTruncated => "parser_truncated".to_string(),
        };
        let truncated_at = (timing.recording_end_reason == RecordingEndReason::ParserTruncated)
            .then_some(recorded_end_t_s);

        let order_state = order_state_of(&events, &scores, &zones, &consumables);
        let mut zone_bindings: BTreeMap<u32, Vec<ZoneBinding>> = BTreeMap::new();
        for zone in &zones {
            let Some(index) = zone.index else {
                continue;
            };
            for item in &zone.evidence {
                zone_bindings
                    .entry(item.entity_id)
                    .or_default()
                    .push(ZoneBinding {
                        index,
                        receipt: item.receipt,
                    });
            }
        }

        Ok(Self {
            rules_version: CONTEXT_INPUT_RULES_VERSION.to_string(),
            source_id: source_id.to_string(),
            events,
            scores,
            zones,
            consumables,
            result: ContextResultInput {
                batch: result_batch,
                batch_source_ref: result_batch
                    .map(|_| ContextSourceRef::analysis_input("result_available_at")),
                playback_t_s,
                playback_source_ref: playback_t_s
                    .map(|_| ContextSourceRef::manifest("battle_result_t_s")),
                state: result_state,
                truncated_at,
            },
            recorded_end_t_s,
            recorded_end_receipt,
            recording_end_reason,
            order_state,
            zone_bindings,
        })
    }

    /// 事件前缀投影；`Tail` 且本前缀看不到任何可用结果 → `phase_unavailable`。
    ///
    /// 只有分析结果批次**本来缺失**时才用播放结果秒保守降级；已声明但尚未到达当前
    /// 前缀的批次不得被播放秒绕过，`Tail` 必须 `phase_unavailable`。
    /// `result_batch_unverified` 只按本前缀可见的播放秒标记，不引用“结果是否存在”
    /// 的整局状态，避免用未来结果存在性改变当前诊断。
    pub fn visible_events<'a>(
        &'a self,
        query: &ContextQuery,
    ) -> Result<Vec<ContextEventView<'a>>, ContextViewError> {
        let (prefix_t_s, prefix_record_index) = query_prefix(query)?;
        let result_batch = self.visible_result_batch(prefix_t_s, prefix_record_index);
        let batch_declared = self.result.batch.is_some();
        let batch_hidden = batch_declared && result_batch.is_none();
        let playback_result = if batch_declared {
            // 已知批次时不得用播放秒替代批次判定。
            None
        } else {
            self.visible_playback_result(prefix_t_s)
        };
        if query.phase == ReadingPhase::Tail && result_batch.is_none() && playback_result.is_none()
        {
            return Err(ContextViewError::PhaseUnavailable);
        }
        // 本前缀没有可见的已核实结果批次、但有可见播放秒：阶段按播放秒保守判定。
        // 已声明批次尚未到达时播放秒不可用，因此这里也必须为 false。
        let result_batch_unverified = result_batch.is_none() && playback_result.is_some();
        let mut visible = Vec::new();
        for event in &self.events {
            if !self.record_visible(event.t_s, event.receipt, query) {
                continue;
            }
            let decision = event_phase_decision(event, result_batch, batch_hidden, playback_result);
            match query.phase {
                ReadingPhase::Both => {}
                ReadingPhase::Battle => {
                    if decision != PhaseDecision::Battle {
                        continue;
                    }
                }
                ReadingPhase::Tail => {
                    if decision != PhaseDecision::Tail {
                        continue;
                    }
                }
            }
            visible.push(ContextEventView {
                event,
                order_unverified: event.receipt.is_none(),
                sub_index_unverified: event
                    .receipt
                    .is_some_and(|receipt| receipt.sub_index_unverified),
                result_batch_unverified,
                phase_unverified: decision == PhaseDecision::Unverified,
            });
        }
        Ok(visible)
    }

    /// 比分前缀投影；开局样本与其正时钟样本分别保留，映射字段作为安全元数据返回。
    ///
    /// 前缀内既没有可见开局证据、也没有可见正时钟样本的轨道**不输出**：否则调用方
    /// 会从“空轨道”得知未来存在该队伍。可见轨道的 `opening`／`samples` 都按回执与
    /// 语义时刻双条件裁剪，不携带任何未来样本。
    pub fn visible_scores(
        &self,
        query: &ContextQuery,
    ) -> Result<Vec<ContextScoreView<'_>>, ContextViewError> {
        query_prefix(query)?;
        let mut views = Vec::new();
        for track in &self.scores {
            let opening = track
                .opening
                .as_ref()
                .filter(|opening| self.record_visible(opening.t_s, Some(opening.receipt), query));
            let samples = track
                .samples
                .iter()
                .filter(|sample| self.record_visible(sample.t_s, sample.receipt, query))
                .collect::<Vec<_>>();
            if opening.is_none() && samples.is_empty() {
                continue;
            }
            views.push(ContextScoreView {
                team_index: track.team_index,
                team_id: track.team_id,
                relation: track.relation.clone(),
                mapping_source: track.mapping_source.clone(),
                source: track.source.clone(),
                team_win_score: track.team_win_score,
                team_win_score_source: track.team_win_score_source.clone(),
                track_source_ref: track.source_ref.clone(),
                opening,
                samples,
            });
        }
        Ok(views)
    }

    /// 区域身份的前缀投影：只使用该前缀可见的创建证据与状态样本。
    ///
    /// 冲突检测走构造期建立的 `entity → (index, receipt)` 索引，并按唯一实体去重，
    /// 每个实体只扫描一次，复杂度与可见实体数线性相关，不做全表 N² 扫描。
    /// 映射版本／来源只由**前缀内可见证据**提供；无可见证据时不返回整局 identity，
    /// 也不区分“整局存在但未来才有证据”与“整局没有该区域”，避免泄露未来身份或
    /// 区域存在性。整局聚合几何与标签不进入该投影。
    pub fn zone_identity_at(
        &self,
        index: usize,
        query: &ContextQuery,
    ) -> Result<ContextZoneProjection, ContextViewError> {
        let (prefix_t_s, prefix_record_index) = query_prefix(query)?;
        let mut evidence = Vec::new();
        let mut samples = Vec::new();
        let mut mapping_version: Option<String> = None;
        let mut identity_source: Option<String> = None;
        let mut mapping_conflict = false;
        for zone in &self.zones {
            if zone.index != Some(index) {
                continue;
            }
            // 状态样本只按自身回执裁剪；即使该记录的映射证据尚未可见，已可见样本
            // 仍是当前前缀的合法证据。
            for sample in &zone.samples {
                if self.record_visible(sample.t_s, sample.receipt, query) {
                    samples.push(sample.clone());
                }
            }
            let mut visible_evidence = false;
            for item in &zone.evidence {
                if item.receipt.within(prefix_t_s, prefix_record_index) {
                    evidence.push(item.clone());
                    visible_evidence = true;
                }
            }
            if !visible_evidence {
                // 无前缀映射证据的记录不参与版本聚合：未来 identity 不得改变当前输出。
                continue;
            }
            if mapping_version.is_none() {
                mapping_version = zone.mapping_version.clone();
                identity_source = zone.identity_source.clone();
            } else if mapping_version.as_deref() != zone.mapping_version.as_deref()
                || identity_source.as_deref() != zone.identity_source.as_deref()
            {
                mapping_conflict = true;
            }
        }
        samples.sort_by(|left, right| left.t_s.total_cmp(&right.t_s));
        let mut entity_ids = evidence
            .iter()
            .map(|item| item.entity_id)
            .collect::<Vec<_>>();
        entity_ids.sort_unstable();
        entity_ids.dedup();
        let (conflicted, _) =
            self.zone_conflicted(index, &evidence, prefix_t_s, prefix_record_index);
        let conflicted = mapping_conflict || conflicted;
        let state = if entity_ids.is_empty() {
            ZoneIdentityState::Unverified
        } else if conflicted {
            ZoneIdentityState::Conflicted
        } else {
            ZoneIdentityState::Verified
        };
        let observed_range = zone_observed_range(&samples);
        // 缺失原因只由当前前缀证据决定：不读取整局有无样本，也不区分该区域是否
        // 在未来才出现。
        let missing_reason = if !samples.is_empty() {
            None
        } else if !evidence.is_empty() {
            Some("prefix_has_no_state_samples".to_string())
        } else {
            Some("prefix_has_no_identity_evidence".to_string())
        };
        Ok(ContextZoneProjection {
            index,
            entity_ids,
            state,
            mapping_version,
            identity_source,
            evidence,
            samples,
            observed_range,
            missing_reason,
        })
    }

    /// 区域冲突判定：同一实体在前缀内映射到不同 index 即为冲突。
    ///
    /// 前缀之外的证据（`receipt.within` 不满足）不是冲突输入，必须在这里直接跳过，
    /// 不能只依赖调用方预先过滤；跳过后仍按唯一实体去重，每个实体只扫描一次其绑定
    /// 列表。返回 `(是否冲突, 扫描实体数)`，扫描数只统计实际参与判定的可见实体。
    fn zone_conflicted(
        &self,
        index: usize,
        evidence: &[ContextZoneEvidenceInput],
        prefix_t_s: f64,
        prefix_record_index: u64,
    ) -> (bool, usize) {
        let mut seen = BTreeSet::new();
        let mut scanned = 0_usize;
        for item in evidence {
            if !item.receipt.within(prefix_t_s, prefix_record_index) {
                continue;
            }
            if !seen.insert(item.entity_id) {
                continue;
            }
            scanned += 1;
            let conflicted = self
                .zone_bindings
                .get(&item.entity_id)
                .is_some_and(|bindings| {
                    bindings.iter().any(|binding| {
                        binding.index != index
                            && binding.receipt.within(prefix_t_s, prefix_record_index)
                    })
                });
            if conflicted {
                return (true, scanned);
            }
        }
        (false, scanned)
    }

    /// 当前前缀可见的消耗品激活安全视图。
    ///
    /// 调用方应遍历该列表，而不是整局 `consumables`：后者含未来激活，逐条查询状态
    /// 即使返回 `NotStarted` 也会暴露“未来存在这次激活”。返回值只含激活当时可知
    /// 字段，不含整局 `final_end_*`；旧产物没有采集回执，不属于未来证据，仍按语义
    /// 时刻纳入；新产物同时要求回执不越过前缀。
    pub fn visible_activations(
        &self,
        query: &ContextQuery,
    ) -> Result<Vec<ContextActivationView>, ContextViewError> {
        let (prefix_t_s, prefix_record_index) = query_prefix(query)?;
        Ok(self
            .consumables
            .iter()
            .filter(|activation| {
                activation.start_t_s <= prefix_t_s
                    && activation
                        .receipt
                        .is_none_or(|receipt| receipt.within(prefix_t_s, prefix_record_index))
            })
            .map(ContextConsumableInput::safe_view)
            .collect())
    }

    /// 消耗品在当前前缀的状态。
    ///
    /// 终止按“最早可见终止”处理；沉没必须发生在该次激活之后（同钟用回执包序判定，
    /// 缺序明确未知）；记录终点只有在达到终点的采集批次已可见时才可用；名义结束
    /// 带来源引用；整局 `final_end` 不参与判定。
    ///
    /// 激活回执尚未到达当前前缀时返回 [`ConsumableState::NotStarted`]（无字段、不带
    /// 未来激活元信息），而不是可被解读为“证据不足”的未知状态。
    pub fn consumable_state_at(
        &self,
        activation: &ContextActivationView,
        query: &ContextQuery,
    ) -> Result<ConsumableState, ContextViewError> {
        let (prefix_t_s, prefix_record_index) = query_prefix(query)?;
        if activation.start_t_s > prefix_t_s {
            return Ok(ConsumableState::NotStarted);
        }
        let Some(activation_receipt) = activation.receipt else {
            return Ok(ConsumableState::Unknown {
                reason: "activation_receipt_unavailable",
            });
        };
        if !activation_receipt.within(prefix_t_s, prefix_record_index) {
            // 该激活的采集回执尚未到达本前缀：按“尚未开始”返回，不携带任何未来
            // 激活元信息。
            return Ok(ConsumableState::NotStarted);
        }

        let mut termination: Option<(
            f64,
            u64,
            u32,
            ConsumableTerminationReason,
            ContextSourceRef,
        )> = None;
        let mut same_clock_unverified = false;
        for event in &self.events {
            if event.kind != "ship_destroyed" {
                continue;
            }
            if event.target_object_id.as_deref() != Some(activation.object_id.as_str()) {
                continue;
            }
            if !self.record_visible(event.t_s, event.receipt, query) {
                continue;
            }
            match event.t_s.total_cmp(&activation.start_t_s) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => {
                    let Some(destroyed) = event.receipt else {
                        same_clock_unverified = true;
                        continue;
                    };
                    if destroyed.record_index != activation_receipt.record_index {
                        // 不同包：包号顺序已知，即使子序缺失也能判定。
                        if destroyed.record_index < activation_receipt.record_index {
                            continue;
                        }
                    } else if destroyed.sub_index_unverified
                        || activation_receipt.sub_index_unverified
                    {
                        // 同一包的同一包内序缺失：不能判先后，明确未知。
                        same_clock_unverified = true;
                        continue;
                    } else if destroyed.sub_index <= activation_receipt.sub_index {
                        continue;
                    }
                }
                std::cmp::Ordering::Greater => {}
            }
            let (receipt_index, receipt_sub) = event
                .receipt
                .map_or((0, 0), |receipt| (receipt.record_index, receipt.sub_index));
            let candidate = (
                event.t_s,
                receipt_index,
                receipt_sub,
                ConsumableTerminationReason::ShipDestroyed,
                event.source_ref.clone(),
            );
            if termination.as_ref().is_none_or(|current| {
                (candidate.0, candidate.1, candidate.2) < (current.0, current.1, current.2)
            }) {
                termination = Some(candidate);
            }
        }

        let mut recorded_end_unavailable = false;
        if activation.nominal_end_t_s > self.recorded_end_t_s && self.recorded_end_t_s <= prefix_t_s
        {
            match self.recorded_end_receipt {
                Some(receipt) if receipt.within(prefix_t_s, prefix_record_index) => {
                    let candidate = (
                        self.recorded_end_t_s,
                        receipt.record_index,
                        receipt.sub_index,
                        ConsumableTerminationReason::RecordedEnd,
                        ContextSourceRef::manifest("recorded_end_receipt"),
                    );
                    if termination.as_ref().is_none_or(|current| {
                        (candidate.0, candidate.1, candidate.2) < (current.0, current.1, current.2)
                    }) {
                        termination = Some(candidate);
                    }
                }
                _ => recorded_end_unavailable = true,
            }
        }

        if activation.nominal_end_t_s <= prefix_t_s
            && termination
                .as_ref()
                .is_none_or(|current| activation.nominal_end_t_s <= current.0)
        {
            return Ok(ConsumableState::Expired {
                t_s: activation.nominal_end_t_s,
                source_ref: activation.nominal_end_source_ref.clone(),
            });
        }
        if let Some((t_s, _, _, reason, source_ref)) = termination {
            return Ok(ConsumableState::Terminated {
                reason,
                t_s,
                source_ref,
            });
        }
        if same_clock_unverified {
            return Ok(ConsumableState::Unknown {
                reason: "same_clock_order_unverified",
            });
        }
        if recorded_end_unavailable {
            return Ok(ConsumableState::Unknown {
                reason: "recorded_end_receipt_unavailable",
            });
        }
        Ok(ConsumableState::Unknown {
            reason: "prefix_has_no_termination_evidence",
        })
    }

    fn visible_result_batch(&self, prefix_t_s: f64, prefix_record_index: u64) -> Option<BatchKey> {
        let batch = self.result.batch?;
        (batch.t_s() <= prefix_t_s && batch.record_index() <= prefix_record_index).then_some(batch)
    }

    fn visible_playback_result(&self, prefix_t_s: f64) -> Option<f64> {
        let playback = self.result.playback_t_s?;
        (playback <= prefix_t_s).then_some(playback)
    }

    /// 记录的可见性：采集回执与语义时刻都必须不越过前缀。
    fn record_visible(
        &self,
        t_s: f64,
        receipt: Option<PacketReceipt>,
        query: &ContextQuery,
    ) -> bool {
        match receipt {
            Some(receipt) => {
                t_s <= query.key.t_s() && receipt.within(query.key.t_s(), query.key.record_index())
            }
            None => self.legacy_time_visible(t_s, query),
        }
    }

    /// 旧包（无回执）的保守裁剪。
    ///
    /// `WholePublished + Both` 只在结果已可见时允许 `t_s ≤ P`；`Tail` 与“结果尚未
    /// 可见”的历史一律严格小于 `P`。已声明但尚未到达的分析结果批次不得被播放秒
    /// 视为已可见结果。
    fn legacy_time_visible(&self, t_s: f64, query: &ContextQuery) -> bool {
        match query.as_of {
            ContextAsOf::WholePublished => {
                let result_available = match self.result.batch {
                    Some(_) => self
                        .visible_result_batch(query.key.t_s(), query.key.record_index())
                        .is_some(),
                    None => self.visible_playback_result(query.key.t_s()).is_some(),
                };
                if query.phase == ReadingPhase::Tail || !result_available {
                    t_s < query.key.t_s()
                } else {
                    t_s <= query.key.t_s()
                }
            }
            ContextAsOf::Batch | ContextAsOf::Snapshot => t_s < query.key.t_s(),
        }
    }
}

fn query_prefix(query: &ContextQuery) -> Result<(f64, u64), ContextViewError> {
    if !query.key.t_s().is_finite() || query.key.t_s() < 0.0 {
        return Err(ContextViewError::InvalidQuery {
            field: "prefix_t_s",
        });
    }
    if query.as_of == ContextAsOf::Snapshot && query.key.record_index() != MAX_RECORD_INDEX {
        return Err(ContextViewError::InvalidQuery {
            field: "snapshot_record_index",
        });
    }
    Ok((query.key.t_s(), query.key.record_index()))
}

fn event_phase_decision(
    event: &ContextEventInput,
    result_batch: Option<BatchKey>,
    batch_hidden: bool,
    playback_result: Option<f64>,
) -> PhaseDecision {
    if event.receipt.is_some() {
        if let Some(batch) = result_batch {
            return match event
                .receipt
                .map(|receipt| receipt.record_index > batch.record_index())
            {
                Some(true) => PhaseDecision::Tail,
                _ => PhaseDecision::Battle,
            };
        }
        if batch_hidden {
            // 结果批次已声明但尚未到达该前缀：可见事件必然早于结果。不得改用播放秒
            // 绕过已知批次。
            return PhaseDecision::Battle;
        }
        return match playback_result {
            Some(result_t_s) => phase_from_seconds(event.t_s, result_t_s),
            None => PhaseDecision::Battle,
        };
    }
    // 旧包无记录轴：只能按秒保守分期，结果同钟 → 阶段未知。
    if let Some(batch) = result_batch {
        return phase_from_seconds(event.t_s, batch.t_s());
    }
    if batch_hidden {
        // 已知批次但尚未到达：旧包没有记录轴，无法用批次记录号判定，也不借用播放秒。
        return PhaseDecision::Unverified;
    }
    match playback_result {
        Some(result_t_s) => phase_from_seconds(event.t_s, result_t_s),
        None => PhaseDecision::Battle,
    }
}

fn phase_from_seconds(t_s: f64, result_t_s: f64) -> PhaseDecision {
    match t_s.total_cmp(&result_t_s) {
        std::cmp::Ordering::Less => PhaseDecision::Battle,
        std::cmp::Ordering::Greater => PhaseDecision::Tail,
        std::cmp::Ordering::Equal => PhaseDecision::Unverified,
    }
}

fn validate_receipt(
    stream: &'static str,
    index: usize,
    receipt: PacketReceipt,
    sign: ReceiptSign,
) -> Result<(), ContextInputError> {
    if receipt.record_index == 0 {
        return Err(ContextInputError::ZeroRecordIndex { stream, index });
    }
    if receipt.record_index > MAX_RECORD_INDEX {
        return Err(ContextInputError::RecordIndexOutOfRange { stream, index });
    }
    if !receipt.t_s.is_finite() {
        return Err(ContextInputError::NonFiniteReceiptTime { stream, index });
    }
    // 负值只允许真实开局／零时钟创建证据；普通事件、比分样本与消耗品激活不得
    // 借用负回执。
    if receipt.t_s < 0.0 && sign == ReceiptSign::NonNegative {
        return Err(ContextInputError::NegativeReceiptTime { stream, index });
    }
    Ok(())
}

fn checked_sub_index(stream: &'static str, index: usize) -> Result<u32, ContextInputError> {
    u32::try_from(index).map_err(|_| ContextInputError::SubIndexOutOfRange { stream, index })
}

fn zone_observed_range(samples: &[ContextZoneStateSampleInput]) -> Option<ContextObservedRange> {
    Some(ContextObservedRange {
        start_t_s: samples.first()?.t_s,
        end_t_s: samples.last()?.t_s,
    })
}

fn missing_reason_for_layer(availability: Availability, reason: Option<&str>) -> String {
    match availability {
        Availability::Available => "no_state_samples".to_string(),
        Availability::Partial => reason.unwrap_or("state_layer_partial").to_string(),
        Availability::Unavailable => reason.unwrap_or("state_layer_unavailable").to_string(),
        Availability::Unknown => reason.unwrap_or("state_layer_unknown").to_string(),
    }
}

fn order_state_of(
    events: &[ContextEventInput],
    scores: &[ContextScoreTrackInput],
    zones: &[ContextZoneInput],
    consumables: &[ContextConsumableInput],
) -> ContextOrderState {
    let mut with_receipt = 0_usize;
    let mut total = events.len();
    with_receipt += events
        .iter()
        .filter(|event| event.receipt.is_some())
        .count();
    for track in scores {
        total += track.samples.len() + usize::from(track.opening.is_some());
        with_receipt += usize::from(track.opening.is_some())
            + track
                .samples
                .iter()
                .filter(|sample| sample.receipt.is_some())
                .count();
    }
    for zone in zones {
        total += zone.samples.len() + zone.evidence.len();
        with_receipt += zone
            .samples
            .iter()
            .filter(|sample| sample.receipt.is_some())
            .count()
            + zone.evidence.len();
    }
    for activation in consumables {
        total += 1;
        with_receipt += usize::from(activation.receipt.is_some());
    }
    if total == 0 || with_receipt == 0 {
        ContextOrderState::Unverified
    } else if with_receipt == total {
        ContextOrderState::Verified
    } else {
        ContextOrderState::Mixed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(field: &str, index: u64, sub: u32) -> ContextSourceRef {
        ContextSourceRef {
            source_stream: "dataset.chunk.events".to_string(),
            index,
            field: field.to_string(),
            sub_index: sub,
        }
    }

    #[test]
    fn context_id_is_stable_and_distinguishes_same_time_events() {
        let first = context_event_id("source", &source("BattleEvent", 7, 0));
        let same = context_event_id("source", &source("BattleEvent", 7, 0));
        let second = context_event_id("source", &source("BattleEvent", 7, 1));
        assert_eq!(first, same);
        assert_ne!(first, second);
        assert!(first.starts_with(CONTEXT_ID_PREFIX));
        assert_eq!(first.len(), CONTEXT_ID_PREFIX.len() + 64);
    }

    #[test]
    fn context_id_encoding_is_not_ambiguous_across_fields() {
        // 长度前缀 + 固定宽度整数：拼字段不能制造同一字节流。
        let left = context_event_id("s", &source("ab", 1, 0));
        let right = context_event_id("s", &source("a", 0x0062_0000_0000_0001, 0));
        assert_ne!(left, right);
        let shifted = context_event_id("s", &source("a", 1, 0));
        assert_ne!(left, shifted);
    }

    #[test]
    fn source_id_is_length_prefixed_in_the_identity_hash() {
        // 混合拼接反例：不同 source_id 长度 + 引用不能拼出同一字节流。
        let first = context_event_id("ab", &source("c", 1, 0));
        let second = context_event_id("a", &source("bc", 1, 0));
        assert_ne!(first, second);
        let third = context_event_id("", &source("", 0, 0));
        let fourth = context_event_id("0", &source("", 0, 0));
        assert_ne!(third, fourth);
    }

    #[test]
    fn receipt_within_requires_both_time_and_record() {
        let receipt = PacketReceipt {
            t_s: 10.0,
            record_index: 5,
            sub_index: 0,
            sub_index_unverified: false,
        };
        assert!(receipt.within(11.0, 5));
        assert!(!receipt.within(11.0, 4));
        assert!(receipt.within(10.0, 5));
        assert!(!receipt.within(9.0, u64::MAX));
        // 时钟回退／包号超前：只满足时间条件不能算已到达。
        assert!(!receipt.within(20.0, 4));
        assert!(receipt.within(20.0, 5));
    }

    #[test]
    fn missing_sub_index_deserializes_to_zero_and_marks_unverified() {
        let missing: PacketReceipt =
            serde_json::from_value(serde_json::json!({ "t_s": 1.0, "record_index": 2 }))
                .expect("缺 sub_index 必须可降级读入");
        assert_eq!(missing.sub_index, 0);
        assert!(missing.sub_index_unverified);
        let explicit: PacketReceipt = serde_json::from_value(serde_json::json!({
            "t_s": 1.0,
            "record_index": 2,
            "sub_index": 0
        }))
        .expect("显式 0 合法");
        assert_eq!(explicit.sub_index, 0);
        assert!(!explicit.sub_index_unverified);
    }

    fn empty_context_input() -> ContextInput {
        ContextInput {
            rules_version: CONTEXT_INPUT_RULES_VERSION.to_string(),
            source_id: "unit-source".to_string(),
            events: Vec::new(),
            scores: Vec::new(),
            zones: Vec::new(),
            consumables: Vec::new(),
            result: ContextResultInput {
                batch: None,
                batch_source_ref: None,
                playback_t_s: None,
                playback_source_ref: None,
                state: ContextResultState::Absent,
                truncated_at: None,
            },
            recorded_end_t_s: 0.0,
            recorded_end_receipt: None,
            recording_end_reason: "packet_stream_ended".to_string(),
            order_state: ContextOrderState::Unverified,
            zone_bindings: BTreeMap::new(),
        }
    }

    fn evidence_item(entity_id: u32, receipt: PacketReceipt) -> ContextZoneEvidenceInput {
        ContextZoneEvidenceInput {
            entity_id,
            index: 2,
            receipt,
            source_ref: ContextSourceRef::dto(
                "dataset.chunk.state_layers.capture_zones",
                0,
                "CaptureZone.identity.evidence",
                0,
            ),
        }
    }

    #[test]
    fn zone_conflict_scan_visits_each_entity_once() {
        let mut input = empty_context_input();
        input.zone_bindings.insert(
            900,
            vec![ZoneBinding {
                index: 1,
                receipt: PacketReceipt {
                    t_s: 5.0,
                    record_index: 3,
                    sub_index: 0,
                    sub_index_unverified: false,
                },
            }],
        );
        let duplicate = evidence_item(
            900,
            PacketReceipt {
                t_s: 5.0,
                record_index: 3,
                sub_index: 1,
                sub_index_unverified: false,
            },
        );
        let evidence = vec![duplicate; 40];
        let (conflicted, scanned) = input.zone_conflicted(2, &evidence, 10.0, 100);
        assert!(conflicted, "同一实体映射到不同 index 必须冲突");
        assert_eq!(scanned, 1, "重复映射证据不得重复扫描");

        let (no_conflict, scanned_same_index) = input.zone_conflicted(1, &evidence, 10.0, 100);
        assert!(!no_conflict, "同一 index 不构成冲突");
        assert_eq!(scanned_same_index, 1);

        let future = vec![
            evidence_item(
                900,
                PacketReceipt {
                    t_s: 50.0,
                    record_index: 40,
                    sub_index: 0,
                    sub_index_unverified: false,
                },
            );
            40
        ];
        let (future_conflict, future_scanned) = input.zone_conflicted(2, &future, 10.0, 100);
        assert!(!future_conflict, "未来证据不得参与当前冲突判定");
        assert_eq!(
            future_scanned, 0,
            "未来证据不作为冲突输入，也不计入扫描实体数"
        );
    }
}
