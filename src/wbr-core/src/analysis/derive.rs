//! D28 TP15.1：按事实集合的纯核心归约与前缀／窗口查询。
//!
//! 本模块**不是** `wbr.analysis/v2` wire 合同：类型只在核心内部与测试使用，
//! 不写入包，也不改变 v1 事实格式。派生结果只说明所选账本可归约，
//! 不说明通道完整；未知、冲突与真实零分别保存。
//!
//! 入口纪律：
//! - 派生只接受 [`VerifiedInput`]：该类型没有公开构造器，只能由
//!   [`VerifiedInput::verify`] 用显式 roster／本舰／记录终点上下文重新校验完整输入得到。
//!   v1 的 `ValidatedAnalysis` 是公开字段结构，不能当不可伪造凭证。
//! - 事实选择 [`SourceSelection`] 绑定单一已验证输入与 `source_id`；跨来源并集拒绝，
//!   同源重叠事实只计一次。归约从原始事实与支持锚点重建，不对既有样本数字求和。
//! - 累计按 `(category, weapon)` 各自保留前后事实与支持区间；类别端点是
//!   「已观察键和」并附带全部组成键端点。
//! - `battle`／`tail` 只是**通知阶段**，按 `available_at` 的 `record_index` 划分；
//!   跨结果批次的支持保留为 `CrossesStage` 未知，不按比例分摊。
//! - 预算：`JSON`／事实数上限由 v1 校验承担；派生样本预算只计本模块生成的样本，
//!   到达上限时整批原子中止并报告首个未完成批次，不截断半批。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::analysis::{
    AnalysisEnvelope, AnalysisPayload, AnalysisValidationError, Channel, ChannelAvailability,
    EvidenceFact, FactKind, MAX_RECORD_INDEX, Stamp, StatCategory, StatisticState,
    ValidationContext,
};

/// 派生算法规则版本。提案值，尚未冻结为 wire 合同。
pub const RULES_VERSION: &str = "wbr.analysis.rules.1";
/// 默认派生样本预算。工程建议，不是产品承诺。
pub const DEFAULT_MAX_SAMPLES: usize = 65_536;

const FAMILIES: [MetricFamily; 9] = [
    MetricFamily::IncomingEvents,
    MetricFamily::OutgoingEvents,
    MetricFamily::EnemyCumulative,
    MetricFamily::SpotCumulative,
    MetricFamily::AgroCumulative,
    MetricFamily::HpReadings,
    MetricFamily::RegeneratedHealth,
    MetricFamily::RegenerationPool,
    MetricFamily::MaxHp,
];

const CHANNELS: [Channel; 9] = [
    Channel::DamageReceived,
    Channel::CumulativeEnemy,
    Channel::CumulativeSpot,
    Channel::CumulativeAgro,
    Channel::Hp,
    Channel::MaxHp,
    Channel::RegeneratedHealth,
    Channel::RegenerationHealth,
    Channel::BattleResult,
];

// ---------------------------------------------------------------------------
// 时间与窗口
// ---------------------------------------------------------------------------

/// 受校验的批次键：`t_s` 有限，`-0.0` 规范化为 `+0.0`。
///
/// `PartialEq`／`Eq`／`Ord` 全部使用同一 `total_cmp`；`record_index` 必须可安全表示为
/// JavaScript 整数。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct BatchKey {
    t_s: f64,
    record_index: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TimeError {
    #[error("时间不是有限值")]
    NonFinite,
    #[error("记录序号超出 JavaScript 安全整数")]
    RecordIndexOutOfRange,
}

impl BatchKey {
    pub fn new(t_s: f64, record_index: u64) -> Result<Self, TimeError> {
        if !t_s.is_finite() {
            return Err(TimeError::NonFinite);
        }
        if record_index > MAX_RECORD_INDEX {
            return Err(TimeError::RecordIndexOutOfRange);
        }
        Ok(Self {
            t_s: normalize_zero(t_s),
            record_index,
        })
    }

    pub fn t_s(self) -> f64 {
        self.t_s
    }

    pub fn record_index(self) -> u64 {
        self.record_index
    }
}

impl PartialEq for BatchKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for BatchKey {}

impl Ord for BatchKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.t_s
            .total_cmp(&other.t_s)
            .then(self.record_index.cmp(&other.record_index))
    }
}

impl PartialOrd for BatchKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 左开右闭的查询窗口 `(start_t_s, end_t_s]`。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Window {
    start_t_s: f64,
    end_t_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    #[error("窗口时间不是有限值")]
    NonFinite,
    #[error("窗口必须满足 start < end")]
    Empty,
}

impl Window {
    pub fn new(start_t_s: f64, end_t_s: f64) -> Result<Self, WindowError> {
        if !start_t_s.is_finite() || !end_t_s.is_finite() {
            return Err(WindowError::NonFinite);
        }
        if start_t_s >= end_t_s {
            return Err(WindowError::Empty);
        }
        Ok(Self {
            start_t_s: normalize_zero(start_t_s),
            end_t_s: normalize_zero(end_t_s),
        })
    }

    pub fn start_t_s(self) -> f64 {
        self.start_t_s
    }

    pub fn end_t_s(self) -> f64 {
        self.end_t_s
    }

    fn contains_point(self, t_s: f64) -> bool {
        self.start_t_s < t_s && t_s <= self.end_t_s
    }

    fn contains_interval(self, start: BatchKey, end: BatchKey) -> bool {
        start.t_s >= self.start_t_s && end.t_s <= self.end_t_s
    }

    fn intersects_interval(self, start: BatchKey, end: BatchKey) -> bool {
        end.t_s > self.start_t_s && start.t_s < self.end_t_s
    }
}

// ---------------------------------------------------------------------------
// 基础输出类型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Battle,
    Tail,
}

impl Phase {
    /// 预算计数索引；只供只读规模统计，不改变阶段判定。
    pub(crate) const fn budget_index(self) -> usize {
        match self {
            Self::Battle => 0,
            Self::Tail => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportKind {
    Point,
    Between,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SupportInterval {
    /// `None` 表示首次观察前未知；不是开局 0。
    pub start: Option<BatchKey>,
    /// `None` 表示最后一个端点之后未知。
    pub end: Option<BatchKey>,
    pub kind: SupportKind,
}

impl SupportInterval {
    fn point(at: BatchKey) -> Self {
        Self {
            start: Some(at),
            end: Some(at),
            kind: SupportKind::Point,
        }
    }

    fn between(start: BatchKey, end: BatchKey) -> Self {
        Self {
            start: Some(start),
            end: Some(end),
            kind: SupportKind::Between,
        }
    }

    fn open_start(end: BatchKey) -> Self {
        Self {
            start: None,
            end: Some(end),
            kind: SupportKind::Between,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    FirstObserved,
    NewWeaponObserved,
    ResetObserved,
    OpenStart,
    OpenEnd,
    CrossesWindow,
    CrossesStage,
    MissingChannel,
    AmbiguousDirection,
    NonComparable,
    ArithmeticOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    CumulativeDecrease,
    RegenerationDecrease,
    InvalidResetState,
    AmbiguousDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleStatus {
    Known,
    Unknown(UnknownReason),
    Conflict(ConflictKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageDirection {
    Incoming,
    Outgoing,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SampleKind {
    DamageReceived {
        direction: DamageDirection,
        actor: Option<String>,
        target: Option<String>,
    },
    CumulativeDelta {
        category: StatCategory,
        weapon: String,
    },
    HpChange {
        previous: Stamp,
        current: Stamp,
    },
    RegenerationDelta,
    RegenerationPoolRead,
    MaxHpRead,
    ResultBoundary,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricSample {
    pub id: String,
    pub kind: SampleKind,
    pub available_at: BatchKey,
    pub support: SupportInterval,
    pub facts: Vec<String>,
    pub phase: Phase,
    pub status: SampleStatus,
    /// 计入值；`Unknown`／`Conflict` 为 `None`，避免未知或负值混入普通账本。
    pub value: Option<f64>,
    /// 原始观察值（HP 差值可负）；不等于可计入值。
    pub observed: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnknownSupport {
    pub support: SupportInterval,
    pub reason: UnknownReason,
    pub facts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricFamily {
    IncomingEvents,
    OutgoingEvents,
    EnemyCumulative,
    SpotCumulative,
    AgroCumulative,
    HpReadings,
    RegeneratedHealth,
    RegenerationPool,
    MaxHp,
}

impl MetricFamily {
    /// 预算计数索引；与私有 `FAMILIES` 顺序一致，只供只读规模统计。
    pub(crate) const fn budget_index(self) -> usize {
        match self {
            Self::IncomingEvents => 0,
            Self::OutgoingEvents => 1,
            Self::EnemyCumulative => 2,
            Self::SpotCumulative => 3,
            Self::AgroCumulative => 4,
            Self::HpReadings => 5,
            Self::RegeneratedHealth => 6,
            Self::RegenerationPool => 7,
            Self::MaxHp => 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricUnit {
    Damage,
    Health,
    Events,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricStatus {
    /// 所选账本可归约；**不代表通道完整或覆盖闭合**。
    /// 读数族（maxHP／恢复池）以本状态表示有可读读数，`value` 仍为 `None`。
    Known,
    /// 有可计入值与未知区间。
    Partial,
    /// 有冲突；可计入值（若有）仍单独保留。
    Conflict,
    /// 没有可计入样本；`value` 必须是 `None`，不能用 0 冒充。
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricScope {
    WholeBattle,
    Window(Window),
}

/// 类别端点：已观察键的和，附带全部组成键端点。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CumulativeEndpoint {
    pub value: f64,
    pub at: BatchKey,
    pub components: Vec<KeyEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyEndpoint {
    pub category: StatCategory,
    pub weapon: String,
    pub value: f64,
    pub at: BatchKey,
    pub fact: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HpAnchor {
    pub fact: String,
    pub at: BatchKey,
    pub value: f64,
    /// 相对当前窗口末读数／窗口末端的秒数；不可得时为 `None`。
    pub age_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HpBoundary {
    /// 窗口前最后读数到窗口内最后读数的净差，可为负；不并入 `value`。
    pub change: f64,
    pub previous: HpAnchor,
    pub current: HpAnchor,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DerivedMetric {
    pub id: String,
    pub family: MetricFamily,
    pub unit: MetricUnit,
    pub scope: MetricScope,
    pub phase: Phase,
    pub value: Option<f64>,
    pub status: MetricStatus,
    pub samples: Vec<String>,
    pub facts: Vec<String>,
    pub support: Vec<SupportInterval>,
    pub unknown: Vec<UnknownSupport>,
    pub endpoint: Option<CumulativeEndpoint>,
    /// 仅 HP／读数族：读数锚点（不做求和）。
    pub anchors: Vec<HpAnchor>,
    /// 仅 HP：窗口前锚点到窗口内末锚点，不并入 `value`。
    pub boundary: Option<HpBoundary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageClaim {
    Bounded,
    ObservedNotifications,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChannelCoverage {
    pub channel: Channel,
    pub phase: Phase,
    pub claim: CoverageClaim,
    pub first: Option<BatchKey>,
    pub last: Option<BatchKey>,
    /// `false` 表示首次观察前未知；累计通道恒为 `false`。
    pub closed_start: bool,
    /// `false` 表示最后端点之后未知；不从记录终点推断不变。
    pub closed_end: bool,
    pub support: Vec<SupportInterval>,
    pub unknown: Vec<UnknownSupport>,
    pub endpoint: Option<CumulativeEndpoint>,
    pub observations: u32,
    pub conflicts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeriveDiagnosticCode {
    /// 该前缀内没有可见观察的通道；不代表整场永久缺失。
    MissingChannel,
    /// 该前缀内没有可见结果通知；不代表整场没有结算。
    MissingBattleResult,
    ObservationLimited,
    CumulativeReset,
    RegenerationDecrease,
    AmbiguousDirection,
    BudgetTruncated,
    /// 可计入和或类别端点算术溢出；不静默变 `null`。
    ArithmeticOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeriveDiagnostic {
    pub code: DeriveDiagnosticCode,
    pub channel: Option<Channel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BudgetUsage {
    pub samples: usize,
    pub facts: usize,
    pub batches: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// 预算计数语义：
/// - `max_facts`／`max_batches` 是事实与批次硬上限，超限整体拒绝；
/// - `max_samples` 在批次边界用「该批事实数」作为样本数上界做原子预留，可能比实际生成样本更早停止；
/// - 首值、键快照与观察记录不消耗样本额度，其增长由事实与批次硬上限约束。
pub struct DerivationBudget {
    /// 样本数上限；到达时在批次边界原子中止。
    pub max_samples: usize,
    /// 事实数硬上限；超过整体拒绝。
    pub max_facts: usize,
    /// 批次数硬上限；超过整体拒绝。
    pub max_batches: usize,
}

impl Default for DerivationBudget {
    fn default() -> Self {
        Self {
            max_samples: DEFAULT_MAX_SAMPLES,
            max_facts: crate::analysis::MAX_FACTS,
            max_batches: crate::analysis::MAX_FACTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionBudget {
    pub max_facts: usize,
}

impl Default for SelectionBudget {
    fn default() -> Self {
        Self {
            max_facts: crate::analysis::MAX_FACTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricSpec {
    pub family: MetricFamily,
    pub prefix: BatchKey,
    pub phase: Phase,
    pub window: Option<Window>,
}

impl MetricSpec {
    pub fn whole(family: MetricFamily, prefix: BatchKey, phase: Phase) -> Self {
        Self {
            family,
            prefix,
            phase,
            window: None,
        }
    }

    pub fn windowed(family: MetricFamily, prefix: BatchKey, phase: Phase, window: Window) -> Self {
        Self {
            family,
            prefix,
            phase,
            window: Some(window),
        }
    }
}

// ---------------------------------------------------------------------------
// 已校验输入
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("缺少本舰对象上下文")]
    MissingSelfObject,
    #[error("缺少记录终点上下文")]
    MissingRecordedEnd,
    #[error("派生上下文与已校验输入不一致")]
    InvalidContext,
    #[error("分析输入校验失败")]
    Validation(#[from] AnalysisValidationError),
}

/// 私有不可伪造的已验证输入。字段私有，只由 [`VerifiedInput::verify`] 构造。
pub struct VerifiedInput {
    envelope: AnalysisEnvelope,
    self_object_id: String,
    recorded_end_s: f64,
    result_batch: Option<BatchKey>,
    input_digest: String,
}

impl VerifiedInput {
    /// 用显式 roster／本舰／记录终点重新校验完整输入。
    ///
    /// 不接收 `ValidatedAnalysis`：其公开字段可被修改或直接构造，不能当验证凭证。
    /// 这里额外核对事实批次键单调与结果边界一致，校验失败一律 fail-closed。
    pub fn verify(
        payload: &AnalysisPayload,
        context: &ValidationContext<'_>,
    ) -> Result<Self, InputError> {
        let self_object_id = context
            .self_object_id
            .ok_or(InputError::MissingSelfObject)?;
        let recorded_end_s = context
            .recorded_end_s
            .ok_or(InputError::MissingRecordedEnd)?;
        if !recorded_end_s.is_finite() || !context.object_ids.contains(self_object_id) {
            return Err(InputError::InvalidContext);
        }
        let validated = payload.validated(context)?;
        let result_batch = match validated.envelope.result_available_at {
            Some(stamp) => Some(
                BatchKey::new(stamp.t_s, stamp.record_index)
                    .map_err(|_| InputError::InvalidContext)?,
            ),
            None => None,
        };
        let mut previous: Option<BatchKey> = None;
        let mut first_result: Option<BatchKey> = None;
        for fact in &validated.envelope.facts {
            let key = BatchKey::new(fact.available_at.t_s, fact.available_at.record_index)
                .map_err(|_| InputError::InvalidContext)?;
            if previous.is_some_and(|last| last > key) {
                return Err(InputError::InvalidContext);
            }
            previous = Some(key);
            if fact.kind == FactKind::BattleResult {
                first_result.get_or_insert(key);
            }
        }
        if first_result != result_batch {
            return Err(InputError::InvalidContext);
        }
        let input_digest = compute_input_digest(
            &validated.envelope,
            self_object_id,
            recorded_end_s,
            result_batch,
            context.object_ids,
        )?;
        Ok(Self {
            envelope: validated.envelope,
            self_object_id: self_object_id.to_owned(),
            recorded_end_s,
            result_batch,
            input_digest,
        })
    }

    pub fn source_id(&self) -> &str {
        &self.envelope.source_id
    }

    /// 事实内容摘要；用于拒绝同 `source_id` 但内容不同的输入／派生混搭。
    pub(crate) fn input_digest(&self) -> &str {
        &self.input_digest
    }

    pub fn self_object_id(&self) -> &str {
        &self.self_object_id
    }

    pub fn recorded_end_s(&self) -> f64 {
        self.recorded_end_s
    }

    pub fn result_available_at(&self) -> Option<BatchKey> {
        self.result_batch
    }

    pub fn facts(&self) -> &[EvidenceFact] {
        &self.envelope.facts
    }

    pub fn channels(&self) -> &[ChannelAvailability] {
        &self.envelope.channels
    }
}

/// 完整已验证输入身份：整份 envelope（含 channel 状态、诊断等元数据）＋校验上下文。
///
/// 使用 serde 完整序列化并加长度前缀，避免手写字段遗漏或分隔串歧义；对象集合先排序，
/// 避免 `HashSet` 迭代顺序影响摘要。序列化失败按输入上下文错误 fail-closed。
#[derive(Serialize)]
struct InputDigestMaterial<'a> {
    version: &'static str,
    envelope: &'a AnalysisEnvelope,
    self_object_id: &'a str,
    recorded_end_s_bits: u64,
    result_t_s_bits: Option<u64>,
    result_record_index: Option<u64>,
    object_ids: Vec<&'a str>,
}

fn compute_input_digest(
    envelope: &AnalysisEnvelope,
    self_object_id: &str,
    recorded_end_s: f64,
    result_batch: Option<BatchKey>,
    object_ids: &HashSet<String>,
) -> Result<String, InputError> {
    let mut object_ids: Vec<&str> = object_ids.iter().map(String::as_str).collect();
    object_ids.sort_unstable();
    let material = InputDigestMaterial {
        version: "wbr.analysis.input.2",
        envelope,
        self_object_id,
        recorded_end_s_bits: recorded_end_s.to_bits(),
        result_t_s_bits: result_batch.map(|at| at.t_s().to_bits()),
        result_record_index: result_batch.map(BatchKey::record_index),
        object_ids,
    };
    let bytes = serde_json::to_vec(&material).map_err(|_| InputError::InvalidContext)?;
    let mut hasher = Sha256::new();
    hasher.update(b"wbr.analysis.input.2|");
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
    Ok(format!("sha256:{}", hex_full(&hasher.finalize())))
}

fn hex_full(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// ---------------------------------------------------------------------------
// 事实选择
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SelectionError {
    #[error("事实选择为空")]
    EmptySelection,
    #[error("事实选择包含未知事实")]
    UnknownFact,
    #[error("事实选择来自不同来源或伪造来源身份")]
    ForeignSource,
    #[error("事实选择超过预算")]
    BudgetExceeded,
}

/// 绑定单一已验证输入与 `source_id` 的事实选择。
pub struct SourceSelection<'a> {
    input: &'a VerifiedInput,
    source_id: String,
    ids: BTreeSet<String>,
    facts: Vec<&'a EvidenceFact>,
}

impl<'a> SourceSelection<'a> {
    /// 调用者必须显式声明来源身份；裸 ID 不能误选另一数据源。
    pub fn select(
        input: &'a VerifiedInput,
        source_id: &str,
        ids: &BTreeSet<String>,
        budget: &SelectionBudget,
    ) -> Result<Self, SelectionError> {
        if source_id != input.envelope.source_id {
            return Err(SelectionError::ForeignSource);
        }
        if ids.is_empty() {
            return Err(SelectionError::EmptySelection);
        }
        if ids.len() > budget.max_facts {
            return Err(SelectionError::BudgetExceeded);
        }
        let lookup: HashMap<&str, &'a EvidenceFact> = input
            .envelope
            .facts
            .iter()
            .map(|fact| (fact.id.as_str(), fact))
            .collect();
        let mut facts = Vec::with_capacity(ids.len());
        for id in ids {
            let fact = lookup
                .get(id.as_str())
                .copied()
                .ok_or(SelectionError::UnknownFact)?;
            facts.push(fact);
        }
        facts.sort_by_key(|fact| (fact.source.record_index, fact.source.sub_index));
        Ok(Self {
            input,
            source_id: source_id.to_owned(),
            ids: ids.clone(),
            facts,
        })
    }

    /// 同源并集：来源身份与完整事实内容一致、重叠事实只计一次；并集受选择预算约束。
    pub fn union(&self, other: &Self, budget: &SelectionBudget) -> Result<Self, SelectionError> {
        if !self.same_source(other) {
            return Err(SelectionError::ForeignSource);
        }
        let mut ids = self.ids.clone();
        ids.extend(other.ids.iter().cloned());
        if ids.len() > budget.max_facts {
            return Err(SelectionError::BudgetExceeded);
        }
        let mut facts: Vec<&'a EvidenceFact> = self
            .facts
            .iter()
            .chain(other.facts.iter())
            .copied()
            .collect();
        facts.sort_by_key(|fact| (fact.source.record_index, fact.source.sub_index));
        facts.dedup_by(|left, right| left.id == right.id);
        Ok(Self {
            input: self.input,
            source_id: self.source_id.clone(),
            ids,
            facts,
        })
    }

    /// 来源身份不依赖分配地址：同 `source_id`、同本舰／终点上下文且完整事实内容一致。
    fn same_source(&self, other: &Self) -> bool {
        self.source_id == other.source_id
            && self.input.self_object_id == other.input.self_object_id
            && self.input.recorded_end_s.to_bits() == other.input.recorded_end_s.to_bits()
            && self.input.result_batch == other.input.result_batch
            && self.input.envelope.facts == other.input.envelope.facts
    }

    pub fn ids(&self) -> &BTreeSet<String> {
        &self.ids
    }

    pub fn facts(&self) -> &[&'a EvidenceFact] {
        &self.facts
    }

    pub fn len(&self) -> usize {
        self.facts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }

    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn input(&self) -> &'a VerifiedInput {
        self.input
    }
}

// ---------------------------------------------------------------------------
// 归约内部结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct KeyState {
    value: f64,
    at: BatchKey,
    stamp: Stamp,
    fact: String,
    index: usize,
}

#[derive(Debug, Default)]
struct BuildState {
    cumulative: HashMap<(u8, String), KeyState>,
    category_seen: [bool; 3],
    hp: Option<KeyState>,
    regen: Option<KeyState>,
}

struct Reading {
    channel: Channel,
    at: BatchKey,
    fact: String,
    value: f64,
    phase: Phase,
}

struct Observation {
    channel: Channel,
    at: BatchKey,
    phase: Phase,
}

struct FirstObservation {
    channel: Channel,
    at: BatchKey,
    support: SupportInterval,
    reason: UnknownReason,
    fact: String,
    phase: Phase,
}

struct KeySnapshot {
    category: StatCategory,
    weapon: String,
    at: BatchKey,
    value: f64,
    fact: String,
}

struct Build {
    samples: Vec<MetricSample>,
    readings: Vec<Reading>,
    observations: Vec<Observation>,
    firsts: Vec<FirstObservation>,
    key_snapshots: Vec<KeySnapshot>,
    truncated_at: Option<BatchKey>,
    batches_processed: usize,
    regen_first_zero: Option<BatchKey>,
}

enum EndpointOutcome {
    Empty,
    Value(CumulativeEndpoint),
    /// 类别端点求和溢出；保留组成键事实，明确作为未知与诊断返回。
    Overflow(Vec<String>),
}

impl EndpointOutcome {
    fn endpoint(&self) -> Option<&CumulativeEndpoint> {
        match self {
            Self::Value(endpoint) => Some(endpoint),
            Self::Empty | Self::Overflow(_) => None,
        }
    }

    fn overflow_facts(&self) -> Option<&[String]> {
        match self {
            Self::Overflow(facts) => Some(facts),
            Self::Empty | Self::Value(_) => None,
        }
    }
}

struct MetricInput<'a> {
    samples: &'a [&'a MetricSample],
    readings: &'a [&'a Reading],
    firsts: &'a [&'a FirstObservation],
    endpoint: Option<&'a CumulativeEndpoint>,
    endpoint_overflow: Option<&'a [String]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarKind {
    Hp,
    Regenerated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowDecision {
    Include,
    Crossing,
    Exclude,
}

struct SampleDraft {
    id_key: String,
    kind: SampleKind,
    at: BatchKey,
    support: SupportInterval,
    facts: Vec<String>,
    status: SampleStatus,
    value: Option<f64>,
    observed: Option<f64>,
}

// ---------------------------------------------------------------------------
// 派生入口
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DerivationError {
    #[error("派生预算超限：需要 {needed}，允许 {allowed}")]
    BudgetExceeded { needed: usize, allowed: usize },
    #[error("样本不属于该派生：{0}")]
    UnknownSample(String),
}

/// 整局派生结果。字段私有，只由 [`derive`] 构造。
pub struct Derivation {
    source_id: String,
    input_digest: String,
    self_object_id: String,
    recorded_end_s: f64,
    result_batch: Option<BatchKey>,
    build: Build,
    summary: Vec<DerivedMetric>,
    coverage: Vec<ChannelCoverage>,
    diagnostics: Vec<DeriveDiagnostic>,
    budget: BudgetUsage,
}

impl Derivation {
    pub fn rules_version(&self) -> &'static str {
        RULES_VERSION
    }

    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    /// 生成该派生时绑定的事实内容摘要。
    pub(crate) fn input_digest(&self) -> &str {
        &self.input_digest
    }

    pub fn self_object_id(&self) -> &str {
        &self.self_object_id
    }

    pub fn recorded_end_s(&self) -> f64 {
        self.recorded_end_s
    }

    pub fn result_available_at(&self) -> Option<BatchKey> {
        self.result_batch
    }

    pub fn samples(&self) -> &[MetricSample] {
        &self.build.samples
    }

    pub fn summary(&self) -> &[DerivedMetric] {
        &self.summary
    }

    pub fn coverage(&self) -> &[ChannelCoverage] {
        &self.coverage
    }

    pub fn diagnostics(&self) -> &[DeriveDiagnostic] {
        &self.diagnostics
    }

    pub fn truncated_at(&self) -> Option<BatchKey> {
        self.build.truncated_at
    }

    pub fn budget(&self) -> BudgetUsage {
        self.budget
    }

    /// 只读规模计数：只统计既有派生结果，不重建样本、不归约、不改任何字段。
    ///
    /// 供阅读投影在构造前预估条目／引用槽／身份字节；调用方不得据此改写归约，
    /// 也不得把计数当成容量承诺。
    pub fn budget_counts(&self) -> DerivationCounts {
        let mut counts = DerivationCounts {
            facts: self.budget.facts,
            samples: self.build.samples.len(),
            readings: self.build.readings.len(),
            firsts: self.build.firsts.len(),
            ..DerivationCounts::default()
        };
        for sample in &self.build.samples {
            let Some(family) = sample_family(&sample.kind) else {
                continue;
            };
            let phase = sample.phase.budget_index();
            counts.phase_samples[phase][family] += 1;
            counts.phase_fact_refs[phase][family] += sample.facts.len();
        }
        counts
    }

    /// 只读窗口规模：复用归约的窗口判定，统计窗口内（含跨窗）样本、事实引用
    /// 与未知支持上界；不重建样本，不改变任何归约结果。
    pub fn window_scale(&self, window: Window) -> WindowScale {
        let mut scale = WindowScale::default();
        for sample in &self.build.samples {
            let Some(family) = sample_family(&sample.kind) else {
                continue;
            };
            let phase = sample.phase.budget_index();
            match window_decision(&sample.support, window) {
                WindowDecision::Include => {
                    scale.phase_samples[phase][family] += 1;
                    scale.phase_fact_refs[phase][family] += sample.facts.len();
                }
                WindowDecision::Crossing => {
                    // 跨窗样本仍进入样本／事实账本，并另计一份未知支持上界。
                    scale.phase_samples[phase][family] += 1;
                    scale.phase_fact_refs[phase][family] += sample.facts.len();
                    scale.phase_unknowns[phase][family] += 1;
                }
                WindowDecision::Exclude => {}
            }
        }
        scale
    }
}

/// 只读规模计数；`[phase][family]` 索引与 `Phase::budget_index`、
/// `MetricFamily::budget_index` 对齐。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DerivationCounts {
    pub facts: usize,
    pub samples: usize,
    pub readings: usize,
    pub firsts: usize,
    /// 每阶段每族匹配样本数。
    pub phase_samples: [[usize; 9]; 2],
    /// 每阶段每族样本身引用的事实数。
    pub phase_fact_refs: [[usize; 9]; 2],
}

/// 只读窗口规模；语义同 [`DerivationCounts`]，但只统计该窗口内（含跨窗）的样本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowScale {
    pub phase_samples: [[usize; 9]; 2],
    pub phase_fact_refs: [[usize; 9]; 2],
    /// 跨窗样本数；每个跨窗样本另产出一条未知支持。
    pub phase_unknowns: [[usize; 9]; 2],
}

pub fn derive(
    input: &VerifiedInput,
    budget: &DerivationBudget,
) -> Result<Derivation, DerivationError> {
    let facts = input.facts();
    if facts.len() > budget.max_facts {
        return Err(DerivationError::BudgetExceeded {
            needed: facts.len(),
            allowed: budget.max_facts,
        });
    }
    let batches = count_batches(facts);
    if batches > budget.max_batches {
        return Err(DerivationError::BudgetExceeded {
            needed: batches,
            allowed: budget.max_batches,
        });
    }
    let build = build_samples(
        input,
        None,
        None,
        None,
        SampleBudget::Truncate(Some(budget.max_samples)),
    )?;
    Ok(finish_derivation(input, build, facts.len()))
}

/// 按输入批次重建到 `until`（不含）的严格前缀派生。
///
/// `until` 只是候选范围：实际截断点取输入中第一个 `batch_key >= until` 的批次键，
/// 因此 `until` 未与真实批次键对齐时，`truncated_at()` 会回落到该批次键，调用方
/// 逐字段比较即可拒绝。本函数从不信任 wire 自报的截断位置或生成预算。
///
/// 前缀样本数超过 `budget.max_samples` 时返回预算错误，**不**用该预算截断前缀：
/// 把验证预算不足当成 wire 不一致会误判合法 partial。完整与修订既有路径不变。
pub(crate) fn derive_until(
    input: &VerifiedInput,
    budget: &DerivationBudget,
    until: BatchKey,
) -> Result<Derivation, DerivationError> {
    let facts = input.facts();
    if facts.len() > budget.max_facts {
        return Err(DerivationError::BudgetExceeded {
            needed: facts.len(),
            allowed: budget.max_facts,
        });
    }
    let batches = count_batches(facts);
    if batches > budget.max_batches {
        return Err(DerivationError::BudgetExceeded {
            needed: batches,
            allowed: budget.max_batches,
        });
    }
    let build = build_samples(
        input,
        None,
        None,
        Some(until),
        SampleBudget::Strict(budget.max_samples),
    )?;
    Ok(finish_derivation(input, build, facts.len()))
}

/// 由一次批次构建结果收尾；`derive` 与 [`derive_until`] 共用同一归约路径。
fn finish_derivation(input: &VerifiedInput, build: Build, facts: usize) -> Derivation {
    let (summary, coverage) = summarize(input, &build);
    let phases = group_phases(&summary, &coverage, input.result_batch);
    let diagnostics = diagnostics_for(
        &phases,
        input.result_batch.is_some(),
        build.truncated_at.is_some(),
    );
    let usage = BudgetUsage {
        samples: build.samples.len(),
        facts,
        batches: build.batches_processed,
    };
    Derivation {
        source_id: input.source_id().to_owned(),
        input_digest: input.input_digest().to_owned(),
        self_object_id: input.self_object_id().to_owned(),
        recorded_end_s: input.recorded_end_s(),
        result_batch: input.result_batch,
        build,
        summary,
        coverage,
        diagnostics,
        budget: usage,
    }
}

// ---------------------------------------------------------------------------
// 前缀／窗口查询
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct PhaseMetrics {
    pub phase: Phase,
    pub metrics: Vec<DerivedMetric>,
    /// 前缀级覆盖；窗口查询不按窗口裁剪覆盖。
    pub coverage: Vec<ChannelCoverage>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrefixView {
    pub available_at: Option<BatchKey>,
    pub prefix: BatchKey,
    pub result_visible: bool,
    pub phases: Vec<PhaseMetrics>,
    pub diagnostics: Vec<DeriveDiagnostic>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowView {
    pub available_at: Option<BatchKey>,
    pub prefix: BatchKey,
    pub window: Window,
    pub result_visible: bool,
    pub phases: Vec<PhaseMetrics>,
    pub diagnostics: Vec<DeriveDiagnostic>,
}

/// 只使用该前缀内的样本、读数、覆盖、诊断与端点重建视图。
pub fn view_prefix(derivation: &Derivation, prefix: BatchKey) -> PrefixView {
    let result = derivation.result_batch;
    let samples: Vec<&MetricSample> = derivation
        .build
        .samples
        .iter()
        .filter(|sample| sample.available_at <= prefix)
        .collect();
    let readings: Vec<&Reading> = derivation
        .build
        .readings
        .iter()
        .filter(|reading| reading.at <= prefix)
        .collect();
    let firsts: Vec<&FirstObservation> = derivation
        .build
        .firsts
        .iter()
        .filter(|first| first.at <= prefix)
        .collect();
    let result_visible = result.is_some_and(|at| at <= prefix);
    let mut phases = Vec::new();
    for phase in visible_phases(result_visible) {
        let phase_samples: Vec<&MetricSample> = samples
            .iter()
            .copied()
            .filter(|sample| sample.phase == phase)
            .collect();
        let phase_readings: Vec<&Reading> = readings
            .iter()
            .copied()
            .filter(|reading| reading.phase == phase)
            .collect();
        let phase_firsts: Vec<&FirstObservation> = firsts
            .iter()
            .copied()
            .filter(|first| first.phase == phase)
            .collect();
        let mut metrics = Vec::with_capacity(FAMILIES.len());
        for family in FAMILIES {
            let endpoint = if is_cumulative_family(family) {
                endpoint_for(
                    &derivation.build.key_snapshots,
                    result,
                    family_channel(family),
                    phase,
                    Some(prefix),
                )
            } else {
                EndpointOutcome::Empty
            };
            let metric_input = MetricInput {
                samples: &phase_samples,
                readings: &phase_readings,
                firsts: &phase_firsts,
                endpoint: endpoint.endpoint(),
                endpoint_overflow: endpoint.overflow_facts(),
            };
            metrics.push(metric_for(family, phase, None, &metric_input));
        }
        phases.push(PhaseMetrics {
            phase,
            metrics,
            coverage: coverage_for_phase(derivation, &phase_samples, &phase_firsts, phase, prefix),
        });
    }
    let available_at = last_visible_at(derivation, prefix);
    let diagnostics = diagnostics_for(
        &phases,
        result_visible,
        derivation
            .build
            .truncated_at
            .is_some_and(|truncated| truncated <= prefix),
    );
    PrefixView {
        available_at,
        prefix,
        result_visible,
        phases,
        diagnostics,
    }
}

/// 先应用前缀、再应用窗口；覆盖仍是前缀级，不把窗口外事实补进覆盖。
pub fn view_window(derivation: &Derivation, prefix: BatchKey, window: Window) -> WindowView {
    let result = derivation.result_batch;
    let samples: Vec<&MetricSample> = derivation
        .build
        .samples
        .iter()
        .filter(|sample| sample.available_at <= prefix)
        .collect();
    let readings: Vec<&Reading> = derivation
        .build
        .readings
        .iter()
        .filter(|reading| reading.at <= prefix)
        .collect();
    let firsts: Vec<&FirstObservation> = derivation
        .build
        .firsts
        .iter()
        .filter(|first| first.at <= prefix)
        .collect();
    let result_visible = result.is_some_and(|at| at <= prefix);
    let mut phases = Vec::new();
    for phase in visible_phases(result_visible) {
        let phase_samples: Vec<&MetricSample> = samples
            .iter()
            .copied()
            .filter(|sample| sample.phase == phase)
            .collect();
        let phase_readings: Vec<&Reading> = readings
            .iter()
            .copied()
            .filter(|reading| reading.phase == phase)
            .collect();
        let phase_firsts: Vec<&FirstObservation> = firsts
            .iter()
            .copied()
            .filter(|first| first.phase == phase)
            .collect();
        let mut metrics = Vec::with_capacity(FAMILIES.len());
        for family in FAMILIES {
            let metric_input = MetricInput {
                samples: &phase_samples,
                readings: &phase_readings,
                firsts: &phase_firsts,
                endpoint: None,
                endpoint_overflow: None,
            };
            metrics.push(metric_for(family, phase, Some(window), &metric_input));
        }
        phases.push(PhaseMetrics {
            phase,
            metrics,
            coverage: coverage_for_phase(derivation, &phase_samples, &phase_firsts, phase, prefix),
        });
    }
    let available_at = last_visible_at(derivation, prefix);
    let diagnostics = diagnostics_for(
        &phases,
        result_visible,
        derivation
            .build
            .truncated_at
            .is_some_and(|truncated| truncated <= prefix),
    );
    WindowView {
        available_at,
        prefix,
        window,
        result_visible,
        phases,
        diagnostics,
    }
}

/// 对单个来源内的事实选择做一次指标归约。
///
/// 选择缺少某键的前一事实时不猜测左端点：返回 `Unknown(OpenStart)` 并把该样本排除在
/// 可计入值之外；共享事实只按原始事实与支持锚点重建。
pub fn reduce_fact_set(set: &SourceSelection<'_>, spec: &MetricSpec) -> DerivedMetric {
    let build = build_samples(
        set.input,
        Some(set.ids()),
        Some(spec.prefix),
        None,
        SampleBudget::Truncate(None),
    )
    .expect("无样本预算截断的构建不会返回预算错误");
    let result = set.input.result_batch;
    let samples: Vec<&MetricSample> = build
        .samples
        .iter()
        .filter(|sample| sample.phase == spec.phase)
        .collect();
    let readings: Vec<&Reading> = build
        .readings
        .iter()
        .filter(|reading| reading.phase == spec.phase)
        .collect();
    let firsts: Vec<&FirstObservation> = build
        .firsts
        .iter()
        .filter(|first| first.phase == spec.phase)
        .collect();
    let endpoint = if spec.window.is_none() && is_cumulative_family(spec.family) {
        endpoint_for(
            &build.key_snapshots,
            result,
            family_channel(spec.family),
            spec.phase,
            None,
        )
    } else {
        EndpointOutcome::Empty
    };
    let metric_input = MetricInput {
        samples: &samples,
        readings: &readings,
        firsts: &firsts,
        endpoint: endpoint.endpoint(),
        endpoint_overflow: endpoint.overflow_facts(),
    };
    metric_for(spec.family, spec.phase, spec.window, &metric_input)
}

/// 按已选样本 ID 归约，供段级汇总使用。
///
/// 回原始事实重新构建后**只保留所选样本**，不把事实并集交给 `reduce_fact_set`：
/// 后者会补齐端点之间的所有样本，可能多算未选区间（如选 `(0,1]` 与 `(2,3]` 时
/// 额外生成 `(1,2]`）。所选样本的 readings 才参与 HP 锚点；`firsts` 与累计端点
/// 不进入段级汇总，避免把通道级首值／端点冒充该段贡献。
pub fn metric_from_samples(
    input: &VerifiedInput,
    sample_ids: &BTreeSet<String>,
    spec: &MetricSpec,
) -> Result<DerivedMetric, DerivationError> {
    let build = build_samples(
        input,
        None,
        Some(spec.prefix),
        None,
        SampleBudget::Truncate(None),
    )
    .expect("无样本预算截断的构建不会返回预算错误");
    let mut selected: Vec<&MetricSample> = Vec::with_capacity(sample_ids.len());
    let mut selected_facts: BTreeSet<String> = BTreeSet::new();
    for id in sample_ids {
        let sample = build
            .samples
            .iter()
            .find(|sample| &sample.id == id)
            .ok_or_else(|| DerivationError::UnknownSample(id.clone()))?;
        if sample.phase == spec.phase && sample_matches_family(spec.family, &sample.kind) {
            selected.push(sample);
            selected_facts.extend(sample.facts.iter().cloned());
        }
    }
    let readings: Vec<&Reading> = build
        .readings
        .iter()
        .filter(|reading| reading.phase == spec.phase && selected_facts.contains(&reading.fact))
        .collect();
    let metric_input = MetricInput {
        samples: &selected,
        readings: &readings,
        firsts: &[],
        endpoint: None,
        endpoint_overflow: None,
    };
    Ok(metric_for(
        spec.family,
        spec.phase,
        spec.window,
        &metric_input,
    ))
}

// ---------------------------------------------------------------------------
// 构建样本
// ---------------------------------------------------------------------------

/// 样本预算模式；两种模式都在批次边界用「该批事实数」做原子预留。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleBudget {
    /// 到达预算时在批次边界原子截断（`derive` 的既有语义）。
    Truncate(Option<usize>),
    /// 严格前缀重建：批次预留超过预算即返回预算错误，绝不截断前缀。
    Strict(usize),
}

/// 构建样本。
///
/// `exclusive_until` 是派生截断的候选范围（不含）：只处理批次键小于它的完整批次，
/// 并把第一个不小于它的批次键记为 `truncated_at`；该判断与样本预算一样发生在批次边界，
/// 不复制第二套批次分组。`budget` 决定超限行为：完整派生在批次边界截断，前缀重建则
/// 在构造该批样本**之前**返回预算错误（不能先建完前缀再检查，也不能把验证预算不足
/// 当作合法截断）。
fn build_samples(
    input: &VerifiedInput,
    filter: Option<&BTreeSet<String>>,
    prefix: Option<BatchKey>,
    exclusive_until: Option<BatchKey>,
    budget: SampleBudget,
) -> Result<Build, DerivationError> {
    let facts = input.facts();
    let result = input.result_batch;
    let self_id = input.self_object_id();
    let mut build = Build {
        samples: Vec::new(),
        readings: Vec::new(),
        observations: Vec::new(),
        firsts: Vec::new(),
        key_snapshots: Vec::new(),
        truncated_at: None,
        batches_processed: 0,
        regen_first_zero: None,
    };
    let mut prev_of = vec![None; facts.len()];
    let mut last_key: HashMap<(u8, String), usize> = HashMap::new();
    let mut last_hp: Option<usize> = None;
    let mut last_regen: Option<usize> = None;
    for (index, fact) in facts.iter().enumerate() {
        match fact.kind {
            FactKind::CumulativeStatistic => {
                if let (Some(category), Some(weapon)) = (fact.category, fact.weapon.as_ref()) {
                    prev_of[index] =
                        last_key.insert((category_rank(category), weapon.clone()), index);
                }
            }
            FactKind::Hp => {
                prev_of[index] = last_hp.replace(index);
            }
            FactKind::RegeneratedHealth => {
                prev_of[index] = last_regen.replace(index);
            }
            _ => {}
        }
    }
    let selected: Vec<usize> = facts
        .iter()
        .enumerate()
        .filter(|(_, fact)| {
            let by_filter = filter.is_none_or(|ids| ids.contains(&fact.id));
            let by_prefix = prefix.is_none_or(|at| batch_key(fact).is_some_and(|key| key <= at));
            by_filter && by_prefix
        })
        .map(|(index, _)| index)
        .collect();
    let mut state = BuildState::default();
    let mut cursor = 0;
    while cursor < selected.len() {
        let record = facts[selected[cursor]].source.record_index;
        let mut end = cursor + 1;
        while end < selected.len() && facts[selected[end]].source.record_index == record {
            end += 1;
        }
        let batch_indices = &selected[cursor..end];
        let Some(first_index) = batch_indices.first().copied() else {
            break;
        };
        let Some(at) = batch_key(&facts[first_index]) else {
            break;
        };
        if let Some(until) = exclusive_until
            && at >= until
        {
            // 第一个被排除的批次键由输入决定；wire 的候选值只用来选定范围。
            build.truncated_at = Some(at);
            break;
        }
        let needed = build.samples.len().saturating_add(batch_indices.len());
        match budget {
            SampleBudget::Truncate(Some(max)) if needed > max => {
                build.truncated_at = Some(at);
                break;
            }
            SampleBudget::Strict(max) if needed > max => {
                // 有界前缀重建：在本批构造样本前失败，峰值样本数不超过预算。
                return Err(DerivationError::BudgetExceeded {
                    needed,
                    allowed: max,
                });
            }
            _ => {}
        }
        let mut groups: BTreeMap<(u8, String), Vec<usize>> = BTreeMap::new();
        for &index in batch_indices {
            let fact = &facts[index];
            let Some(fact_at) = batch_key(fact) else {
                continue;
            };
            if let Some(channel) = fact_channel(fact) {
                build.observations.push(Observation {
                    channel,
                    at: fact_at,
                    phase: phase_of(result, fact_at),
                });
            }
            match fact.kind {
                FactKind::DamageReceived => {
                    process_damage(&mut build, fact, self_id, fact_at, result);
                }
                FactKind::Hp => {
                    process_scalar(
                        &mut build,
                        facts,
                        &prev_of,
                        &mut state.hp,
                        index,
                        ScalarKind::Hp,
                        result,
                    );
                }
                FactKind::RegeneratedHealth => {
                    process_scalar(
                        &mut build,
                        facts,
                        &prev_of,
                        &mut state.regen,
                        index,
                        ScalarKind::Regenerated,
                        result,
                    );
                }
                FactKind::MaxHp => process_read(
                    &mut build,
                    fact,
                    fact_at,
                    Channel::MaxHp,
                    SampleKind::MaxHpRead,
                    result,
                ),
                FactKind::RegenerationHealth => process_read(
                    &mut build,
                    fact,
                    fact_at,
                    Channel::RegenerationHealth,
                    SampleKind::RegenerationPoolRead,
                    result,
                ),
                FactKind::BattleResult => push_sample(
                    &mut build,
                    SampleDraft {
                        id_key: "result".into(),
                        kind: SampleKind::ResultBoundary,
                        at: fact_at,
                        support: SupportInterval::point(fact_at),
                        facts: vec![fact.id.clone()],
                        status: SampleStatus::Known,
                        value: None,
                        observed: None,
                    },
                    result,
                ),
                FactKind::CumulativeStatistic => {
                    if let (Some(category), Some(weapon)) = (fact.category, fact.weapon.as_ref()) {
                        groups
                            .entry((category_rank(category), weapon.clone()))
                            .or_default()
                            .push(index);
                    }
                }
            }
        }
        for ((rank, weapon), indices) in groups {
            process_cumulative_group(
                &mut build, &mut state, facts, &prev_of, &indices, rank, &weapon, result,
            );
        }
        build.batches_processed += 1;
        cursor = end;
    }
    Ok(build)
}

fn process_damage(
    build: &mut Build,
    fact: &EvidenceFact,
    self_id: &str,
    at: BatchKey,
    result: Option<BatchKey>,
) {
    let value = fact.value.unwrap_or(0.0);
    let object_is_self = fact.object_id.as_deref() == Some(self_id);
    let actor_is_self = fact.actor_object_id.as_deref() == Some(self_id);
    let (direction, status, counted_value) = match (object_is_self, actor_is_self) {
        (true, true) => (
            DamageDirection::Ambiguous,
            SampleStatus::Unknown(UnknownReason::AmbiguousDirection),
            None,
        ),
        (true, false) => (DamageDirection::Incoming, SampleStatus::Known, Some(value)),
        (false, true) => (DamageDirection::Outgoing, SampleStatus::Known, Some(value)),
        (false, false) => return,
    };
    let (actor, target) = match direction {
        DamageDirection::Incoming => (fact.actor_object_id.clone(), None),
        DamageDirection::Outgoing => (None, fact.object_id.clone()),
        DamageDirection::Ambiguous => (fact.actor_object_id.clone(), fact.object_id.clone()),
    };
    push_sample(
        build,
        SampleDraft {
            id_key: format!("damage:{}", direction_token(direction)),
            kind: SampleKind::DamageReceived {
                direction,
                actor,
                target,
            },
            at,
            support: SupportInterval::point(at),
            facts: vec![fact.id.clone()],
            status,
            value: counted_value,
            observed: Some(value),
        },
        result,
    );
}

fn process_read(
    build: &mut Build,
    fact: &EvidenceFact,
    at: BatchKey,
    channel: Channel,
    kind: SampleKind,
    result: Option<BatchKey>,
) {
    let value = fact.value.unwrap_or(0.0);
    build.readings.push(Reading {
        channel,
        at,
        fact: fact.id.clone(),
        value,
        phase: phase_of(result, at),
    });
    push_sample(
        build,
        SampleDraft {
            id_key: format!("read:{}", channel_token(channel)),
            kind,
            at,
            support: SupportInterval::point(at),
            facts: vec![fact.id.clone()],
            status: SampleStatus::Known,
            value: Some(value),
            observed: Some(value),
        },
        result,
    );
}

fn process_scalar(
    build: &mut Build,
    facts: &[EvidenceFact],
    prev_of: &[Option<usize>],
    slot: &mut Option<KeyState>,
    index: usize,
    scalar: ScalarKind,
    result: Option<BatchKey>,
) {
    let fact = &facts[index];
    let Some(at) = batch_key(fact) else {
        return;
    };
    let value = fact.value.unwrap_or(0.0);
    let channel = match scalar {
        ScalarKind::Hp => Channel::Hp,
        ScalarKind::Regenerated => Channel::RegeneratedHealth,
    };
    build.readings.push(Reading {
        channel,
        at,
        fact: fact.id.clone(),
        value,
        phase: phase_of(result, at),
    });
    let prev_global = prev_of[index];
    match slot.as_ref() {
        None => {
            if let Some(previous_index) = prev_global {
                let previous = &facts[previous_index];
                let Some(previous_at) = batch_key(previous) else {
                    return;
                };
                let observed = value - previous.value.unwrap_or(0.0);
                push_sample(
                    build,
                    SampleDraft {
                        id_key: scalar_id_key(scalar, Some("open")),
                        kind: scalar_kind_from_stamp(
                            scalar,
                            previous.available_at,
                            fact.available_at,
                        ),
                        at,
                        support: SupportInterval::between(previous_at, at),
                        facts: vec![previous.id.clone(), fact.id.clone()],
                        status: SampleStatus::Unknown(UnknownReason::OpenStart),
                        value: None,
                        observed: Some(observed),
                    },
                    result,
                );
            } else if matches!(scalar, ScalarKind::Regenerated) {
                if value == 0.0 {
                    build.regen_first_zero = Some(at);
                } else {
                    build.firsts.push(FirstObservation {
                        channel,
                        at,
                        support: SupportInterval::open_start(at),
                        reason: UnknownReason::FirstObserved,
                        fact: fact.id.clone(),
                        phase: phase_of(result, at),
                    });
                }
            }
        }
        Some(state) => {
            let observed = value - state.value;
            if prev_global == Some(state.index) {
                // 恢复累计下降是冲突，不是负恢复；HP 读数差允许为负。
                let (status, counted) =
                    if matches!(scalar, ScalarKind::Regenerated) && observed < 0.0 {
                        (
                            SampleStatus::Conflict(ConflictKind::RegenerationDecrease),
                            None,
                        )
                    } else {
                        (SampleStatus::Known, Some(observed))
                    };
                push_sample(
                    build,
                    SampleDraft {
                        id_key: scalar_id_key(scalar, None),
                        kind: scalar_kind_from_stamp(scalar, state.stamp, fact.available_at),
                        at,
                        support: SupportInterval::between(state.at, at),
                        facts: vec![state.fact.clone(), fact.id.clone()],
                        status,
                        value: counted,
                        observed: Some(observed),
                    },
                    result,
                );
            } else {
                push_sample(
                    build,
                    SampleDraft {
                        id_key: scalar_id_key(scalar, Some("open")),
                        kind: scalar_kind_from_stamp(scalar, state.stamp, fact.available_at),
                        at,
                        support: SupportInterval::between(state.at, at),
                        facts: vec![state.fact.clone(), fact.id.clone()],
                        status: SampleStatus::Unknown(UnknownReason::OpenStart),
                        value: None,
                        observed: Some(observed),
                    },
                    result,
                );
            }
        }
    }
    *slot = Some(KeyState {
        value,
        at,
        stamp: fact.available_at,
        fact: fact.id.clone(),
        index,
    });
}

#[allow(clippy::too_many_arguments)]
fn process_cumulative_group(
    build: &mut Build,
    state: &mut BuildState,
    facts: &[EvidenceFact],
    prev_of: &[Option<usize>],
    indices: &[usize],
    rank: u8,
    weapon: &str,
    result: Option<BatchKey>,
) {
    let Some(&first_index) = indices.first() else {
        return;
    };
    let Some(&last_index) = indices.last() else {
        return;
    };
    let first = &facts[first_index];
    let last = &facts[last_index];
    let (Some(category), Some(fact_weapon)) = (first.category, first.weapon.as_ref()) else {
        return;
    };
    let Some(last_at) = batch_key(last) else {
        return;
    };
    let value = last.value.unwrap_or(0.0);
    let key = (rank, weapon.to_owned());
    let id_key = format!("cum:{}:{fact_weapon}", category_token(category));
    match state.cumulative.get(&key).cloned() {
        None => match prev_of[first_index] {
            None => {
                let reason = if state.category_seen[rank as usize] {
                    UnknownReason::NewWeaponObserved
                } else {
                    UnknownReason::FirstObserved
                };
                build.firsts.push(FirstObservation {
                    channel: category_channel(category),
                    at: last_at,
                    support: SupportInterval::open_start(last_at),
                    reason,
                    fact: last.id.clone(),
                    phase: phase_of(result, last_at),
                });
            }
            Some(previous_index) => {
                let previous = &facts[previous_index];
                let Some(previous_at) = batch_key(previous) else {
                    return;
                };
                let observed = value - previous.value.unwrap_or(0.0);
                push_sample(
                    build,
                    SampleDraft {
                        id_key: format!("{id_key}:open"),
                        kind: SampleKind::CumulativeDelta {
                            category,
                            weapon: weapon.to_owned(),
                        },
                        at: last_at,
                        support: SupportInterval::between(previous_at, last_at),
                        facts: vec![previous.id.clone(), last.id.clone()],
                        status: SampleStatus::Unknown(UnknownReason::OpenStart),
                        value: None,
                        observed: Some(observed),
                    },
                    result,
                );
            }
        },
        Some(current) => {
            if prev_of[first_index] == Some(current.index) {
                // 同一批次内同键多条事实按批折叠：只从上一批末值算到本批末值；
                // 中间下降或重置标记仍保留为冲突。
                let mut conflict: Option<ConflictKind> = None;
                let mut previous_value = current.value;
                for &index in indices {
                    let fact = &facts[index];
                    if fact.statistic_state == Some(StatisticState::ResetObserved) {
                        conflict = Some(ConflictKind::CumulativeDecrease);
                    } else if matches!(
                        fact.statistic_state,
                        Some(StatisticState::FirstObserved | StatisticState::NewWeaponObserved)
                    ) {
                        conflict = Some(ConflictKind::InvalidResetState);
                    }
                    // 同包同键多条时按相邻子项检查，不能只看每条是否低于上一包末值。
                    let fact_value = fact.value.unwrap_or(0.0);
                    if fact_value < previous_value {
                        conflict = Some(ConflictKind::CumulativeDecrease);
                    }
                    previous_value = fact_value;
                }
                let observed = value - current.value;
                let (status, counted) = match conflict {
                    Some(kind) => (SampleStatus::Conflict(kind), None),
                    None => (SampleStatus::Known, Some(observed)),
                };
                push_sample(
                    build,
                    SampleDraft {
                        id_key: id_key.clone(),
                        kind: SampleKind::CumulativeDelta {
                            category,
                            weapon: weapon.to_owned(),
                        },
                        at: last_at,
                        support: SupportInterval::between(current.at, last_at),
                        facts: vec![current.fact.clone(), last.id.clone()],
                        status,
                        value: counted,
                        observed: Some(observed),
                    },
                    result,
                );
            } else {
                let observed = value - current.value;
                push_sample(
                    build,
                    SampleDraft {
                        id_key: format!("{id_key}:open"),
                        kind: SampleKind::CumulativeDelta {
                            category,
                            weapon: weapon.to_owned(),
                        },
                        at: last_at,
                        support: SupportInterval::between(current.at, last_at),
                        facts: vec![current.fact.clone(), last.id.clone()],
                        status: SampleStatus::Unknown(UnknownReason::OpenStart),
                        value: None,
                        observed: Some(observed),
                    },
                    result,
                );
            }
        }
    }
    // 每个键在本批只保留一个端点快照；前缀查询与选择归约都从这些真实事实端点重建。
    build.key_snapshots.push(KeySnapshot {
        category,
        weapon: weapon.to_owned(),
        at: last_at,
        value,
        fact: last.id.clone(),
    });
    state.cumulative.insert(
        key,
        KeyState {
            value,
            at: last_at,
            stamp: last.available_at,
            fact: last.id.clone(),
            index: last_index,
        },
    );
    state.category_seen[rank as usize] = true;
}

// 测试专用：统计本线程实际构造的派生样本数，用于证明前缀重建不会先构造全量。
#[cfg(test)]
thread_local! {
    static CONSTRUCTED_SAMPLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_sample_constructed() {
    CONSTRUCTED_SAMPLES.with(|cell| cell.set(cell.get() + 1));
}

#[cfg(test)]
fn constructed_samples() -> usize {
    CONSTRUCTED_SAMPLES.with(std::cell::Cell::get)
}

#[cfg(test)]
fn reset_constructed_samples() {
    CONSTRUCTED_SAMPLES.with(|cell| cell.set(0));
}

fn push_sample(build: &mut Build, draft: SampleDraft, result: Option<BatchKey>) {
    #[cfg(test)]
    note_sample_constructed();
    let phase = phase_of(result, draft.at);
    let mut status = draft.status;
    let mut value = draft.value;
    let mut observed = draft.observed;
    if value.is_some_and(|item| !item.is_finite()) || observed.is_some_and(|item| !item.is_finite())
    {
        status = SampleStatus::Unknown(UnknownReason::NonComparable);
        value = None;
        observed = None;
    }
    if status == SampleStatus::Known && crosses_stage(result, &draft.support) {
        status = SampleStatus::Unknown(UnknownReason::CrossesStage);
        value = None;
    }
    let id_key = draft.id_key;
    let token = status_token(status);
    let id = sample_id(&format!("{id_key}:{token}"), &draft.facts);
    build.samples.push(MetricSample {
        id,
        kind: draft.kind,
        available_at: draft.at,
        support: draft.support,
        facts: draft.facts,
        phase,
        status,
        value: value.map(normalize_zero),
        observed: observed.map(normalize_zero),
    });
}

// ---------------------------------------------------------------------------
// 归约与覆盖
// ---------------------------------------------------------------------------

fn summarize(input: &VerifiedInput, build: &Build) -> (Vec<DerivedMetric>, Vec<ChannelCoverage>) {
    let result = input.result_batch;
    let mut metrics = Vec::new();
    let mut coverage = Vec::new();
    for phase in phase_list(result) {
        let samples: Vec<&MetricSample> = build
            .samples
            .iter()
            .filter(|sample| sample.phase == phase)
            .collect();
        let readings: Vec<&Reading> = build
            .readings
            .iter()
            .filter(|reading| reading.phase == phase)
            .collect();
        let firsts: Vec<&FirstObservation> = build
            .firsts
            .iter()
            .filter(|first| first.phase == phase)
            .collect();
        for family in FAMILIES {
            let endpoint = if is_cumulative_family(family) {
                endpoint_for(
                    &build.key_snapshots,
                    result,
                    family_channel(family),
                    phase,
                    None,
                )
            } else {
                EndpointOutcome::Empty
            };
            let metric_input = MetricInput {
                samples: &samples,
                readings: &readings,
                firsts: &firsts,
                endpoint: endpoint.endpoint(),
                endpoint_overflow: endpoint.overflow_facts(),
            };
            metrics.push(metric_for(family, phase, None, &metric_input));
        }
        coverage.extend(coverage_for_phase_from_build(build, result, phase));
    }
    (metrics, coverage)
}

fn coverage_for_phase(
    derivation: &Derivation,
    samples: &[&MetricSample],
    firsts: &[&FirstObservation],
    phase: Phase,
    prefix: BatchKey,
) -> Vec<ChannelCoverage> {
    let result = derivation.result_batch;
    let mut coverage = Vec::new();
    for channel in CHANNELS {
        let observations: Vec<&Observation> = derivation
            .build
            .observations
            .iter()
            .filter(|observation| {
                observation.channel == channel
                    && observation.phase == phase
                    && observation.at <= prefix
            })
            .collect();
        if observations.is_empty() {
            continue;
        }
        let channel_samples: Vec<&MetricSample> = samples
            .iter()
            .copied()
            .filter(|sample| sample_channel(&sample.kind) == channel)
            .collect();
        let channel_firsts: Vec<&FirstObservation> = firsts
            .iter()
            .copied()
            .filter(|first| first.channel == channel)
            .collect();
        let endpoint = if is_cumulative_channel(channel) {
            endpoint_for(
                &derivation.build.key_snapshots,
                result,
                channel,
                phase,
                Some(prefix),
            )
        } else {
            EndpointOutcome::Empty
        };
        let regen_start_known = channel == Channel::RegeneratedHealth
            && phase == Phase::Battle
            && derivation
                .build
                .regen_first_zero
                .is_some_and(|at| at <= prefix);
        coverage.push(coverage_for(
            channel,
            phase,
            &observations,
            &channel_samples,
            &channel_firsts,
            &endpoint,
            regen_start_known,
        ));
    }
    coverage
}

fn coverage_for_phase_from_build(
    build: &Build,
    result: Option<BatchKey>,
    phase: Phase,
) -> Vec<ChannelCoverage> {
    let mut coverage = Vec::new();
    for channel in CHANNELS {
        let observations: Vec<&Observation> = build
            .observations
            .iter()
            .filter(|observation| observation.channel == channel && observation.phase == phase)
            .collect();
        if observations.is_empty() {
            continue;
        }
        let samples: Vec<&MetricSample> = build
            .samples
            .iter()
            .filter(|sample| sample.phase == phase && sample_channel(&sample.kind) == channel)
            .collect();
        let firsts: Vec<&FirstObservation> = build
            .firsts
            .iter()
            .filter(|first| first.phase == phase && first.channel == channel)
            .collect();
        let endpoint = if is_cumulative_channel(channel) {
            endpoint_for(&build.key_snapshots, result, channel, phase, None)
        } else {
            EndpointOutcome::Empty
        };
        let regen_start_known = channel == Channel::RegeneratedHealth
            && phase == Phase::Battle
            && build.regen_first_zero.is_some();
        coverage.push(coverage_for(
            channel,
            phase,
            &observations,
            &samples,
            &firsts,
            &endpoint,
            regen_start_known,
        ));
    }
    coverage
}

fn coverage_for(
    channel: Channel,
    phase: Phase,
    observations: &[&Observation],
    samples: &[&MetricSample],
    firsts: &[&FirstObservation],
    endpoint: &EndpointOutcome,
    regen_start_known: bool,
) -> ChannelCoverage {
    let mut unknown: Vec<UnknownSupport> = firsts
        .iter()
        .map(|first| UnknownSupport {
            support: first.support,
            reason: first.reason,
            facts: vec![first.fact.clone()],
        })
        .collect();
    let mut supports = Vec::new();
    let mut conflicts = 0u32;
    for sample in samples {
        match sample.status {
            SampleStatus::Known | SampleStatus::Conflict(_) => {
                supports.push(sample.support);
                if matches!(sample.status, SampleStatus::Conflict(_)) {
                    conflicts = conflicts.saturating_add(1);
                }
            }
            SampleStatus::Unknown(reason) => unknown.push(UnknownSupport {
                support: sample.support,
                reason,
                facts: sample.facts.clone(),
            }),
        }
    }
    if let Some(facts) = endpoint.overflow_facts() {
        unknown.push(UnknownSupport {
            support: unbounded_support(),
            reason: UnknownReason::ArithmeticOverflow,
            facts: facts.to_vec(),
        });
    }
    if is_cumulative_channel(channel)
        && let Some(endpoint) = endpoint.endpoint()
    {
        unknown.push(UnknownSupport {
            support: SupportInterval {
                start: Some(endpoint.at),
                end: None,
                kind: SupportKind::Between,
            },
            reason: UnknownReason::OpenEnd,
            facts: endpoint
                .components
                .iter()
                .map(|component| component.fact.clone())
                .collect(),
        });
    }
    unknown.sort_by(|a, b| {
        a.support
            .start
            .cmp(&b.support.start)
            .then(a.reason.cmp(&b.reason))
    });
    unknown.dedup();
    let first = observations.iter().map(|item| item.at).min();
    let last = observations.iter().map(|item| item.at).max();
    ChannelCoverage {
        channel,
        phase,
        claim: coverage_claim(channel),
        first,
        last,
        closed_start: channel == Channel::RegeneratedHealth
            && phase == Phase::Battle
            && regen_start_known,
        closed_end: false,
        support: merge_supports(supports),
        unknown,
        endpoint: endpoint.endpoint().cloned(),
        observations: u32::try_from(observations.len()).unwrap_or(u32::MAX),
        conflicts,
    }
}

fn metric_for(
    family: MetricFamily,
    phase: Phase,
    window: Option<Window>,
    input: &MetricInput<'_>,
) -> DerivedMetric {
    let channel = family_channel(family);
    let read_family = matches!(family, MetricFamily::MaxHp | MetricFamily::RegenerationPool);
    let mut sample_ids = BTreeSet::new();
    let mut fact_ids = BTreeSet::new();
    let mut known_values = Vec::new();
    let mut supports = Vec::new();
    let mut unknown = Vec::new();
    let mut conflict = false;
    let mut included_reads = 0usize;
    for sample in input.samples {
        if sample_channel(&sample.kind) != channel || !sample_matches_family(family, &sample.kind) {
            continue;
        }
        if let Some(window) = window {
            match window_decision(&sample.support, window) {
                WindowDecision::Include => {}
                WindowDecision::Crossing => {
                    let reason = match sample.status {
                        SampleStatus::Unknown(reason) => reason,
                        _ => UnknownReason::CrossesWindow,
                    };
                    unknown.push(UnknownSupport {
                        support: sample.support,
                        reason,
                        facts: sample.facts.clone(),
                    });
                    sample_ids.insert(sample.id.clone());
                    fact_ids.extend(sample.facts.iter().cloned());
                    continue;
                }
                WindowDecision::Exclude => continue,
            }
        }
        sample_ids.insert(sample.id.clone());
        fact_ids.extend(sample.facts.iter().cloned());
        match sample.status {
            SampleStatus::Known => {
                if read_family {
                    included_reads += 1;
                } else if let Some(value) = sample.value {
                    known_values.push(value);
                }
                supports.push(sample.support);
            }
            SampleStatus::Conflict(_) => {
                conflict = true;
                supports.push(sample.support);
            }
            SampleStatus::Unknown(reason) => unknown.push(UnknownSupport {
                support: sample.support,
                reason,
                facts: sample.facts.clone(),
            }),
        }
    }
    if window.is_none() {
        for first in input.firsts {
            if first.channel != channel {
                continue;
            }
            unknown.push(UnknownSupport {
                support: first.support,
                reason: first.reason,
                facts: vec![first.fact.clone()],
            });
            fact_ids.insert(first.fact.clone());
        }
        if is_cumulative_family(family)
            && let Some(endpoint) = input.endpoint
        {
            let facts: Vec<String> = endpoint
                .components
                .iter()
                .map(|component| component.fact.clone())
                .collect();
            fact_ids.extend(facts.iter().cloned());
            unknown.push(UnknownSupport {
                support: SupportInterval {
                    start: Some(endpoint.at),
                    end: None,
                    kind: SupportKind::Between,
                },
                reason: UnknownReason::OpenEnd,
                facts,
            });
        }
    }
    if let Some(facts) = input.endpoint_overflow {
        fact_ids.extend(facts.iter().cloned());
        unknown.push(UnknownSupport {
            support: unbounded_support(),
            reason: UnknownReason::ArithmeticOverflow,
            facts: facts.to_vec(),
        });
    }
    let mut anchors = Vec::new();
    let mut boundary = None;
    if matches!(
        family,
        MetricFamily::HpReadings | MetricFamily::MaxHp | MetricFamily::RegenerationPool
    ) {
        let readings: Vec<&Reading> = input
            .readings
            .iter()
            .copied()
            .filter(|reading| reading.channel == channel)
            .collect();
        match window {
            Some(window) => {
                let before = readings
                    .iter()
                    .copied()
                    .filter(|reading| reading.at.t_s() <= window.start_t_s())
                    .max_by_key(|reading| reading.at);
                let inside: Vec<&Reading> = readings
                    .iter()
                    .copied()
                    .filter(|reading| window.contains_point(reading.at.t_s()))
                    .collect();
                let current = inside.last().copied();
                let reference = current.map_or(window.end_t_s(), |reading| reading.at.t_s());
                if let Some(previous) = before {
                    anchors.push(anchor(previous, reference));
                }
                for reading in &inside {
                    anchors.push(anchor(reading, reference));
                }
                if family == MetricFamily::HpReadings
                    && let (Some(previous), Some(current)) = (before, current)
                {
                    boundary = Some(HpBoundary {
                        change: normalize_zero(current.value - previous.value),
                        previous: anchor(previous, reference),
                        current: anchor(current, reference),
                    });
                }
            }
            None => {
                if let (Some(first), Some(last)) =
                    (readings.first().copied(), readings.last().copied())
                {
                    anchors.push(anchor(last, last.at.t_s()));
                    if first.fact != last.fact {
                        anchors.push(anchor(first, last.at.t_s()));
                    }
                }
            }
        }
        anchors.sort_by_key(|anchor| anchor.at);
        anchors.dedup_by(|a, b| a.fact == b.fact);
        for anchor in &anchors {
            fact_ids.insert(anchor.fact.clone());
        }
    }
    let value = if read_family || known_values.is_empty() {
        None
    } else {
        let total: f64 = known_values.iter().copied().sum();
        if total.is_finite() {
            Some(normalize_zero(total))
        } else {
            unknown.push(UnknownSupport {
                support: unbounded_support(),
                reason: UnknownReason::ArithmeticOverflow,
                facts: fact_ids.iter().cloned().collect(),
            });
            None
        }
    };
    let status = if read_family {
        if included_reads > 0 {
            MetricStatus::Known
        } else {
            MetricStatus::Unavailable
        }
    } else if conflict {
        MetricStatus::Conflict
    } else if value.is_some() && !unknown.is_empty() {
        MetricStatus::Partial
    } else if value.is_some() {
        MetricStatus::Known
    } else {
        MetricStatus::Unavailable
    };
    unknown.sort_by(|a, b| {
        a.support
            .start
            .cmp(&b.support.start)
            .then(a.reason.cmp(&b.reason))
    });
    unknown.dedup();
    DerivedMetric {
        id: metric_id(family, phase, window),
        family,
        unit: family_unit(family),
        scope: window.map_or(MetricScope::WholeBattle, MetricScope::Window),
        phase,
        value,
        status,
        samples: sample_ids.into_iter().collect(),
        facts: fact_ids.into_iter().collect(),
        support: merge_supports(supports),
        unknown,
        endpoint: input.endpoint.cloned(),
        anchors,
        boundary,
    }
}

// ---------------------------------------------------------------------------
// 诊断
// ---------------------------------------------------------------------------

fn group_phases(
    summary: &[DerivedMetric],
    coverage: &[ChannelCoverage],
    result: Option<BatchKey>,
) -> Vec<PhaseMetrics> {
    let mut phases = Vec::new();
    for phase in phase_list(result) {
        phases.push(PhaseMetrics {
            phase,
            metrics: summary
                .iter()
                .filter(|metric| metric.phase == phase)
                .cloned()
                .collect(),
            coverage: coverage
                .iter()
                .filter(|item| item.phase == phase)
                .cloned()
                .collect(),
        });
    }
    phases
}

fn diagnostics_for(
    phases: &[PhaseMetrics],
    result_visible: bool,
    truncated_visible: bool,
) -> Vec<DeriveDiagnostic> {
    let mut out = Vec::new();
    // 诊断只看当前前缀已可见的覆盖；不读取整份输入的通道声明或未来结果。
    for channel in CHANNELS {
        let observed = phases
            .iter()
            .any(|phase| phase.coverage.iter().any(|item| item.channel == channel));
        if !observed {
            out.push(DeriveDiagnostic {
                code: DeriveDiagnosticCode::MissingChannel,
                channel: Some(channel),
            });
        }
    }
    if !result_visible {
        out.push(DeriveDiagnostic {
            code: DeriveDiagnosticCode::MissingBattleResult,
            channel: Some(Channel::BattleResult),
        });
    }
    for phase in phases {
        for metric in &phase.metrics {
            let channel = family_channel(metric.family);
            if !metric.unknown.is_empty() {
                out.push(DeriveDiagnostic {
                    code: DeriveDiagnosticCode::ObservationLimited,
                    channel: Some(channel),
                });
            }
            if metric
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::ArithmeticOverflow)
            {
                out.push(DeriveDiagnostic {
                    code: DeriveDiagnosticCode::ArithmeticOverflow,
                    channel: Some(channel),
                });
            }
            if metric.status == MetricStatus::Conflict {
                match metric.family {
                    MetricFamily::EnemyCumulative
                    | MetricFamily::SpotCumulative
                    | MetricFamily::AgroCumulative => {
                        out.push(DeriveDiagnostic {
                            code: DeriveDiagnosticCode::CumulativeReset,
                            channel: Some(channel),
                        });
                    }
                    MetricFamily::RegeneratedHealth => {
                        out.push(DeriveDiagnostic {
                            code: DeriveDiagnosticCode::RegenerationDecrease,
                            channel: Some(Channel::RegeneratedHealth),
                        });
                    }
                    _ => {}
                }
            }
        }
        for coverage in &phase.coverage {
            if coverage
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::ArithmeticOverflow)
            {
                out.push(DeriveDiagnostic {
                    code: DeriveDiagnosticCode::ArithmeticOverflow,
                    channel: Some(coverage.channel),
                });
            }
            if coverage.channel == Channel::DamageReceived
                && coverage
                    .unknown
                    .iter()
                    .any(|item| item.reason == UnknownReason::AmbiguousDirection)
            {
                out.push(DeriveDiagnostic {
                    code: DeriveDiagnosticCode::AmbiguousDirection,
                    channel: Some(Channel::DamageReceived),
                });
                out.push(DeriveDiagnostic {
                    code: DeriveDiagnosticCode::ObservationLimited,
                    channel: Some(Channel::DamageReceived),
                });
            }
        }
    }
    if truncated_visible {
        out.push(DeriveDiagnostic {
            code: DeriveDiagnosticCode::BudgetTruncated,
            channel: None,
        });
    }
    out.sort_by_key(|item| (code_rank(item.code), channel_rank(item.channel)));
    out.dedup();
    out
}

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// 整账本不可比较时使用；不携带任何未来或具体时间边界。
fn unbounded_support() -> SupportInterval {
    SupportInterval {
        start: None,
        end: None,
        kind: SupportKind::Between,
    }
}

fn batch_key(fact: &EvidenceFact) -> Option<BatchKey> {
    BatchKey::new(fact.available_at.t_s, fact.available_at.record_index).ok()
}

fn phase_of(result: Option<BatchKey>, at: BatchKey) -> Phase {
    match result {
        Some(result) if at.record_index > result.record_index => Phase::Tail,
        _ => Phase::Battle,
    }
}

fn phase_list(result: Option<BatchKey>) -> Vec<Phase> {
    match result {
        Some(_) => vec![Phase::Battle, Phase::Tail],
        None => vec![Phase::Battle],
    }
}

fn visible_phases(result_visible: bool) -> Vec<Phase> {
    if result_visible {
        vec![Phase::Battle, Phase::Tail]
    } else {
        vec![Phase::Battle]
    }
}

fn crosses_stage(result: Option<BatchKey>, support: &SupportInterval) -> bool {
    match (result, support.start, support.end) {
        (Some(result), Some(start), Some(end)) => {
            start.record_index < result.record_index && end.record_index > result.record_index
        }
        _ => false,
    }
}

fn count_batches(facts: &[EvidenceFact]) -> usize {
    let mut count = 0usize;
    let mut previous: Option<u64> = None;
    for fact in facts {
        if previous != Some(fact.source.record_index) {
            count += 1;
            previous = Some(fact.source.record_index);
        }
    }
    count
}

fn last_visible_at(derivation: &Derivation, prefix: BatchKey) -> Option<BatchKey> {
    derivation
        .build
        .observations
        .iter()
        .filter(|observation| observation.at <= prefix)
        .map(|observation| observation.at)
        .max()
}

fn category_rank(category: StatCategory) -> u8 {
    match category {
        StatCategory::Enemy => 0,
        StatCategory::Spot => 1,
        StatCategory::Agro => 2,
    }
}

fn category_channel(category: StatCategory) -> Channel {
    match category {
        StatCategory::Enemy => Channel::CumulativeEnemy,
        StatCategory::Spot => Channel::CumulativeSpot,
        StatCategory::Agro => Channel::CumulativeAgro,
    }
}

fn fact_channel(fact: &EvidenceFact) -> Option<Channel> {
    Some(match fact.kind {
        FactKind::DamageReceived => Channel::DamageReceived,
        FactKind::CumulativeStatistic => category_channel(fact.category?),
        FactKind::Hp => Channel::Hp,
        FactKind::MaxHp => Channel::MaxHp,
        FactKind::RegeneratedHealth => Channel::RegeneratedHealth,
        FactKind::RegenerationHealth => Channel::RegenerationHealth,
        FactKind::BattleResult => Channel::BattleResult,
    })
}

fn sample_channel(kind: &SampleKind) -> Channel {
    match kind {
        SampleKind::DamageReceived { .. } => Channel::DamageReceived,
        SampleKind::CumulativeDelta { category, .. } => category_channel(*category),
        SampleKind::HpChange { .. } => Channel::Hp,
        SampleKind::RegenerationDelta => Channel::RegeneratedHealth,
        SampleKind::RegenerationPoolRead => Channel::RegenerationHealth,
        SampleKind::MaxHpRead => Channel::MaxHp,
        SampleKind::ResultBoundary => Channel::BattleResult,
    }
}

/// 样本所属族的计数索引；与 `sample_matches_family` 一一对应，
/// 只供只读规模统计，不参与归约。
fn sample_family(kind: &SampleKind) -> Option<usize> {
    let family = match kind {
        SampleKind::DamageReceived {
            direction: DamageDirection::Incoming,
            ..
        } => MetricFamily::IncomingEvents,
        SampleKind::DamageReceived {
            direction: DamageDirection::Outgoing,
            ..
        } => MetricFamily::OutgoingEvents,
        SampleKind::DamageReceived {
            direction: DamageDirection::Ambiguous,
            ..
        } => return None,
        SampleKind::CumulativeDelta {
            category: StatCategory::Enemy,
            ..
        } => MetricFamily::EnemyCumulative,
        SampleKind::CumulativeDelta {
            category: StatCategory::Spot,
            ..
        } => MetricFamily::SpotCumulative,
        SampleKind::CumulativeDelta {
            category: StatCategory::Agro,
            ..
        } => MetricFamily::AgroCumulative,
        SampleKind::HpChange { .. } => MetricFamily::HpReadings,
        SampleKind::RegenerationDelta => MetricFamily::RegeneratedHealth,
        SampleKind::RegenerationPoolRead => MetricFamily::RegenerationPool,
        SampleKind::MaxHpRead => MetricFamily::MaxHp,
        SampleKind::ResultBoundary => return None,
    };
    Some(family.budget_index())
}

fn sample_matches_family(family: MetricFamily, kind: &SampleKind) -> bool {
    matches!(
        (family, kind),
        (
            MetricFamily::IncomingEvents,
            SampleKind::DamageReceived {
                direction: DamageDirection::Incoming,
                ..
            },
        ) | (
            MetricFamily::OutgoingEvents,
            SampleKind::DamageReceived {
                direction: DamageDirection::Outgoing,
                ..
            },
        ) | (
            MetricFamily::EnemyCumulative,
            SampleKind::CumulativeDelta {
                category: StatCategory::Enemy,
                ..
            },
        ) | (
            MetricFamily::SpotCumulative,
            SampleKind::CumulativeDelta {
                category: StatCategory::Spot,
                ..
            },
        ) | (
            MetricFamily::AgroCumulative,
            SampleKind::CumulativeDelta {
                category: StatCategory::Agro,
                ..
            },
        ) | (MetricFamily::HpReadings, SampleKind::HpChange { .. })
            | (
                MetricFamily::RegeneratedHealth,
                SampleKind::RegenerationDelta
            )
            | (
                MetricFamily::RegenerationPool,
                SampleKind::RegenerationPoolRead
            )
            | (MetricFamily::MaxHp, SampleKind::MaxHpRead)
    )
}

fn family_channel(family: MetricFamily) -> Channel {
    match family {
        MetricFamily::IncomingEvents | MetricFamily::OutgoingEvents => Channel::DamageReceived,
        MetricFamily::EnemyCumulative => Channel::CumulativeEnemy,
        MetricFamily::SpotCumulative => Channel::CumulativeSpot,
        MetricFamily::AgroCumulative => Channel::CumulativeAgro,
        MetricFamily::HpReadings => Channel::Hp,
        MetricFamily::RegeneratedHealth => Channel::RegeneratedHealth,
        MetricFamily::RegenerationPool => Channel::RegenerationHealth,
        MetricFamily::MaxHp => Channel::MaxHp,
    }
}

fn family_unit(family: MetricFamily) -> MetricUnit {
    match family {
        MetricFamily::IncomingEvents
        | MetricFamily::OutgoingEvents
        | MetricFamily::EnemyCumulative
        | MetricFamily::SpotCumulative
        | MetricFamily::AgroCumulative => MetricUnit::Damage,
        MetricFamily::HpReadings
        | MetricFamily::RegeneratedHealth
        | MetricFamily::RegenerationPool
        | MetricFamily::MaxHp => MetricUnit::Health,
    }
}

fn is_cumulative_family(family: MetricFamily) -> bool {
    matches!(
        family,
        MetricFamily::EnemyCumulative | MetricFamily::SpotCumulative | MetricFamily::AgroCumulative
    )
}

fn is_cumulative_channel(channel: Channel) -> bool {
    matches!(
        channel,
        Channel::CumulativeEnemy | Channel::CumulativeSpot | Channel::CumulativeAgro
    )
}

fn coverage_claim(channel: Channel) -> CoverageClaim {
    match channel {
        Channel::DamageReceived | Channel::BattleResult => CoverageClaim::ObservedNotifications,
        _ => CoverageClaim::Bounded,
    }
}

fn endpoint_for(
    snapshots: &[KeySnapshot],
    result: Option<BatchKey>,
    channel: Channel,
    phase: Phase,
    prefix: Option<BatchKey>,
) -> EndpointOutcome {
    let mut last: BTreeMap<(u8, String), &KeySnapshot> = BTreeMap::new();
    for snapshot in snapshots {
        if category_channel(snapshot.category) != channel {
            continue;
        }
        if prefix.is_some_and(|at| snapshot.at > at) {
            continue;
        }
        // 先按阶段筛选再取每键最后值，避免尾段记录把战斗端点挤掉。
        if phase_of(result, snapshot.at) != phase {
            continue;
        }
        last.insert(
            (category_rank(snapshot.category), snapshot.weapon.clone()),
            snapshot,
        );
    }
    let mut components: Vec<KeyEndpoint> = last
        .into_values()
        .map(|snapshot| KeyEndpoint {
            category: snapshot.category,
            weapon: snapshot.weapon.clone(),
            value: snapshot.value,
            at: snapshot.at,
            fact: snapshot.fact.clone(),
        })
        .collect();
    if components.is_empty() {
        return EndpointOutcome::Empty;
    }
    components.sort_by(|a, b| {
        (category_rank(a.category), a.weapon.as_str())
            .cmp(&(category_rank(b.category), b.weapon.as_str()))
    });
    let value: f64 = components.iter().map(|component| component.value).sum();
    if !value.is_finite() {
        return EndpointOutcome::Overflow(
            components
                .iter()
                .map(|component| component.fact.clone())
                .collect(),
        );
    }
    let Some(at) = components.iter().map(|component| component.at).max() else {
        return EndpointOutcome::Empty;
    };
    EndpointOutcome::Value(CumulativeEndpoint {
        value,
        at,
        components,
    })
}

fn anchor(reading: &Reading, reference_t_s: f64) -> HpAnchor {
    let age = reference_t_s - reading.at.t_s();
    HpAnchor {
        fact: reading.fact.clone(),
        at: reading.at,
        value: reading.value,
        age_s: (age.is_finite() && age >= 0.0).then_some(normalize_zero(age)),
    }
}

fn window_decision(support: &SupportInterval, window: Window) -> WindowDecision {
    match (support.start, support.end) {
        // 同一 clock、不同原包序号的区间仍是零时长区间：按点时刻判断左开右闭，
        // 结束通知恰在 window.start 时必须排除，不因 record 不同绕过左开规则。
        (Some(start), Some(end)) if start == end || start.t_s() == end.t_s() => {
            if window.contains_point(end.t_s()) {
                WindowDecision::Include
            } else {
                WindowDecision::Exclude
            }
        }
        (Some(start), Some(end)) => {
            if window.contains_interval(start, end) {
                WindowDecision::Include
            } else if window.intersects_interval(start, end) {
                WindowDecision::Crossing
            } else {
                WindowDecision::Exclude
            }
        }
        _ => {
            if support_intersects_window(support, window) {
                WindowDecision::Crossing
            } else {
                WindowDecision::Exclude
            }
        }
    }
}

fn support_intersects_window(support: &SupportInterval, window: Window) -> bool {
    let start = support.start.map_or(f64::NEG_INFINITY, BatchKey::t_s);
    let end = support.end.map_or(f64::INFINITY, BatchKey::t_s);
    end > window.start_t_s && start < window.end_t_s
}

pub(crate) fn merge_supports(mut intervals: Vec<SupportInterval>) -> Vec<SupportInterval> {
    intervals.retain(|interval| interval.start.is_some() && interval.end.is_some());
    intervals.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    let mut merged: Vec<SupportInterval> = Vec::new();
    for interval in intervals {
        if let Some(last) = merged.last_mut()
            && let (Some(last_end), Some(start)) = (last.end, interval.start)
            && start <= last_end
        {
            // 合并右端取最大值，不能把嵌套区间缩短成当前 interval 的右端。
            if let Some(end) = interval.end
                && last.end.is_none_or(|existing| end > existing)
            {
                last.end = Some(end);
            }
            if last.start != last.end {
                last.kind = SupportKind::Between;
            }
            continue;
        }
        merged.push(interval);
    }
    merged
}

fn sample_id(token: &str, facts: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    for fact in facts {
        hasher.update(b"|");
        hasher.update(fact.as_bytes());
    }
    format!("sample:{}", hex12(&hasher.finalize()))
}

fn metric_id(family: MetricFamily, phase: Phase, window: Option<Window>) -> String {
    let family = family_token(family);
    let phase = phase_token(phase);
    match window {
        None => format!("metric:{family}:{phase}:whole"),
        Some(window) => {
            let mut hasher = Sha256::new();
            hasher.update(window.start_t_s.to_bits().to_le_bytes());
            hasher.update(window.end_t_s.to_bits().to_le_bytes());
            format!(
                "metric:{family}:{phase}:window:{}",
                hex12(&hasher.finalize())
            )
        }
    }
}

fn hex12(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(24);
    for byte in bytes.iter().take(12) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn scalar_id_key(scalar: ScalarKind, suffix: Option<&str>) -> String {
    let base = match scalar {
        ScalarKind::Hp => "hp",
        ScalarKind::Regenerated => "regen",
    };
    match suffix {
        Some(suffix) => format!("{base}:{suffix}"),
        None => base.to_owned(),
    }
}

fn scalar_kind_from_stamp(scalar: ScalarKind, previous: Stamp, current: Stamp) -> SampleKind {
    match scalar {
        ScalarKind::Hp => SampleKind::HpChange { previous, current },
        ScalarKind::Regenerated => SampleKind::RegenerationDelta,
    }
}

fn status_token(status: SampleStatus) -> &'static str {
    match status {
        SampleStatus::Known => "known",
        SampleStatus::Unknown(reason) => match reason {
            UnknownReason::FirstObserved => "unknown_first",
            UnknownReason::NewWeaponObserved => "unknown_new_weapon",
            UnknownReason::ResetObserved => "unknown_reset",
            UnknownReason::OpenStart => "unknown_open_start",
            UnknownReason::OpenEnd => "unknown_open_end",
            UnknownReason::CrossesWindow => "unknown_crosses_window",
            UnknownReason::CrossesStage => "unknown_crosses_stage",
            UnknownReason::MissingChannel => "unknown_missing_channel",
            UnknownReason::AmbiguousDirection => "unknown_ambiguous",
            UnknownReason::NonComparable => "unknown_non_comparable",
            UnknownReason::ArithmeticOverflow => "unknown_arithmetic_overflow",
        },
        SampleStatus::Conflict(kind) => match kind {
            ConflictKind::CumulativeDecrease => "conflict_cumulative_decrease",
            ConflictKind::RegenerationDecrease => "conflict_regeneration_decrease",
            ConflictKind::InvalidResetState => "conflict_invalid_reset",
            ConflictKind::AmbiguousDirection => "conflict_ambiguous",
        },
    }
}

fn category_token(category: StatCategory) -> &'static str {
    match category {
        StatCategory::Enemy => "enemy",
        StatCategory::Spot => "spot",
        StatCategory::Agro => "agro",
    }
}

fn direction_token(direction: DamageDirection) -> &'static str {
    match direction {
        DamageDirection::Incoming => "incoming",
        DamageDirection::Outgoing => "outgoing",
        DamageDirection::Ambiguous => "ambiguous",
    }
}

fn family_token(family: MetricFamily) -> &'static str {
    match family {
        MetricFamily::IncomingEvents => "incoming",
        MetricFamily::OutgoingEvents => "outgoing",
        MetricFamily::EnemyCumulative => "cumulative_enemy",
        MetricFamily::SpotCumulative => "cumulative_spot",
        MetricFamily::AgroCumulative => "cumulative_agro",
        MetricFamily::HpReadings => "hp",
        MetricFamily::RegeneratedHealth => "regenerated",
        MetricFamily::RegenerationPool => "regeneration_pool",
        MetricFamily::MaxHp => "max_hp",
    }
}

fn phase_token(phase: Phase) -> &'static str {
    match phase {
        Phase::Battle => "battle",
        Phase::Tail => "tail",
    }
}

fn channel_token(channel: Channel) -> &'static str {
    match channel {
        Channel::DamageReceived => "damage_received",
        Channel::CumulativeEnemy => "cumulative_enemy",
        Channel::CumulativeSpot => "cumulative_spot",
        Channel::CumulativeAgro => "cumulative_agro",
        Channel::Hp => "hp",
        Channel::MaxHp => "max_hp",
        Channel::RegeneratedHealth => "regenerated_health",
        Channel::RegenerationHealth => "regeneration_health",
        Channel::BattleResult => "battle_result",
    }
}

fn code_rank(code: DeriveDiagnosticCode) -> u8 {
    match code {
        DeriveDiagnosticCode::MissingChannel => 0,
        DeriveDiagnosticCode::MissingBattleResult => 1,
        DeriveDiagnosticCode::ObservationLimited => 2,
        DeriveDiagnosticCode::CumulativeReset => 3,
        DeriveDiagnosticCode::RegenerationDecrease => 4,
        DeriveDiagnosticCode::AmbiguousDirection => 5,
        DeriveDiagnosticCode::BudgetTruncated => 6,
        DeriveDiagnosticCode::ArithmeticOverflow => 7,
    }
}

fn channel_rank(channel: Option<Channel>) -> u8 {
    match channel {
        None => 0,
        Some(Channel::DamageReceived) => 1,
        Some(Channel::CumulativeEnemy) => 2,
        Some(Channel::CumulativeSpot) => 3,
        Some(Channel::CumulativeAgro) => 4,
        Some(Channel::Hp) => 5,
        Some(Channel::MaxHp) => 6,
        Some(Channel::RegeneratedHealth) => 7,
        Some(Channel::RegenerationHealth) => 8,
        Some(Channel::BattleResult) => 9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use serde_json::json;

    use crate::analysis::{
        AnalysisEnvelope, AnalysisValidationError, ChannelState, GenerationState, SCHEMA_VERSION,
        SourceRef, fact_id, source_id,
    };

    fn object_set() -> HashSet<String> {
        ["self", "enemy"].into_iter().map(String::from).collect()
    }

    fn unit_source() -> String {
        source_id(b"tp15-unit")
    }

    fn batch(t_s: f64, record_index: u64) -> BatchKey {
        BatchKey::new(t_s, record_index).expect("valid batch")
    }

    fn scalar(
        source: &str,
        t_s: f64,
        record: u64,
        sub: u32,
        field: &str,
        kind: FactKind,
        value: f64,
    ) -> EvidenceFact {
        let source_ref = SourceRef::new(record, field, sub);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(t_s, record, sub),
            Some("self".into()),
            None,
            kind,
            Some(value),
        )
    }

    fn damage(
        source: &str,
        t_s: f64,
        record: u64,
        sub: u32,
        object: &str,
        actor: Option<&str>,
        value: f64,
    ) -> EvidenceFact {
        let source_ref = SourceRef::new(record, "damage_received", sub);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(t_s, record, sub),
            Some(object.into()),
            actor.map(String::from),
            FactKind::DamageReceived,
            Some(value),
        )
    }

    fn result(source: &str, t_s: f64, record: u64) -> EvidenceFact {
        let source_ref = SourceRef::new(record, "battle_result", 0);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(t_s, record, 0),
            None,
            None,
            FactKind::BattleResult,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cumulative(
        source: &str,
        t_s: f64,
        record: u64,
        sub: u32,
        category: StatCategory,
        weapon: &str,
        value: f64,
        state: Option<StatisticState>,
    ) -> EvidenceFact {
        let field = format!("damage_stat.{}.{weapon}", category_token(category));
        let source_ref = SourceRef::new(record, field, sub);
        let mut fact = EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(t_s, record, sub),
            Some("self".into()),
            None,
            FactKind::CumulativeStatistic,
            Some(value),
        );
        fact.category = Some(category);
        fact.weapon = Some(weapon.into());
        fact.statistic_state = state;
        fact
    }

    struct Fixture {
        source: String,
        payload: AnalysisPayload,
        facts: Vec<EvidenceFact>,
        objects: HashSet<String>,
    }

    impl Fixture {
        fn new(source: &str, mut facts: Vec<EvidenceFact>) -> Self {
            facts.sort_by_key(|fact| (fact.source.record_index, fact.source.sub_index));
            let mut used: Vec<Channel> = Vec::new();
            for fact in &facts {
                if let Some(channel) = fact_channel(fact)
                    && !used.contains(&channel)
                {
                    used.push(channel);
                }
            }
            let channels = used
                .into_iter()
                .map(|channel| ChannelAvailability {
                    channel,
                    availability: ChannelState::Partial,
                })
                .collect();
            let result_available_at = facts
                .iter()
                .find(|fact| fact.kind == FactKind::BattleResult)
                .map(|fact| fact.available_at);
            let envelope = AnalysisEnvelope {
                schema_version: SCHEMA_VERSION.into(),
                source_id: source.to_owned(),
                generation_state: if facts.is_empty() {
                    GenerationState::Unavailable
                } else {
                    GenerationState::Partial
                },
                channels,
                facts: facts.clone(),
                metrics: vec![],
                revisions: vec![],
                diagnostics: vec![],
                result_available_at,
            };
            Self {
                source: source.to_owned(),
                payload: AnalysisPayload::from_envelope(&envelope).expect("fixture envelope"),
                facts,
                objects: object_set(),
            }
        }

        fn truncated(&self, prefix: BatchKey) -> Self {
            let facts = self
                .facts
                .iter()
                .filter(|fact| batch_key(fact).is_some_and(|at| at <= prefix))
                .cloned()
                .collect();
            Self::new(&self.source, facts)
        }

        fn verified(&self) -> VerifiedInput {
            let context = ValidationContext {
                object_ids: &self.objects,
                self_object_id: Some("self"),
                recorded_end_s: Some(100.0),
            };
            VerifiedInput::verify(&self.payload, &context).expect("fixture verified")
        }
    }

    fn derive_input(input: &VerifiedInput) -> Derivation {
        derive(input, &DerivationBudget::default()).expect("derive")
    }

    fn id_set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn summary_metric(
        derivation: &Derivation,
        phase: Phase,
        family: MetricFamily,
    ) -> &DerivedMetric {
        derivation
            .summary()
            .iter()
            .find(|metric| metric.phase == phase && metric.family == family)
            .expect("summary metric")
    }

    fn view_metric(view: &PrefixView, phase: Phase, family: MetricFamily) -> &DerivedMetric {
        view.phases
            .iter()
            .find(|item| item.phase == phase)
            .expect("phase view")
            .metrics
            .iter()
            .find(|metric| metric.family == family)
            .expect("prefix metric")
    }

    fn window_metric(view: &WindowView, phase: Phase, family: MetricFamily) -> &DerivedMetric {
        view.phases
            .iter()
            .find(|item| item.phase == phase)
            .expect("phase view")
            .metrics
            .iter()
            .find(|metric| metric.family == family)
            .expect("window metric")
    }

    fn has_code(derivation: &Derivation, code: DeriveDiagnosticCode) -> bool {
        derivation
            .diagnostics()
            .iter()
            .any(|item| item.code == code)
    }

    #[test]
    fn batch_key_normalizes_signed_zero_and_rejects_nonfinite_and_unsafe_records() {
        let positive = batch(0.0, 7);
        let negative = BatchKey::new(-0.0, 7).expect("negative zero");
        assert_eq!(positive, negative);
        assert_eq!(positive.cmp(&negative), std::cmp::Ordering::Equal);
        assert!(negative.t_s().is_sign_positive());
        assert_eq!(BatchKey::new(f64::NAN, 1).err(), Some(TimeError::NonFinite));
        assert_eq!(
            BatchKey::new(f64::INFINITY, 1).err(),
            Some(TimeError::NonFinite)
        );
        assert_eq!(
            BatchKey::new(1.0, MAX_RECORD_INDEX + 1).err(),
            Some(TimeError::RecordIndexOutOfRange)
        );
        assert!(batch(10.0, 2) < batch(10.0, 3));
        assert!(batch(9.0, 9) < batch(10.0, 1));
        assert_eq!(Window::new(0.0, 0.0).err(), Some(WindowError::Empty));
        assert_eq!(
            Window::new(f64::NAN, 1.0).err(),
            Some(WindowError::NonFinite)
        );
        assert_eq!(Window::new(2.0, 1.0).err(), Some(WindowError::Empty));
        let window = Window::new(-0.0, 1.0).expect("window");
        assert!(window.start_t_s().is_sign_positive());
    }

    #[test]
    fn verified_input_revalidates_and_rejects_bad_context_or_tampering() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![scalar(&source, 0.0, 1, 0, "health", FactKind::Hp, 1000.0)],
        );
        let objects = object_set();
        let good = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("self"),
            recorded_end_s: Some(10.0),
        };
        assert!(VerifiedInput::verify(&fixture.payload, &good).is_ok());
        let wrong_self = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("enemy"),
            recorded_end_s: Some(10.0),
        };
        assert!(matches!(
            VerifiedInput::verify(&fixture.payload, &wrong_self),
            Err(InputError::Validation(_))
        ));
        let missing_self = ValidationContext {
            object_ids: &objects,
            self_object_id: None,
            recorded_end_s: Some(10.0),
        };
        assert_eq!(
            VerifiedInput::verify(&fixture.payload, &missing_self).err(),
            Some(InputError::MissingSelfObject)
        );
        let missing_end = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("self"),
            recorded_end_s: None,
        };
        assert_eq!(
            VerifiedInput::verify(&fixture.payload, &missing_end).err(),
            Some(InputError::MissingRecordedEnd)
        );
        let mut tampered = fixture.payload.0.clone();
        tampered["facts"][0]["source"]["field"] = json!("other_field");
        assert!(matches!(
            VerifiedInput::verify(&AnalysisPayload(tampered), &good),
            Err(InputError::Validation(
                AnalysisValidationError::InvalidIdentity
            ))
        ));
        assert!(derive_input(&fixture.verified()).budget().samples == 0);
    }

    #[test]
    fn selection_is_bound_to_one_source_and_rejects_foreign_union() {
        let source_a = source_id(b"tp15-a");
        let source_b = source_id(b"tp15-b");
        let fixture_a = Fixture::new(
            &source_a,
            vec![damage(&source_a, 1.0, 1, 0, "self", Some("enemy"), 100.0)],
        );
        let fixture_b = Fixture::new(
            &source_b,
            vec![damage(&source_b, 1.0, 1, 0, "self", Some("enemy"), 100.0)],
        );
        let input_a = fixture_a.verified();
        let input_b = fixture_b.verified();
        let fact_a = input_a.facts()[0].id.clone();
        let fact_b = input_b.facts()[0].id.clone();
        assert_eq!(fact_a, fact_b, "来源不同但局部事实 ID 相同");
        let selection_a = SourceSelection::select(
            &input_a,
            &source_a,
            &id_set(&[fact_a.as_str()]),
            &SelectionBudget::default(),
        )
        .expect("selection a");
        let selection_b = SourceSelection::select(
            &input_b,
            &source_b,
            &id_set(&[fact_b.as_str()]),
            &SelectionBudget::default(),
        )
        .expect("selection b");
        assert_eq!(
            selection_a
                .union(&selection_b, &SelectionBudget::default())
                .err(),
            Some(SelectionError::ForeignSource)
        );
        assert_eq!(
            SourceSelection::select(
                &input_a,
                &source_b,
                &id_set(&[fact_a.as_str()]),
                &SelectionBudget::default()
            )
            .err(),
            Some(SelectionError::ForeignSource)
        );
        // 独立重新验证同一内容应视为同源，不依赖分配地址。
        let reread = fixture_a.verified();
        let reread_selection = SourceSelection::select(
            &reread,
            &source_a,
            &id_set(&[fact_a.as_str()]),
            &SelectionBudget::default(),
        )
        .expect("reread selection");
        let merged = selection_a
            .union(&reread_selection, &SelectionBudget::default())
            .expect("same source union");
        assert_eq!(merged.len(), 1);
        // 同 source_id 但事实内容不同仍是异源，不能靠局部 ID 合并。
        let changed = Fixture::new(
            &source_a,
            vec![damage(&source_a, 1.0, 1, 0, "self", Some("enemy"), 200.0)],
        );
        let changed_input = changed.verified();
        let changed_selection = SourceSelection::select(
            &changed_input,
            &source_a,
            &id_set(&[fact_a.as_str()]),
            &SelectionBudget::default(),
        )
        .expect("changed selection");
        assert_eq!(
            selection_a
                .union(&changed_selection, &SelectionBudget::default())
                .err(),
            Some(SelectionError::ForeignSource)
        );
        // 并集本身也受选择预算约束。
        let two_facts = Fixture::new(
            &source_a,
            vec![
                damage(&source_a, 1.0, 1, 0, "self", Some("enemy"), 10.0),
                damage(&source_a, 2.0, 2, 0, "self", Some("enemy"), 20.0),
            ],
        );
        let two_input = two_facts.verified();
        let budget_one = SelectionBudget { max_facts: 1 };
        let first = SourceSelection::select(
            &two_input,
            &source_a,
            &id_set(&[two_input.facts()[0].id.as_str()]),
            &budget_one,
        )
        .expect("first");
        let second = SourceSelection::select(
            &two_input,
            &source_a,
            &id_set(&[two_input.facts()[1].id.as_str()]),
            &budget_one,
        )
        .expect("second");
        assert_eq!(
            first.union(&second, &budget_one).err(),
            Some(SelectionError::BudgetExceeded)
        );
        assert_eq!(
            SourceSelection::select(
                &input_a,
                &source_a,
                &BTreeSet::new(),
                &SelectionBudget::default()
            )
            .err(),
            Some(SelectionError::EmptySelection)
        );
        assert_eq!(
            SourceSelection::select(
                &input_a,
                &source_a,
                &id_set(&["fact:999:missing:0"]),
                &SelectionBudget::default()
            )
            .err(),
            Some(SelectionError::UnknownFact)
        );
        assert_eq!(
            SourceSelection::select(
                &input_a,
                &source_a,
                &id_set(&[fact_a.as_str()]),
                &SelectionBudget { max_facts: 0 }
            )
            .err(),
            Some(SelectionError::BudgetExceeded)
        );
    }

    #[test]
    fn sparse_weapon_keys_keep_their_own_support_interval() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(&source, 0.0, 1, 0, StatCategory::Enemy, "A", 100.0, None),
                cumulative(
                    &source,
                    10.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "B",
                    50.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
                cumulative(
                    &source,
                    20.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    200.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let a_sample = derivation
            .samples()
            .iter()
            .find(|sample| {
                matches!(&sample.kind, SampleKind::CumulativeDelta { weapon, .. } if weapon.as_str() == "A")
            })
            .expect("A sample");
        assert_eq!(a_sample.support.start.map(BatchKey::t_s), Some(0.0));
        assert_eq!(a_sample.support.end.map(BatchKey::t_s), Some(20.0));
        assert_eq!(a_sample.value, Some(100.0));
        let prefix = batch(20.0, 3);
        let window = Window::new(10.0, 20.0).expect("window");
        let view = view_window(&derivation, prefix, window);
        let metric = window_metric(&view, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, None);
        assert_eq!(metric.status, MetricStatus::Unavailable);
        assert!(
            metric
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::CrossesWindow)
        );
        let wide = Window::new(-1.0, 20.0).expect("wide window");
        let view = view_window(&derivation, prefix, wide);
        let metric = window_metric(&view, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, Some(100.0));
        let ids: BTreeSet<String> = input.facts().iter().map(|fact| fact.id.clone()).collect();
        let selection =
            SourceSelection::select(&input, input.source_id(), &ids, &SelectionBudget::default())
                .expect("selection");
        let reduced = reduce_fact_set(
            &selection,
            &MetricSpec::windowed(MetricFamily::EnemyCumulative, prefix, Phase::Battle, window),
        );
        assert_eq!(reduced.value, None);
        assert_eq!(reduced.status, MetricStatus::Unavailable);
    }

    #[test]
    fn same_batch_multiple_weapons_each_keep_their_own_support() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    0.0,
                    1,
                    1,
                    StatCategory::Enemy,
                    "B",
                    50.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    10.0,
                    2,
                    1,
                    StatCategory::Enemy,
                    "B",
                    90.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(&sample.kind, SampleKind::CumulativeDelta { .. }))
            .collect();
        assert_eq!(samples.len(), 2);
        for sample in &samples {
            assert_eq!(sample.support.start.map(BatchKey::t_s), Some(0.0));
            assert_eq!(sample.support.end.map(BatchKey::t_s), Some(10.0));
        }
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, Some(90.0));
        let endpoint = metric.endpoint.as_ref().expect("endpoint");
        assert_eq!(endpoint.value, 240.0);
        assert_eq!(endpoint.components.len(), 2);
        let values: BTreeMap<&str, f64> = endpoint
            .components
            .iter()
            .map(|component| (component.weapon.as_str(), component.value))
            .collect();
        assert_eq!(values.get("A"), Some(&150.0));
        assert_eq!(values.get("B"), Some(&90.0));
    }

    #[test]
    fn first_value_and_reset_are_unknown_or_conflict_not_negative_damage() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    40.0,
                    Some(StatisticState::ResetObserved),
                ),
                cumulative(
                    &source,
                    20.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    90.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(&sample.kind, SampleKind::CumulativeDelta { .. }))
            .collect();
        assert_eq!(samples.len(), 2);
        assert_eq!(
            samples[0].status,
            SampleStatus::Conflict(ConflictKind::CumulativeDecrease)
        );
        assert_eq!(samples[0].value, None);
        assert_eq!(samples[0].observed, Some(-60.0));
        assert_eq!(samples[1].status, SampleStatus::Known);
        assert_eq!(samples[1].value, Some(50.0));
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.status, MetricStatus::Conflict);
        assert_eq!(metric.value, Some(50.0));
        assert!(
            metric
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::FirstObserved)
        );
        let coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::CumulativeEnemy && item.phase == Phase::Battle)
            .expect("cumulative coverage");
        assert_eq!(coverage.conflicts, 1);
    }

    #[test]
    fn real_zero_and_empty_channels_are_distinct() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 5.0, 1, 0, "self", Some("enemy"), 0.0)],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let incoming = summary_metric(&derivation, Phase::Battle, MetricFamily::IncomingEvents);
        assert_eq!(incoming.value, Some(0.0));
        assert_eq!(incoming.status, MetricStatus::Known);
        assert_eq!(incoming.samples.len(), 1);
        assert!(incoming.value.is_some_and(|value| value.is_sign_positive()));
        let outgoing = summary_metric(&derivation, Phase::Battle, MetricFamily::OutgoingEvents);
        assert_eq!(outgoing.value, None);
        assert_eq!(outgoing.status, MetricStatus::Unavailable);
        assert!(outgoing.samples.is_empty());
        let enemy = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(enemy.value, None);
        assert_eq!(enemy.status, MetricStatus::Unavailable);
    }

    #[test]
    fn incoming_outgoing_and_ambiguous_directions_do_not_share_a_ledger() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 5.0, 1, 0, "self", Some("enemy"), 100.0),
                damage(&source, 6.0, 2, 0, "enemy", Some("self"), 50.0),
                damage(&source, 7.0, 3, 0, "self", Some("self"), 999.0),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let incoming = summary_metric(&derivation, Phase::Battle, MetricFamily::IncomingEvents);
        assert_eq!(incoming.value, Some(100.0));
        assert_eq!(incoming.samples.len(), 1);
        let outgoing = summary_metric(&derivation, Phase::Battle, MetricFamily::OutgoingEvents);
        assert_eq!(outgoing.value, Some(50.0));
        assert_eq!(outgoing.samples.len(), 1);
        let coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::DamageReceived && item.phase == Phase::Battle)
            .expect("damage coverage");
        assert!(
            coverage
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::AmbiguousDirection)
        );
        assert!(has_code(
            &derivation,
            DeriveDiagnosticCode::AmbiguousDirection
        ));
        assert!(has_code(
            &derivation,
            DeriveDiagnosticCode::ObservationLimited
        ));
        assert_eq!(derivation.samples().len(), 3);
    }

    #[test]
    fn selection_without_the_previous_key_anchor_is_open_not_guessed() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    20.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    200.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let ids: Vec<String> = input.facts().iter().map(|fact| fact.id.clone()).collect();
        let prefix = batch(20.0, 3);
        let last_only = SourceSelection::select(
            &input,
            input.source_id(),
            &id_set(&[ids[2].as_str()]),
            &SelectionBudget::default(),
        )
        .expect("last only");
        let metric = reduce_fact_set(
            &last_only,
            &MetricSpec::whole(MetricFamily::EnemyCumulative, prefix, Phase::Battle),
        );
        assert_eq!(metric.value, None);
        assert_eq!(metric.status, MetricStatus::Unavailable);
        assert!(
            metric
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::OpenStart)
        );
        let last_two = SourceSelection::select(
            &input,
            input.source_id(),
            &id_set(&[ids[1].as_str(), ids[2].as_str()]),
            &SelectionBudget::default(),
        )
        .expect("last two");
        let metric = reduce_fact_set(
            &last_two,
            &MetricSpec::whole(MetricFamily::EnemyCumulative, prefix, Phase::Battle),
        );
        assert_eq!(metric.value, Some(50.0));
        assert_eq!(metric.status, MetricStatus::Partial);
        let first_two = SourceSelection::select(
            &input,
            input.source_id(),
            &id_set(&[ids[0].as_str(), ids[1].as_str()]),
            &SelectionBudget::default(),
        )
        .expect("first two");
        let all = first_two
            .union(&last_two, &SelectionBudget::default())
            .expect("union all");
        let metric = reduce_fact_set(
            &all,
            &MetricSpec::whole(MetricFamily::EnemyCumulative, prefix, Phase::Battle),
        );
        assert_eq!(metric.value, Some(100.0));
        assert!(
            !metric
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::OpenStart)
        );
    }

    #[test]
    fn fact_union_does_not_double_count_shared_events() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 5.0, 1, 0, "self", Some("enemy"), 10.0),
                damage(&source, 10.0, 2, 0, "self", Some("enemy"), 20.0),
            ],
        );
        let input = fixture.verified();
        let ids: Vec<String> = input.facts().iter().map(|fact| fact.id.clone()).collect();
        let both = SourceSelection::select(
            &input,
            input.source_id(),
            &id_set(&[ids[0].as_str(), ids[1].as_str()]),
            &SelectionBudget::default(),
        )
        .expect("both");
        let second = SourceSelection::select(
            &input,
            input.source_id(),
            &id_set(&[ids[1].as_str()]),
            &SelectionBudget::default(),
        )
        .expect("second");
        let merged = both
            .union(&second, &SelectionBudget::default())
            .expect("union");
        let metric = reduce_fact_set(
            &merged,
            &MetricSpec::whole(MetricFamily::IncomingEvents, batch(10.0, 2), Phase::Battle),
        );
        assert_eq!(metric.value, Some(30.0));
        assert_eq!(metric.samples.len(), 2);
        let again = merged
            .union(&merged, &SelectionBudget::default())
            .expect("idempotent");
        assert_eq!(again.len(), 2);
        let metric = reduce_fact_set(
            &again,
            &MetricSpec::whole(MetricFamily::IncomingEvents, batch(10.0, 2), Phase::Battle),
        );
        assert_eq!(metric.value, Some(30.0));
        assert_eq!(metric.samples.len(), 2);
    }

    #[test]
    fn prefix_is_batch_atomic_and_orders_same_clock_by_record() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 10.0, 5, 0, "health", FactKind::Hp, 900.0),
                result(&source, 10.0, 6),
                scalar(&source, 10.0, 7, 0, "health", FactKind::Hp, 850.0),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let before = view_prefix(&derivation, batch(10.0, 5));
        assert!(!before.result_visible);
        assert_eq!(before.phases.len(), 1);
        assert_eq!(before.available_at, Some(batch(10.0, 5)));
        assert_eq!(
            view_metric(&before, Phase::Battle, MetricFamily::HpReadings).value,
            None
        );
        let at_result = view_prefix(&derivation, batch(10.0, 6));
        assert!(at_result.result_visible);
        assert_eq!(at_result.phases.len(), 2);
        assert_eq!(at_result.available_at, Some(batch(10.0, 6)));
        let tail = view_prefix(&derivation, batch(10.0, 7));
        let hp = view_metric(&tail, Phase::Tail, MetricFamily::HpReadings);
        assert_eq!(hp.value, None);
        assert!(
            hp.unknown
                .iter()
                .any(|item| item.reason == UnknownReason::CrossesStage)
        );
        let result_sample = derivation
            .samples()
            .iter()
            .find(|sample| matches!(&sample.kind, SampleKind::ResultBoundary))
            .expect("result sample");
        assert_eq!(result_sample.available_at, batch(10.0, 6));
        let change = derivation
            .samples()
            .iter()
            .find(|sample| matches!(&sample.kind, SampleKind::HpChange { .. }))
            .expect("hp change");
        assert_eq!(
            change.status,
            SampleStatus::Unknown(UnknownReason::CrossesStage)
        );
        assert_eq!(change.observed, Some(-50.0));
    }

    #[test]
    fn prefix_view_does_not_leak_future_results_or_resets() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 5.0, 1, 0, "self", Some("enemy"), 100.0),
                result(&source, 10.0, 2),
                cumulative(
                    &source,
                    15.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    20.0,
                    4,
                    0,
                    StatCategory::Enemy,
                    "A",
                    40.0,
                    Some(StatisticState::ResetObserved),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let before = view_prefix(&derivation, batch(5.0, 1));
        assert!(!before.result_visible);
        assert_eq!(before.phases.len(), 1);
        assert_eq!(before.available_at, Some(batch(5.0, 1)));
        assert!(
            before
                .diagnostics
                .iter()
                .any(|item| { item.code == DeriveDiagnosticCode::MissingBattleResult })
        );
        assert!(
            before
                .diagnostics
                .iter()
                .any(|item| { item.code == DeriveDiagnosticCode::MissingChannel })
        );
        assert!(
            !before
                .diagnostics
                .iter()
                .any(|item| { item.code == DeriveDiagnosticCode::CumulativeReset })
        );
        assert!(
            !before
                .diagnostics
                .iter()
                .any(|item| { item.code == DeriveDiagnosticCode::BudgetTruncated })
        );
        let visible: HashSet<&str> = input
            .facts()
            .iter()
            .filter(|fact| batch_key(fact).is_some_and(|at| at <= batch(5.0, 1)))
            .map(|fact| fact.id.as_str())
            .collect();
        for metric in &before.phases[0].metrics {
            for fact in &metric.facts {
                assert!(visible.contains(fact.as_str()), "未来事实泄漏：{fact}");
            }
        }
        for coverage in &before.phases[0].coverage {
            assert!(coverage.first.is_none_or(|at| at <= batch(5.0, 1)));
            assert!(coverage.last.is_none_or(|at| at <= batch(5.0, 1)));
        }
        let at_result = view_prefix(&derivation, batch(10.0, 2));
        assert!(at_result.result_visible);
        assert_eq!(at_result.phases.len(), 2);
        assert!(
            !at_result
                .diagnostics
                .iter()
                .any(|item| item.code == DeriveDiagnosticCode::MissingBattleResult)
        );
        assert!(
            !at_result
                .diagnostics
                .iter()
                .any(|item| item.code == DeriveDiagnosticCode::CumulativeReset)
        );
        let after = view_prefix(&derivation, batch(20.0, 4));
        assert!(
            after
                .diagnostics
                .iter()
                .any(|item| item.code == DeriveDiagnosticCode::CumulativeReset)
        );
        let enemy = view_metric(&after, Phase::Tail, MetricFamily::EnemyCumulative);
        assert_eq!(enemy.status, MetricStatus::Conflict);
        assert_eq!(enemy.value, None);
    }

    #[test]
    fn cross_result_regeneration_support_is_unknown_and_not_counted_in_tail() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(
                    &source,
                    0.0,
                    1,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    0.0,
                ),
                scalar(
                    &source,
                    5.0,
                    2,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    100.0,
                ),
                result(&source, 10.0, 3),
                scalar(
                    &source,
                    12.0,
                    4,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    150.0,
                ),
                scalar(
                    &source,
                    14.0,
                    5,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    200.0,
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(&sample.kind, SampleKind::RegenerationDelta))
            .collect();
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].status, SampleStatus::Known);
        assert_eq!(samples[0].value, Some(100.0));
        assert_eq!(
            samples[1].status,
            SampleStatus::Unknown(UnknownReason::CrossesStage)
        );
        assert_eq!(samples[1].value, None);
        assert_eq!(samples[1].observed, Some(50.0));
        assert_eq!(samples[2].status, SampleStatus::Known);
        assert_eq!(samples[2].value, Some(50.0));
        let battle = summary_metric(&derivation, Phase::Battle, MetricFamily::RegeneratedHealth);
        assert_eq!(battle.value, Some(100.0));
        let tail = summary_metric(&derivation, Phase::Tail, MetricFamily::RegeneratedHealth);
        assert_eq!(tail.value, Some(50.0));
        assert_eq!(tail.status, MetricStatus::Partial);
        assert!(
            tail.unknown
                .iter()
                .any(|item| item.reason == UnknownReason::CrossesStage)
        );
        let battle_coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::RegeneratedHealth && item.phase == Phase::Battle)
            .expect("battle regen coverage");
        assert!(battle_coverage.closed_start);
        let tail_coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::RegeneratedHealth && item.phase == Phase::Tail)
            .expect("tail regen coverage");
        assert!(!tail_coverage.closed_start);
        let view = view_prefix(&derivation, batch(14.0, 5));
        let tail = view_metric(&view, Phase::Tail, MetricFamily::RegeneratedHealth);
        assert_eq!(tail.value, Some(50.0));
        assert_eq!(tail.status, MetricStatus::Partial);
    }

    #[test]
    fn regeneration_decrease_is_a_conflict_not_negative_recovery() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(
                    &source,
                    0.0,
                    1,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    0.0,
                ),
                scalar(
                    &source,
                    5.0,
                    2,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    100.0,
                ),
                scalar(
                    &source,
                    10.0,
                    3,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    40.0,
                ),
                scalar(
                    &source,
                    15.0,
                    4,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    60.0,
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(&sample.kind, SampleKind::RegenerationDelta))
            .collect();
        assert_eq!(samples.len(), 3);
        assert_eq!(
            samples[1].status,
            SampleStatus::Conflict(ConflictKind::RegenerationDecrease)
        );
        assert_eq!(samples[1].value, None);
        assert_eq!(samples[1].observed, Some(-60.0));
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::RegeneratedHealth);
        assert_eq!(metric.value, Some(120.0));
        assert_eq!(metric.status, MetricStatus::Conflict);
        assert!(has_code(
            &derivation,
            DeriveDiagnosticCode::RegenerationDecrease
        ));
        let coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::RegeneratedHealth && item.phase == Phase::Battle)
            .expect("regen coverage");
        assert_eq!(coverage.conflicts, 1);
    }

    #[test]
    fn hp_window_keeps_readout_changes_separate_from_boundary_and_events() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 0.0, 1, 0, "health", FactKind::Hp, 1000.0),
                scalar(&source, 5.0, 2, 0, "health", FactKind::Hp, 800.0),
                damage(&source, 6.0, 3, 0, "self", Some("enemy"), 700.0),
                scalar(&source, 8.0, 4, 0, "health", FactKind::Hp, 900.0),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let prefix = batch(8.0, 4);
        let view = view_window(&derivation, prefix, Window::new(1.0, 8.0).expect("window"));
        let hp = window_metric(&view, Phase::Battle, MetricFamily::HpReadings);
        assert_eq!(hp.value, Some(100.0));
        let boundary = hp.boundary.as_ref().expect("boundary");
        assert_eq!(boundary.change, -100.0);
        assert_eq!(boundary.previous.fact, "fact:1:health:0");
        assert_eq!(boundary.current.fact, "fact:4:health:0");
        assert_eq!(boundary.previous.age_s, Some(8.0));
        assert_eq!(boundary.current.age_s, Some(0.0));
        let incoming = window_metric(&view, Phase::Battle, MetricFamily::IncomingEvents);
        assert_eq!(incoming.value, Some(700.0));
        let wide = view_window(&derivation, prefix, Window::new(0.0, 8.0).expect("wide"));
        let hp = window_metric(&wide, Phase::Battle, MetricFamily::HpReadings);
        assert_eq!(hp.value, Some(-100.0));
        let narrow = view_window(&derivation, prefix, Window::new(1.0, 6.0).expect("narrow"));
        let hp = window_metric(&narrow, Phase::Battle, MetricFamily::HpReadings);
        assert_eq!(hp.value, None);
        assert_eq!(hp.status, MetricStatus::Unavailable);
        assert_eq!(hp.boundary.as_ref().expect("boundary").change, -200.0);
    }

    #[test]
    fn max_hp_and_regeneration_pool_are_readings_not_sums() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 0.0, 1, 0, "maxHealth", FactKind::MaxHp, 1000.0),
                scalar(
                    &source,
                    1.0,
                    2,
                    0,
                    "regenerationHealth",
                    FactKind::RegenerationHealth,
                    0.0,
                ),
                scalar(
                    &source,
                    2.0,
                    3,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    0.0,
                ),
                scalar(
                    &source,
                    3.0,
                    4,
                    0,
                    "regenerationHealth",
                    FactKind::RegenerationHealth,
                    200.0,
                ),
                scalar(
                    &source,
                    4.0,
                    5,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    50.0,
                ),
                scalar(
                    &source,
                    5.0,
                    6,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    120.0,
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let max_hp = summary_metric(&derivation, Phase::Battle, MetricFamily::MaxHp);
        assert_eq!(max_hp.value, None);
        assert_eq!(max_hp.status, MetricStatus::Known);
        assert_eq!(max_hp.samples.len(), 1);
        assert_eq!(max_hp.anchors.len(), 1);
        let pool = summary_metric(&derivation, Phase::Battle, MetricFamily::RegenerationPool);
        assert_eq!(pool.value, None);
        assert_eq!(pool.status, MetricStatus::Known);
        assert_eq!(pool.samples.len(), 2);
        assert_eq!(pool.anchors.len(), 2);
        let regen = summary_metric(&derivation, Phase::Battle, MetricFamily::RegeneratedHealth);
        assert_eq!(regen.value, Some(120.0));
        assert_eq!(regen.status, MetricStatus::Known);
        assert_eq!(regen.samples.len(), 2);
        let prefix = batch(5.0, 6);
        let early = view_window(&derivation, prefix, Window::new(0.0, 2.0).expect("window"));
        let max_hp = window_metric(&early, Phase::Battle, MetricFamily::MaxHp);
        assert_eq!(max_hp.value, None);
        assert_eq!(max_hp.status, MetricStatus::Unavailable);
        let pool = window_metric(&early, Phase::Battle, MetricFamily::RegenerationPool);
        assert_eq!(pool.value, None);
        assert_eq!(pool.status, MetricStatus::Known);
        assert_eq!(pool.samples.len(), 1);
        let regen = window_metric(&early, Phase::Battle, MetricFamily::RegeneratedHealth);
        assert_eq!(regen.value, None);
        assert_eq!(regen.status, MetricStatus::Unavailable);
        let crossing = view_window(&derivation, prefix, Window::new(0.0, 3.5).expect("window"));
        let regen = window_metric(&crossing, Phase::Battle, MetricFamily::RegeneratedHealth);
        assert_eq!(regen.value, None);
        assert!(
            regen
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::CrossesWindow)
        );
    }

    #[test]
    fn budget_truncates_at_batch_boundary_and_reports_first_incomplete_batch() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 5.0, 1, 0, "self", Some("enemy"), 10.0),
                damage(&source, 5.0, 1, 1, "self", Some("enemy"), 20.0),
                damage(&source, 10.0, 2, 0, "self", Some("enemy"), 30.0),
                damage(&source, 10.0, 2, 1, "self", Some("enemy"), 40.0),
            ],
        );
        let input = fixture.verified();
        let budget = DerivationBudget {
            max_samples: 2,
            max_facts: 100,
            max_batches: 100,
        };
        let derivation = derive(&input, &budget).expect("bounded derive");
        assert_eq!(derivation.truncated_at(), Some(batch(10.0, 2)));
        assert_eq!(derivation.samples().len(), 2);
        assert_eq!(derivation.budget().batches, 1);
        assert!(has_code(&derivation, DeriveDiagnosticCode::BudgetTruncated));
        let before = view_prefix(&derivation, batch(5.0, 1));
        assert!(
            !before
                .diagnostics
                .iter()
                .any(|item| item.code == DeriveDiagnosticCode::BudgetTruncated)
        );
        let after = view_prefix(&derivation, batch(10.0, 2));
        assert!(
            after
                .diagnostics
                .iter()
                .any(|item| item.code == DeriveDiagnosticCode::BudgetTruncated)
        );
        let rejected = derive(
            &input,
            &DerivationBudget {
                max_samples: 10,
                max_facts: 1,
                max_batches: 100,
            },
        );
        assert!(matches!(
            rejected,
            Err(DerivationError::BudgetExceeded {
                needed: 4,
                allowed: 1
            })
        ));
        let rejected = derive(
            &input,
            &DerivationBudget {
                max_samples: 10,
                max_facts: 100,
                max_batches: 1,
            },
        );
        assert!(matches!(
            rejected,
            Err(DerivationError::BudgetExceeded {
                needed: 2,
                allowed: 1
            })
        ));
    }

    #[test]
    fn derive_until_rejects_before_constructing_samples_over_budget() {
        // 100 批 × 每批 5 条事实：全量 500 样本。前缀重建必须在批次边界、构造样本
        // 之前受 max_samples 约束，不能先建完前缀再报告预算不足。
        let source = unit_source();
        let mut facts = Vec::new();
        for record in 1..=100_u64 {
            for sub in 0..5_u32 {
                facts.push(damage(
                    &source,
                    record as f64,
                    record,
                    sub,
                    "self",
                    Some("enemy"),
                    10.0,
                ));
            }
        }
        let fixture = Fixture::new(&source, facts);
        let input = fixture.verified();
        let total = derive(&input, &DerivationBudget::default())
            .expect("完整派生")
            .samples()
            .len();
        assert_eq!(total, 500);

        for max in [0_usize, 1, 4] {
            reset_constructed_samples();
            let error = derive_until(
                &input,
                &DerivationBudget {
                    max_samples: max,
                    ..DerivationBudget::default()
                },
                batch(3.0, 3),
            )
            .err()
            .expect("预算不足必须返回错误");
            assert!(
                matches!(
                    error,
                    DerivationError::BudgetExceeded {
                        needed: 5,
                        allowed
                    } if allowed == max
                ),
                "max_samples={max} 实际错误：{error:?}"
            );
            assert_eq!(
                constructed_samples(),
                0,
                "max_samples={max} 不得在失败前构造任何样本"
            );
        }

        // 预算 5 恰好覆盖第一批：只构造 5 个；第二批预留 10 超限时失败，不构造全量。
        reset_constructed_samples();
        let error = derive_until(
            &input,
            &DerivationBudget {
                max_samples: 5,
                ..DerivationBudget::default()
            },
            batch(3.0, 3),
        )
        .err()
        .expect("第二批超限");
        assert!(matches!(
            error,
            DerivationError::BudgetExceeded {
                needed: 10,
                allowed: 5
            }
        ));
        assert_eq!(constructed_samples(), 5);
        assert!(constructed_samples() < total);

        // 单批大事实量：预算 1 时也必须在该批构造前失败，不得先构造整批 200 个样本。
        let mut single_batch = Vec::new();
        for sub in 0..200_u32 {
            single_batch.push(damage(&source, 1.0, 1, sub, "self", Some("enemy"), 10.0));
        }
        let large = Fixture::new(&source, single_batch);
        let large_input = large.verified();
        reset_constructed_samples();
        let error = derive_until(
            &large_input,
            &DerivationBudget {
                max_samples: 1,
                ..DerivationBudget::default()
            },
            batch(2.0, 2),
        )
        .err()
        .expect("单批大事实量也应早停");
        assert!(matches!(
            error,
            DerivationError::BudgetExceeded {
                needed: 200,
                allowed: 1
            }
        ));
        assert_eq!(constructed_samples(), 0, "不得先构造整批样本");
    }

    #[test]
    fn derive_until_accepts_exact_prefix_budget() {
        // 每批 1 事实 = 1 样本；直到 batch(3,3) 的前缀有 2 个样本，预算 2 恰好通过。
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1.0, 1, 0, "self", Some("enemy"), 10.0),
                damage(&source, 2.0, 2, 0, "self", Some("enemy"), 20.0),
                damage(&source, 3.0, 3, 0, "self", Some("enemy"), 30.0),
            ],
        );
        let input = fixture.verified();
        reset_constructed_samples();
        let derivation = derive_until(
            &input,
            &DerivationBudget {
                max_samples: 2,
                ..DerivationBudget::default()
            },
            batch(3.0, 3),
        )
        .expect("exact 预算应通过");
        assert_eq!(derivation.samples().len(), 2);
        assert_eq!(derivation.truncated_at(), Some(batch(3.0, 3)));
        assert_eq!(constructed_samples(), 2);
    }

    #[test]
    fn derive_until_strict_budget_is_conservative_for_fact_heavy_batches() {
        // 首批 5 条 HP 只生成 4 个样本；批次预留按事实数 5 计，因此预算 4 保守拒绝。
        // 这是「诚实保守」边界：调用方判 Indeterminate，不截断前缀、不误判 wire。
        let source = unit_source();
        let mut facts = Vec::new();
        let mut hp = 20_000.0;
        for sub in 0..5_u32 {
            facts.push(scalar(&source, 1.0, 1, sub, "health", FactKind::Hp, hp));
            hp -= 100.0;
        }
        for sub in 0..5_u32 {
            facts.push(scalar(&source, 2.0, 2, sub, "health", FactKind::Hp, hp));
            hp -= 100.0;
        }
        let fixture = Fixture::new(&source, facts);
        let input = fixture.verified();
        let error = derive_until(
            &input,
            &DerivationBudget {
                max_samples: 4,
                ..DerivationBudget::default()
            },
            batch(2.0, 2),
        )
        .err()
        .expect("事实预留超限");
        assert!(matches!(
            error,
            DerivationError::BudgetExceeded {
                needed: 5,
                allowed: 4
            }
        ));
        // 预算 5 覆盖事实预留；前缀实际只生成 4 个样本，不误判足够预算。
        reset_constructed_samples();
        let derivation = derive_until(
            &input,
            &DerivationBudget {
                max_samples: 5,
                ..DerivationBudget::default()
            },
            batch(2.0, 2),
        )
        .expect("足够预算应通过");
        assert_eq!(derivation.samples().len(), 4);
        assert_eq!(constructed_samples(), 4);
    }

    #[test]
    fn fact_budget_bounds_firsts_and_snapshots_without_samples() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    1.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    10.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    2.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "B",
                    20.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
                cumulative(
                    &source,
                    3.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "C",
                    30.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
            ],
        );
        let input = fixture.verified();
        let rejected = derive(
            &input,
            &DerivationBudget {
                max_samples: 100,
                max_facts: 2,
                max_batches: 100,
            },
        );
        assert_eq!(
            rejected.err(),
            Some(DerivationError::BudgetExceeded {
                needed: 3,
                allowed: 2
            })
        );
    }

    #[test]
    fn prefix_view_matches_independent_prefix_derivation_at_every_batch() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 0.0, 1, 0, "health", FactKind::Hp, 1000.0),
                scalar(
                    &source,
                    2.0,
                    2,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    0.0,
                ),
                damage(&source, 5.0, 3, 0, "self", Some("enemy"), 100.0),
                cumulative(
                    &source,
                    6.0,
                    4,
                    0,
                    StatCategory::Enemy,
                    "A",
                    50.0,
                    Some(StatisticState::FirstObserved),
                ),
                result(&source, 10.0, 5),
                cumulative(
                    &source,
                    10.0,
                    5,
                    1,
                    StatCategory::Enemy,
                    "A",
                    60.0,
                    Some(StatisticState::Observed),
                ),
                scalar(
                    &source,
                    10.0,
                    5,
                    2,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    10.0,
                ),
                scalar(&source, 12.0, 6, 0, "health", FactKind::Hp, 900.0),
                cumulative(
                    &source,
                    12.0,
                    6,
                    1,
                    StatCategory::Enemy,
                    "A",
                    80.0,
                    Some(StatisticState::Observed),
                ),
                scalar(
                    &source,
                    15.0,
                    7,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    50.0,
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let batches: BTreeSet<BatchKey> = fixture.facts.iter().filter_map(batch_key).collect();
        for prefix in batches {
            let expected = derive_input(&fixture.truncated(prefix).verified());
            let actual = view_prefix(&derivation, prefix);
            let expected_phases = if expected.result_available_at().is_some() {
                vec![Phase::Battle, Phase::Tail]
            } else {
                vec![Phase::Battle]
            };
            assert_eq!(
                actual.phases.len(),
                expected_phases.len(),
                "prefix {prefix:?}"
            );
            for phase in expected_phases {
                let expected_metrics: Vec<DerivedMetric> = expected
                    .summary()
                    .iter()
                    .filter(|metric| metric.phase == phase)
                    .cloned()
                    .collect();
                let actual_metrics = actual
                    .phases
                    .iter()
                    .find(|item| item.phase == phase)
                    .expect("actual phase")
                    .metrics
                    .clone();
                assert_eq!(
                    actual_metrics, expected_metrics,
                    "metrics {prefix:?} {phase:?}"
                );
                let expected_coverage: Vec<ChannelCoverage> = expected
                    .coverage()
                    .iter()
                    .filter(|item| item.phase == phase)
                    .cloned()
                    .collect();
                let actual_coverage = actual
                    .phases
                    .iter()
                    .find(|item| item.phase == phase)
                    .expect("actual phase")
                    .coverage
                    .clone();
                assert_eq!(
                    actual_coverage, expected_coverage,
                    "coverage {prefix:?} {phase:?}"
                );
            }
            assert_eq!(
                actual.result_visible,
                expected.result_available_at().is_some(),
                "result visibility {prefix:?}"
            );
            assert_eq!(
                actual.diagnostics,
                expected.diagnostics(),
                "diagnostics {prefix:?}"
            );
        }
    }

    #[test]
    fn empty_input_returns_unavailable_metrics_and_missing_diagnostics() {
        let source = unit_source();
        let envelope = AnalysisEnvelope {
            schema_version: SCHEMA_VERSION.into(),
            source_id: source,
            generation_state: GenerationState::Unavailable,
            channels: vec![ChannelAvailability {
                channel: Channel::Hp,
                availability: ChannelState::Unknown,
            }],
            facts: vec![],
            metrics: vec![],
            revisions: vec![],
            diagnostics: vec![],
            result_available_at: None,
        };
        let payload = AnalysisPayload::from_envelope(&envelope).expect("empty envelope");
        let objects = object_set();
        let context = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("self"),
            recorded_end_s: Some(10.0),
        };
        let input = VerifiedInput::verify(&payload, &context).expect("empty verified");
        let derivation = derive_input(&input);
        assert!(derivation.samples().is_empty());
        assert!(derivation.coverage().is_empty());
        assert!(derivation.summary().iter().all(|metric| {
            metric.phase == Phase::Battle
                && metric.value.is_none()
                && metric.status == MetricStatus::Unavailable
        }));
        assert!(has_code(&derivation, DeriveDiagnosticCode::MissingChannel));
        assert!(has_code(
            &derivation,
            DeriveDiagnosticCode::MissingBattleResult
        ));
        let view = view_prefix(&derivation, batch(0.0, 1));
        assert_eq!(view.available_at, None);
        assert_eq!(view.phases.len(), 1);
        assert!(!view.result_visible);
    }

    #[test]
    fn cumulative_coverage_exposes_key_endpoints_and_open_support() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    5.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "B",
                    50.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let ids: HashSet<&str> = derivation
            .samples()
            .iter()
            .map(|sample| sample.id.as_str())
            .collect();
        assert_eq!(ids.len(), derivation.samples().len());
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, Some(50.0));
        let endpoint = metric.endpoint.as_ref().expect("endpoint");
        assert_eq!(endpoint.value, 200.0);
        assert_eq!(endpoint.at, batch(10.0, 3));
        let reasons: HashSet<UnknownReason> =
            metric.unknown.iter().map(|item| item.reason).collect();
        assert!(reasons.contains(&UnknownReason::FirstObserved));
        assert!(reasons.contains(&UnknownReason::NewWeaponObserved));
        assert!(reasons.contains(&UnknownReason::OpenEnd));
        let coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::CumulativeEnemy && item.phase == Phase::Battle)
            .expect("coverage");
        assert!(!coverage.closed_start);
        assert!(!coverage.closed_end);
        assert_eq!(coverage.observations, 3);
        assert_eq!(coverage.conflicts, 0);
        assert_eq!(
            coverage.endpoint.as_ref().map(|item| item.value),
            Some(200.0)
        );
        assert!(
            coverage
                .support
                .iter()
                .any(|item| item.start == Some(batch(0.0, 1)) && item.end == Some(batch(10.0, 3)))
        );
    }

    #[test]
    fn same_clock_zero_length_supports_obey_left_open_window() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    10.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
                scalar(&source, 10.0, 3, 0, "health", FactKind::Hp, 1000.0),
                scalar(&source, 10.0, 4, 0, "health", FactKind::Hp, 900.0),
                scalar(
                    &source,
                    10.0,
                    5,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    0.0,
                ),
                scalar(
                    &source,
                    10.0,
                    6,
                    0,
                    "regeneratedHealth",
                    FactKind::RegeneratedHealth,
                    50.0,
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let prefix = batch(10.0, 6);
        let left_open = view_window(
            &derivation,
            prefix,
            Window::new(10.0, 20.0).expect("left-open window"),
        );
        assert_eq!(
            window_metric(&left_open, Phase::Battle, MetricFamily::EnemyCumulative).value,
            None
        );
        assert_eq!(
            window_metric(&left_open, Phase::Battle, MetricFamily::HpReadings).value,
            None
        );
        assert_eq!(
            window_metric(&left_open, Phase::Battle, MetricFamily::RegeneratedHealth).value,
            None
        );
        let left_closed = view_window(
            &derivation,
            prefix,
            Window::new(0.0, 10.0).expect("left-closed window"),
        );
        assert_eq!(
            window_metric(&left_closed, Phase::Battle, MetricFamily::EnemyCumulative).value,
            Some(50.0)
        );
        assert_eq!(
            window_metric(&left_closed, Phase::Battle, MetricFamily::HpReadings).value,
            Some(-100.0)
        );
        assert_eq!(
            window_metric(&left_closed, Phase::Battle, MetricFamily::RegeneratedHealth).value,
            Some(50.0)
        );
    }

    #[test]
    fn endpoint_survives_later_tail_observation() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    1.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    2.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
                result(&source, 3.0, 3),
                cumulative(
                    &source,
                    4.0,
                    4,
                    0,
                    StatCategory::Enemy,
                    "A",
                    200.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let battle = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        let battle_endpoint = battle.endpoint.as_ref().expect("battle endpoint");
        assert_eq!(battle_endpoint.value, 150.0);
        assert_eq!(battle_endpoint.components.len(), 1);
        let tail = summary_metric(&derivation, Phase::Tail, MetricFamily::EnemyCumulative);
        assert_eq!(
            tail.endpoint.as_ref().map(|endpoint| endpoint.value),
            Some(200.0)
        );
        let before = view_prefix(&derivation, batch(2.0, 2));
        let before_endpoint = view_metric(&before, Phase::Battle, MetricFamily::EnemyCumulative)
            .endpoint
            .as_ref()
            .expect("before endpoint");
        assert_eq!(before_endpoint, battle_endpoint);
    }

    #[test]
    fn prefix_diagnostics_do_not_depend_on_future_result_or_channel() {
        let source_a = source_id(b"tp15-future-a");
        let source_b = source_id(b"tp15-future-b");
        let base = Fixture::new(
            &source_a,
            vec![damage(&source_a, 5.0, 1, 0, "self", Some("enemy"), 100.0)],
        );
        let future = Fixture::new(
            &source_b,
            vec![
                damage(&source_b, 5.0, 1, 0, "self", Some("enemy"), 100.0),
                result(&source_b, 10.0, 2),
                scalar(&source_b, 12.0, 3, 0, "health", FactKind::Hp, 500.0),
            ],
        );
        let base_input = base.verified();
        let future_input = future.verified();
        let base_derivation = derive_input(&base_input);
        let future_derivation = derive_input(&future_input);
        let prefix = batch(5.0, 1);
        let base_view = view_prefix(&base_derivation, prefix);
        let future_view = view_prefix(&future_derivation, prefix);
        assert!(!base_view.result_visible);
        assert!(!future_view.result_visible);
        assert_eq!(base_view.available_at, future_view.available_at);
        assert_eq!(base_view.diagnostics, future_view.diagnostics);
        assert_eq!(base_view.phases.len(), future_view.phases.len());
        for (base_phase, future_phase) in base_view.phases.iter().zip(&future_view.phases) {
            assert_eq!(base_phase.phase, future_phase.phase);
            assert_eq!(base_phase.metrics, future_phase.metrics);
            assert_eq!(base_phase.coverage, future_phase.coverage);
        }
    }

    #[test]
    fn arithmetic_overflow_is_explicit_not_silent() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1.0, 1, 0, "self", Some("enemy"), f64::MAX),
                cumulative(
                    &source,
                    1.0,
                    1,
                    1,
                    StatCategory::Enemy,
                    "A",
                    f64::MAX,
                    Some(StatisticState::FirstObserved),
                ),
                damage(&source, 2.0, 2, 0, "self", Some("enemy"), f64::MAX),
                cumulative(
                    &source,
                    2.0,
                    2,
                    1,
                    StatCategory::Enemy,
                    "B",
                    f64::MAX,
                    Some(StatisticState::NewWeaponObserved),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let incoming = summary_metric(&derivation, Phase::Battle, MetricFamily::IncomingEvents);
        assert_eq!(incoming.value, None);
        assert_eq!(incoming.status, MetricStatus::Unavailable);
        assert!(
            incoming
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::ArithmeticOverflow)
        );
        let enemy = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(enemy.value, None);
        assert!(enemy.endpoint.is_none());
        assert!(
            enemy
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::ArithmeticOverflow)
        );
        let coverage = derivation
            .coverage()
            .iter()
            .find(|item| item.channel == Channel::CumulativeEnemy && item.phase == Phase::Battle)
            .expect("enemy coverage");
        assert!(coverage.endpoint.is_none());
        assert!(
            coverage
                .unknown
                .iter()
                .any(|item| item.reason == UnknownReason::ArithmeticOverflow)
        );
        assert!(derivation.diagnostics().iter().any(|item| {
            item.code == DeriveDiagnosticCode::ArithmeticOverflow
                && item.channel == Some(Channel::DamageReceived)
        }));
        assert!(derivation.diagnostics().iter().any(|item| {
            item.code == DeriveDiagnosticCode::ArithmeticOverflow
                && item.channel == Some(Channel::CumulativeEnemy)
        }));
    }

    #[test]
    fn support_merge_keeps_nested_chain_and_gap() {
        let nested = merge_supports(vec![
            SupportInterval::between(batch(0.0, 1), batch(20.0, 2)),
            SupportInterval::between(batch(5.0, 3), batch(10.0, 4)),
        ]);
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].start, Some(batch(0.0, 1)));
        assert_eq!(nested[0].end, Some(batch(20.0, 2)));
        let same_start = merge_supports(vec![
            SupportInterval::between(batch(0.0, 1), batch(10.0, 2)),
            SupportInterval::between(batch(0.0, 1), batch(20.0, 3)),
        ]);
        assert_eq!(same_start.len(), 1);
        assert_eq!(same_start[0].end, Some(batch(20.0, 3)));
        let chain = merge_supports(vec![
            SupportInterval::between(batch(0.0, 1), batch(10.0, 2)),
            SupportInterval::between(batch(10.0, 2), batch(20.0, 3)),
            SupportInterval::between(batch(20.0, 3), batch(30.0, 4)),
        ]);
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].start, Some(batch(0.0, 1)));
        assert_eq!(chain[0].end, Some(batch(30.0, 4)));
        let gap = merge_supports(vec![
            SupportInterval::between(batch(0.0, 1), batch(10.0, 2)),
            SupportInterval::between(batch(15.0, 3), batch(25.0, 4)),
        ]);
        assert_eq!(gap.len(), 2);
        assert_eq!(gap[0].end, Some(batch(10.0, 2)));
        assert_eq!(gap[1].start, Some(batch(15.0, 3)));
    }

    #[test]
    fn nested_support_intervals_merge_through_metric() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    5.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "B",
                    50.0,
                    Some(StatisticState::NewWeaponObserved),
                ),
                cumulative(
                    &source,
                    10.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "B",
                    90.0,
                    Some(StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    20.0,
                    4,
                    0,
                    StatCategory::Enemy,
                    "A",
                    200.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, Some(140.0));
        assert_eq!(metric.support.len(), 1);
        assert_eq!(metric.support[0].start, Some(batch(0.0, 1)));
        assert_eq!(metric.support[0].end, Some(batch(20.0, 4)));
    }

    #[test]
    fn same_batch_intermediate_decrease_is_conflict() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    0.0,
                    1,
                    0,
                    StatCategory::Enemy,
                    "A",
                    100.0,
                    Some(StatisticState::FirstObserved),
                ),
                cumulative(
                    &source,
                    5.0,
                    2,
                    0,
                    StatCategory::Enemy,
                    "A",
                    200.0,
                    Some(StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    5.0,
                    2,
                    1,
                    StatCategory::Enemy,
                    "A",
                    150.0,
                    Some(StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    10.0,
                    3,
                    0,
                    StatCategory::Enemy,
                    "A",
                    170.0,
                    Some(StatisticState::Observed),
                ),
            ],
        );
        let input = fixture.verified();
        let derivation = derive_input(&input);
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(&sample.kind, SampleKind::CumulativeDelta { .. }))
            .collect();
        assert_eq!(samples.len(), 2);
        assert_eq!(
            samples[0].status,
            SampleStatus::Conflict(ConflictKind::CumulativeDecrease)
        );
        assert_eq!(samples[0].value, None);
        assert_eq!(samples[0].observed, Some(50.0));
        assert_eq!(samples[1].status, SampleStatus::Known);
        assert_eq!(samples[1].value, Some(20.0));
        let metric = summary_metric(&derivation, Phase::Battle, MetricFamily::EnemyCumulative);
        assert_eq!(metric.value, Some(20.0));
        assert_eq!(metric.status, MetricStatus::Conflict);
    }
}
