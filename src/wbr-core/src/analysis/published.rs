//! D28 TP16 B02：`wbr.analysis/v2` 发布 wire 的显式协议类型与独立语义校验。
//!
//! 纪律（合同见 `.scratch/d28-tp16/dsh-contract-plan.md` §3／§4 与 Design §10.4）：
//!
//! - 本模块是 wire 投影层；派生、组织与修订语义仍在 `derive`／`segments`／`revision`，
//!   这里不新写第二套合并、归约或修订规则。
//! - 构造只有“从 canonical 到投影”这一条路径：发布与校验使用同一构造生成期望值，
//!   不按 wire 自称反造期望，也不把内部 `Debug` 形态当协议。
//! - 已知字段严格（`deny_unknown_fields`）；未知原值不进入 v2 已知键。
//! - `validate` 从**已验证 v1 输入**确定性重建派生与修订日志，逐字段对照后才授信；
//!   结构合法与自哈希都不构成授信。
//! - 首版不发布状态检查点、自证摘要与 extensions；逻辑 ID 允许多个历史定义，
//!   以 def_id 引用，任意时刻活跃逻辑 ID 唯一。
//! - 预算检查先于发布投影的复制与规范结果构建；输入 `AnalysisPayload` 的首次解析
//!   内存已由调用方承担，此处如实不宣称零拷贝。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::derive::{
    BatchKey, ChannelCoverage, ConflictKind, CoverageClaim, CumulativeEndpoint, DamageDirection,
    Derivation, DerivationBudget, DerivationError, DeriveDiagnostic, DeriveDiagnosticCode,
    DerivedMetric, HpAnchor, HpBoundary, InputError, KeyEndpoint, MetricFamily, MetricSample,
    MetricScope, MetricStatus, MetricUnit, Phase, RULES_VERSION, SampleKind, SampleStatus,
    SupportInterval, SupportKind, UnknownReason, UnknownSupport, VerifiedInput, Window, derive,
    derive_until,
};
use super::revision::{
    ChangeReason, DefinitionDump, DefinitionRecord, REVISION_VERSION, RevisionBudget,
    RevisionChange, RevisionDiagnostic, RevisionDiagnosticCode, RevisionEntry, RevisionError,
    RevisionLog, RevisionQueryBudget, RevisionUsage, RevisionView, SelectionAnchor,
    SelectionResolution,
};
use super::segments::{EvidenceTheme, MergeParameters, SegmentError, segments_metric};
use super::{AnalysisPayload, AnalysisValidationError, Channel, StatCategory, ValidationContext};

/// 顶层 v2 允许的五个键；其余键一律拒绝（敏感键单独给 `SensitiveKey`）。
const TOP_LEVEL_FIELDS: [&str; 5] = [
    "schema_version",
    "identity",
    "input",
    "derivation",
    "segments",
];

/// 已知敏感键名；出现即拒绝，不降级为普通未知字段。
const SENSITIVE_KEYS: [&str; 8] = [
    "source_path",
    "path",
    "db_id",
    "player_id",
    "account_id",
    "nickname",
    "replay_path",
    "file_path",
];

/// v2 顶层协议版本；未知版本一律 `unsupported`，不尝试历史代码。
pub const SCHEMA_VERSION: &str = "wbr.analysis/v2";

/// 定义数上限（三类合计）；与修订池默认预算同量级，超限判 `indeterminate`。
pub const MAX_DEFINITIONS: usize = 200_000;
/// 修订条目上限。
pub const MAX_REVISIONS: usize = 200_000;
/// 单次发布／校验的变更事件上限（对照槽预算的一部分）。
pub const MAX_CHANGES: usize = 2_000_000;
/// 派生投影条目上限（样本＋汇总＋覆盖＋诊断）。
pub const MAX_DERIVATION_ITEMS: usize = 400_000;
/// 对照槽上限；构建与对照各一次，不逐前缀比较。
pub const MAX_COMPARE_SLOTS: usize = 2_000_000;
/// wire 全树节点上限（复制前有界扫描）。默认值与真实 Maine／Druid 实测对照。
pub const MAX_WIRE_NODES: usize = 1_000_000;
/// wire 全树估算字节上限；宽松估算，只用于拒绝异常放大，不冒充精确文本长度。
pub const MAX_WIRE_BYTES: usize = 64 * 1024 * 1024;
/// wire 全树嵌套深度上限；扫描自身空间随深度有界。
pub const MAX_WIRE_DEPTH: usize = 32;

// ---------------------------------------------------------------------------
// 校验状态与错误
// ---------------------------------------------------------------------------

/// 校验后的可用状态。不可用状态经错误返回，不构造 `ValidatedPublished`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishedState {
    /// 与当前规则／参数下的完整重建成效一致。
    Verified,
    /// 合法部分结果：声明的已覆盖前缀与重建一致，中断点明确。
    PartialVerified,
}

/// 顶层解析结果：只判版本，不做结构或语义校验。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishedParse {
    /// 顶层声明为 v2；仍需 `validate` 才能授信。
    DeclaredV2,
    /// 其他版本（含 v1 与未来版本）；调用方按 `unsupported` 或 `input_only` 降级。
    OtherVersion,
    /// 不是对象或缺少字符串 `schema_version`。
    NotAnalysis,
}

/// 解析顶层版本；不读取 v2 内部字段，不分配派生结构。
pub fn parse(raw: &AnalysisPayload) -> PublishedParse {
    match raw.0.get("schema_version").and_then(Value::as_str) {
        Some(SCHEMA_VERSION) => PublishedParse::DeclaredV2,
        Some(_) => PublishedParse::OtherVersion,
        None => PublishedParse::NotAnalysis,
    }
}

/// 不支持的原因：版本、规则或参数不在当前支持集合内。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// 顶层 `schema_version` 不是 `wbr.analysis/v2`。
    SchemaVersion,
    /// `identity.rules_version` 不是当前规则版本。
    RulesVersion,
    /// `identity.revision_version` 不是当前修订版本。
    RevisionVersion,
    /// `merge_parameters` 无法构造，或 `parameters_identity` 复算不一致。
    MergeParameters,
}

/// 语义无效的原因。只用于诊断与负例区分；授信判据始终是完整对照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidReason {
    /// 顶层结构、字段类型或未知字段不合法。
    Structure,
    /// 出现已知的敏感键名（路径、账号、昵称等），拒绝而非降级。
    SensitiveKey,
    /// 内部 v1 输入在当前 roster／本舰／记录终点上下文下校验失败。
    InputValidation,
    /// `identity.input_digest` 与已验证输入复算值不一致。
    InputDigest,
    /// 派生投影与确定性重建结果不一致。
    DerivationMismatch,
    /// 定义投影与重建定义不一致，或 def_id 复算不一致。
    DefinitionMismatch,
    /// 修订事件与重建日志不一致（事件顺序、引用或原因）。
    RevisionMismatch,
    /// 构建边界、覆盖或完成状态与重建不一致。
    BuildMismatch,
    /// 引用封闭失败：未知 def_id、kind 不匹配或逻辑 ID 引用不是候选。
    DefinitionReference,
    /// 事件时间乱序、重复或不是输入事实批次。
    ReplayOrder,
    /// 当前前缀引用了未来事实（首版 v2 不发布未来指针，出现即视为伪造）。
    FutureData,
    /// 已发布索引与修订序列不一致。
    IndexMismatch,
    /// `build.usage` 与 wire 自身计数不自洽。
    UsageMismatch,
    /// 算术或比较超过对照槽预算，无法完成授信。
    CompareBudget,
}

/// 预算不足的阶段；`indeterminate` 不冒充完整，也不判 `invalid`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndeterminateStage {
    /// wire 全树扫描预算（节点／估算字节／深度／引用槽）不足。
    Wire,
    /// 派生预算（事实／批次／样本）不足。
    Derivation,
    /// 修订日志构建预算（条目／定义／引用槽）不足。
    Revision,
    /// 对照槽预算（wire 与 canonical 投影规模）不足。
    Compare,
}

/// v2 校验错误。三个分支对应合同状态：`unsupported`／`invalid`／`indeterminate`。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublishedValidationError {
    #[error("不支持的分析发布版本：{0:?}")]
    Unsupported(UnsupportedReason),
    #[error("分析发布语义无效：{reason:?}{path:?}")]
    Invalid {
        /// 无效类别；负例按此断言，不靠字符串。
        reason: InvalidReason,
        /// 首个差异位置；无定位信息时为 `None`。
        path: Option<String>,
    },
    #[error("分析发布校验预算不足：{0:?}")]
    Indeterminate(IndeterminateStage),
}

impl PublishedValidationError {
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }

    pub fn is_indeterminate(&self) -> bool {
        matches!(self, Self::Indeterminate(_))
    }

    pub fn invalid_reason(&self) -> Option<InvalidReason> {
        match self {
            Self::Invalid { reason, .. } => Some(*reason),
            _ => None,
        }
    }
}

fn invalid(reason: InvalidReason) -> PublishedValidationError {
    PublishedValidationError::Invalid { reason, path: None }
}

fn invalid_at(reason: InvalidReason, path: impl Into<String>) -> PublishedValidationError {
    PublishedValidationError::Invalid {
        reason,
        path: Some(path.into()),
    }
}

/// 校验预算：派生、修订、wire 全树扫描与对照各一份；默认值来自工程提案。
///
/// 默认值与真实 Maine／Druid wire 实测规模对照过（见 `.scratch/d28-tp16/b02/r1-results.md`），
/// 不套用 v1 的过小总预算；调用方可显式收紧或放宽。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationBudget {
    /// 派生预算；构造与校验共用同一默认值，避免两侧语义漂移。
    pub derivation: DerivationBudget,
    /// 修订日志构建预算。
    pub revision: RevisionBudget,
    /// 对照槽上限：wire 引用槽＋语义条目＋canonical 投影规模共用此预算。
    pub max_compare_slots: usize,
    /// wire 全树节点上限（复制前扫描）。
    pub max_wire_nodes: usize,
    /// wire 全树估算字节上限（复制前扫描；宽松估算，不是精确文本长度）。
    pub max_wire_bytes: usize,
    /// wire 全树嵌套深度上限（复制前扫描）。
    pub max_wire_depth: usize,
}

impl Default for VerificationBudget {
    fn default() -> Self {
        Self {
            derivation: DerivationBudget::default(),
            revision: RevisionBudget::default(),
            max_compare_slots: MAX_COMPARE_SLOTS,
            max_wire_nodes: MAX_WIRE_NODES,
            max_wire_bytes: MAX_WIRE_BYTES,
            max_wire_depth: MAX_WIRE_DEPTH,
        }
    }
}

/// 发布投影构造错误；只发生在内部不变量被破坏或序列化失败时。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublishedBuildError {
    #[error("定义池槽位或定义映射损坏")]
    CorruptPool,
    #[error("定义内容与发布投影结构不一致")]
    ContentMismatch,
    #[error("发布投影序列化失败")]
    Serialize,
}

/// 查询错误：复用修订与组织模块的结构化错误，不吞成字符串。
///
/// 复用的错误类型不带 `Clone`／`PartialEq`，因此本类型只提供结构化原因与 `Display`。
#[derive(Debug, thiserror::Error)]
pub enum PublishedQueryError {
    #[error(transparent)]
    Revision(#[from] RevisionError),
    #[error(transparent)]
    Segment(#[from] SegmentError),
    /// 请求越过已通过校验的已发布前缀（部分发布不得读取未发布历史）。
    #[error("查询越过已发布前缀：请求 {requested:?}，已覆盖 {covered:?}")]
    OutsidePublishedPrefix {
        /// 请求的前缀。
        requested: BatchKey,
        /// 已发布覆盖点；零覆盖时为 `None`。
        covered: Option<BatchKey>,
    },
}

// ---------------------------------------------------------------------------
// 基础投影类型
// ---------------------------------------------------------------------------

macro_rules! published_copy_enum {
    ($(#[$doc:meta])* $name:ident from $source:ty { $($variant:ident),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($variant),+
        }

        impl From<$source> for $name {
            fn from(value: $source) -> Self {
                match value {
                    $(<$source>::$variant => Self::$variant),+
                }
            }
        }

        impl From<$name> for $source {
            fn from(value: $name) -> Self {
                match value {
                    $($name::$variant => Self::$variant),+
                }
            }
        }
    };
}

published_copy_enum!(
    /// 通知阶段；只是通知批次划分，不是真实战斗结束时刻。
    PublishedPhase from Phase { Battle, Tail }
);
published_copy_enum!(
    /// 支持区间类型。
    PublishedSupportKind from SupportKind { Point, Between }
);
published_copy_enum!(
    /// 未知支持原因；保留原始原因，不折叠为统一「未知」。
    PublishedUnknownReason from UnknownReason {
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
);
published_copy_enum!(
    /// 冲突原因。
    PublishedConflictKind from ConflictKind {
        CumulativeDecrease,
        RegenerationDecrease,
        InvalidResetState,
        AmbiguousDirection,
    }
);
published_copy_enum!(
    /// 伤害方向；歧义方向不得当成单向事件。
    PublishedDamageDirection from DamageDirection { Incoming, Outgoing, Ambiguous }
);
published_copy_enum!(
    /// 指标族。
    PublishedMetricFamily from MetricFamily {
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
);
published_copy_enum!(
    /// 指标量纲。
    PublishedMetricUnit from MetricUnit { Damage, Health, Events }
);
published_copy_enum!(
    /// 指标状态；`known` 不代表通道完整或覆盖闭合。
    PublishedMetricStatus from MetricStatus { Known, Partial, Conflict, Unavailable }
);
published_copy_enum!(
    /// 覆盖声明。
    PublishedCoverageClaim from CoverageClaim { Bounded, ObservedNotifications }
);
published_copy_enum!(
    /// 派生诊断代码（有限集合）。
    PublishedDeriveDiagnosticCode from DeriveDiagnosticCode {
        MissingChannel,
        MissingBattleResult,
        ObservationLimited,
        CumulativeReset,
        RegenerationDecrease,
        AmbiguousDirection,
        BudgetTruncated,
        ArithmeticOverflow,
    }
);
published_copy_enum!(
    /// 中性证据主题。
    PublishedEvidenceTheme from EvidenceTheme {
        RecordedDamageIncoming,
        RecordedDamageOutgoing,
        RecordedDamageAmbiguous,
        CumulativeEnemy,
        CumulativeSpot,
        CumulativeAgro,
        Regeneration,
        HpReadout,
    }
);
published_copy_enum!(
    /// 修订变更原因；是派生诊断信息，不改变事件语义。
    PublishedChangeReason from ChangeReason {
        FirstObservation,
        SupportExtended,
        ThemeUnion,
        AnchorAdvanced,
        ContextAttached,
        ObjectsChanged,
        StatusChanged,
        ClusterMerged,
        Retired,
    }
);
published_copy_enum!(
    /// 修订构建诊断代码。
    PublishedRevisionDiagnosticCode from RevisionDiagnosticCode {
        LogBudgetTruncated,
        SegmentBudgetTruncated,
        DefinitionBudgetTruncated,
    }
);

/// 受校验的批次键；时间位模式与记录序号一起构成稳定通知点。
///
/// `PartialEq` 用 `to_bits` 比较，`-0.0` 与 `0.0` 不算相同，避免浮点文本改写。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedBatchKey {
    pub t_s: f64,
    pub record_index: u64,
}

impl PartialEq for PublishedBatchKey {
    fn eq(&self, other: &Self) -> bool {
        self.t_s.to_bits() == other.t_s.to_bits() && self.record_index == other.record_index
    }
}

impl Eq for PublishedBatchKey {}

impl PartialOrd for PublishedBatchKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PublishedBatchKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.t_s
            .total_cmp(&other.t_s)
            .then(self.record_index.cmp(&other.record_index))
    }
}

impl From<BatchKey> for PublishedBatchKey {
    fn from(value: BatchKey) -> Self {
        Self {
            t_s: value.t_s(),
            record_index: value.record_index(),
        }
    }
}

impl From<&BatchKey> for PublishedBatchKey {
    fn from(value: &BatchKey) -> Self {
        Self::from(*value)
    }
}

impl PublishedBatchKey {
    /// 转回核心批次键；`t_s` 非有限或序号越界时返回 `None`。
    pub fn to_batch_key(&self) -> Option<BatchKey> {
        BatchKey::new(self.t_s, self.record_index).ok()
    }
}

/// 左开右闭窗口 `(start_t_s, end_t_s]`；位模式比较，避免 `-0.0` 混同。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedWindow {
    pub start_t_s: f64,
    pub end_t_s: f64,
}

impl PartialEq for PublishedWindow {
    fn eq(&self, other: &Self) -> bool {
        self.start_t_s.to_bits() == other.start_t_s.to_bits()
            && self.end_t_s.to_bits() == other.end_t_s.to_bits()
    }
}

impl Eq for PublishedWindow {}

impl From<Window> for PublishedWindow {
    fn from(value: Window) -> Self {
        Self {
            start_t_s: value.start_t_s(),
            end_t_s: value.end_t_s(),
        }
    }
}

/// 支持区间；`None` 表示首次观察前／最后端点后未知，不是 0 或结束时刻。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSupportInterval {
    pub start: Option<PublishedBatchKey>,
    pub end: Option<PublishedBatchKey>,
    pub kind: PublishedSupportKind,
}

impl From<&SupportInterval> for PublishedSupportInterval {
    fn from(value: &SupportInterval) -> Self {
        Self {
            start: value.start.map(PublishedBatchKey::from),
            end: value.end.map(PublishedBatchKey::from),
            kind: PublishedSupportKind::from(value.kind),
        }
    }
}

/// 样本状态；外部标签与 canonical 序列化形态一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishedSampleStatus {
    Known,
    Unknown(PublishedUnknownReason),
    Conflict(PublishedConflictKind),
}

impl From<SampleStatus> for PublishedSampleStatus {
    fn from(value: SampleStatus) -> Self {
        match value {
            SampleStatus::Known => Self::Known,
            SampleStatus::Unknown(reason) => Self::Unknown(PublishedUnknownReason::from(reason)),
            SampleStatus::Conflict(kind) => Self::Conflict(PublishedConflictKind::from(kind)),
        }
    }
}

/// 样本类型；内部标签 `kind` 与 canonical 形态一致。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublishedSampleKind {
    DamageReceived {
        direction: PublishedDamageDirection,
        actor: Option<String>,
        target: Option<String>,
    },
    CumulativeDelta {
        category: StatCategory,
        weapon: String,
    },
    HpChange {
        previous: StampWire,
        current: StampWire,
    },
    RegenerationDelta,
    RegenerationPoolRead,
    MaxHpRead,
    ResultBoundary,
}

/// v1 通知点投影；与 `analysis::Stamp` 字段同形，用于 HP 前后读数。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StampWire {
    pub t_s: f64,
    pub record_index: u64,
    pub sub_index: u32,
}

impl From<super::Stamp> for StampWire {
    fn from(value: super::Stamp) -> Self {
        Self {
            t_s: value.t_s,
            record_index: value.record_index,
            sub_index: value.sub_index,
        }
    }
}

impl From<&SampleKind> for PublishedSampleKind {
    fn from(value: &SampleKind) -> Self {
        match value {
            SampleKind::DamageReceived {
                direction,
                actor,
                target,
            } => Self::DamageReceived {
                direction: PublishedDamageDirection::from(*direction),
                actor: actor.clone(),
                target: target.clone(),
            },
            SampleKind::CumulativeDelta { category, weapon } => Self::CumulativeDelta {
                category: *category,
                weapon: weapon.clone(),
            },
            SampleKind::HpChange { previous, current } => Self::HpChange {
                previous: StampWire::from(*previous),
                current: StampWire::from(*current),
            },
            SampleKind::RegenerationDelta => Self::RegenerationDelta,
            SampleKind::RegenerationPoolRead => Self::RegenerationPoolRead,
            SampleKind::MaxHpRead => Self::MaxHpRead,
            SampleKind::ResultBoundary => Self::ResultBoundary,
        }
    }
}

/// 指标样本投影：字段与 `MetricSample` 一一对应，不新增、不改名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedMetricSample {
    pub id: String,
    pub kind: PublishedSampleKind,
    pub available_at: PublishedBatchKey,
    pub support: PublishedSupportInterval,
    pub facts: Vec<String>,
    pub phase: PublishedPhase,
    pub status: PublishedSampleStatus,
    pub value: Option<f64>,
    pub observed: Option<f64>,
}

impl From<&MetricSample> for PublishedMetricSample {
    fn from(value: &MetricSample) -> Self {
        Self {
            id: value.id.clone(),
            kind: PublishedSampleKind::from(&value.kind),
            available_at: PublishedBatchKey::from(value.available_at),
            support: PublishedSupportInterval::from(&value.support),
            facts: value.facts.clone(),
            phase: PublishedPhase::from(value.phase),
            status: PublishedSampleStatus::from(value.status),
            value: value.value,
            observed: value.observed,
        }
    }
}

/// 未知支持投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedUnknownSupport {
    pub support: PublishedSupportInterval,
    pub reason: PublishedUnknownReason,
    pub facts: Vec<String>,
}

impl From<&UnknownSupport> for PublishedUnknownSupport {
    fn from(value: &UnknownSupport) -> Self {
        Self {
            support: PublishedSupportInterval::from(&value.support),
            reason: PublishedUnknownReason::from(value.reason),
            facts: value.facts.clone(),
        }
    }
}

/// 指标范围投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishedMetricScope {
    WholeBattle,
    Window(PublishedWindow),
}

impl From<MetricScope> for PublishedMetricScope {
    fn from(value: MetricScope) -> Self {
        match value {
            MetricScope::WholeBattle => Self::WholeBattle,
            MetricScope::Window(window) => Self::Window(PublishedWindow::from(window)),
        }
    }
}

/// 类别端点投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedCumulativeEndpoint {
    pub value: f64,
    pub at: PublishedBatchKey,
    pub components: Vec<PublishedKeyEndpoint>,
}

impl From<&CumulativeEndpoint> for PublishedCumulativeEndpoint {
    fn from(value: &CumulativeEndpoint) -> Self {
        Self {
            value: value.value,
            at: PublishedBatchKey::from(value.at),
            components: value
                .components
                .iter()
                .map(PublishedKeyEndpoint::from)
                .collect(),
        }
    }
}

/// 单个键端点投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedKeyEndpoint {
    pub category: StatCategory,
    pub weapon: String,
    pub value: f64,
    pub at: PublishedBatchKey,
    pub fact: String,
}

impl From<&KeyEndpoint> for PublishedKeyEndpoint {
    fn from(value: &KeyEndpoint) -> Self {
        Self {
            category: value.category,
            weapon: value.weapon.clone(),
            value: value.value,
            at: PublishedBatchKey::from(value.at),
            fact: value.fact.clone(),
        }
    }
}

/// HP 锚点投影；`age_s` 不可得时为 `None`，不补 0。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedHpAnchor {
    pub fact: String,
    pub at: PublishedBatchKey,
    pub value: f64,
    pub age_s: Option<f64>,
}

impl From<&HpAnchor> for PublishedHpAnchor {
    fn from(value: &HpAnchor) -> Self {
        Self {
            fact: value.fact.clone(),
            at: PublishedBatchKey::from(value.at),
            value: value.value,
            age_s: value.age_s,
        }
    }
}

/// HP 边界投影；`change` 可为负，不并入可计入值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedHpBoundary {
    pub change: f64,
    pub previous: PublishedHpAnchor,
    pub current: PublishedHpAnchor,
}

impl From<&HpBoundary> for PublishedHpBoundary {
    fn from(value: &HpBoundary) -> Self {
        Self {
            change: value.change,
            previous: PublishedHpAnchor::from(&value.previous),
            current: PublishedHpAnchor::from(&value.current),
        }
    }
}

/// 汇总指标投影；字段与 `DerivedMetric` 一一对应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedDerivedMetric {
    pub id: String,
    pub family: PublishedMetricFamily,
    pub unit: PublishedMetricUnit,
    pub scope: PublishedMetricScope,
    pub phase: PublishedPhase,
    pub value: Option<f64>,
    pub status: PublishedMetricStatus,
    pub samples: Vec<String>,
    pub facts: Vec<String>,
    pub support: Vec<PublishedSupportInterval>,
    pub unknown: Vec<PublishedUnknownSupport>,
    pub endpoint: Option<PublishedCumulativeEndpoint>,
    pub anchors: Vec<PublishedHpAnchor>,
    pub boundary: Option<PublishedHpBoundary>,
}

impl From<&DerivedMetric> for PublishedDerivedMetric {
    fn from(value: &DerivedMetric) -> Self {
        Self {
            id: value.id.clone(),
            family: PublishedMetricFamily::from(value.family),
            unit: PublishedMetricUnit::from(value.unit),
            scope: PublishedMetricScope::from(value.scope),
            phase: PublishedPhase::from(value.phase),
            value: value.value,
            status: PublishedMetricStatus::from(value.status),
            samples: value.samples.clone(),
            facts: value.facts.clone(),
            support: value
                .support
                .iter()
                .map(PublishedSupportInterval::from)
                .collect(),
            unknown: value
                .unknown
                .iter()
                .map(PublishedUnknownSupport::from)
                .collect(),
            endpoint: value
                .endpoint
                .as_ref()
                .map(PublishedCumulativeEndpoint::from),
            anchors: value.anchors.iter().map(PublishedHpAnchor::from).collect(),
            boundary: value.boundary.as_ref().map(PublishedHpBoundary::from),
        }
    }
}

/// 通道覆盖投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedChannelCoverage {
    pub channel: Channel,
    pub phase: PublishedPhase,
    pub claim: PublishedCoverageClaim,
    pub first: Option<PublishedBatchKey>,
    pub last: Option<PublishedBatchKey>,
    pub closed_start: bool,
    pub closed_end: bool,
    pub support: Vec<PublishedSupportInterval>,
    pub unknown: Vec<PublishedUnknownSupport>,
    pub endpoint: Option<PublishedCumulativeEndpoint>,
    pub observations: u32,
    pub conflicts: u32,
}

impl From<&ChannelCoverage> for PublishedChannelCoverage {
    fn from(value: &ChannelCoverage) -> Self {
        Self {
            channel: value.channel,
            phase: PublishedPhase::from(value.phase),
            claim: PublishedCoverageClaim::from(value.claim),
            first: value.first.map(PublishedBatchKey::from),
            last: value.last.map(PublishedBatchKey::from),
            closed_start: value.closed_start,
            closed_end: value.closed_end,
            support: value
                .support
                .iter()
                .map(PublishedSupportInterval::from)
                .collect(),
            unknown: value
                .unknown
                .iter()
                .map(PublishedUnknownSupport::from)
                .collect(),
            endpoint: value
                .endpoint
                .as_ref()
                .map(PublishedCumulativeEndpoint::from),
            observations: value.observations,
            conflicts: value.conflicts,
        }
    }
}

/// 派生诊断投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedDeriveDiagnostic {
    pub code: PublishedDeriveDiagnosticCode,
    pub channel: Option<Channel>,
}

impl From<&DeriveDiagnostic> for PublishedDeriveDiagnostic {
    fn from(value: &DeriveDiagnostic) -> Self {
        Self {
            code: PublishedDeriveDiagnosticCode::from(value.code),
            channel: value.channel,
        }
    }
}

/// 派生投影：沿用现有公开结构，不新增字段、不改序列化形态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedDerivation {
    pub samples: Vec<PublishedMetricSample>,
    pub summary: Vec<PublishedDerivedMetric>,
    pub coverage: Vec<PublishedChannelCoverage>,
    pub diagnostics: Vec<PublishedDeriveDiagnostic>,
    pub truncated_at: Option<PublishedBatchKey>,
}

impl From<&Derivation> for PublishedDerivation {
    fn from(value: &Derivation) -> Self {
        Self {
            samples: value
                .samples()
                .iter()
                .map(PublishedMetricSample::from)
                .collect(),
            summary: value
                .summary()
                .iter()
                .map(PublishedDerivedMetric::from)
                .collect(),
            coverage: value
                .coverage()
                .iter()
                .map(PublishedChannelCoverage::from)
                .collect(),
            diagnostics: value
                .diagnostics()
                .iter()
                .map(PublishedDeriveDiagnostic::from)
                .collect(),
            truncated_at: value.truncated_at().map(PublishedBatchKey::from),
        }
    }
}

/// 定义内容投影：候选。
///
/// 不含 `limitations`／`importance`：它们由视图重算，不进定义身份。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedCandidateContent {
    pub id: String,
    pub themes: Vec<PublishedEvidenceTheme>,
    pub phase: PublishedPhase,
    pub subject: String,
    pub anchor: PublishedAnchor,
    pub core_samples: Vec<String>,
    pub core_facts: Vec<String>,
    pub support_facts: Vec<String>,
    pub recompute_facts: Vec<String>,
    pub context_samples: Vec<String>,
    pub context_facts: Vec<String>,
    pub support: Vec<PublishedSupportInterval>,
    pub targets: Vec<String>,
    pub sources: Vec<String>,
    pub status: PublishedSampleStatus,
}

/// 定义内容投影：段；比候选多 `merged_from`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSegmentContent {
    pub id: String,
    pub themes: Vec<PublishedEvidenceTheme>,
    pub phase: PublishedPhase,
    pub subject: String,
    pub anchor: PublishedAnchor,
    pub core_samples: Vec<String>,
    pub core_facts: Vec<String>,
    pub support_facts: Vec<String>,
    pub recompute_facts: Vec<String>,
    pub context_samples: Vec<String>,
    pub context_facts: Vec<String>,
    pub support: Vec<PublishedSupportInterval>,
    pub targets: Vec<String>,
    pub sources: Vec<String>,
    pub status: PublishedSampleStatus,
    pub merged_from: Vec<String>,
}

/// 稳定锚点投影。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedAnchor {
    pub at: PublishedBatchKey,
    pub fact: String,
}

/// 候选关系投影；`left`／`right` 是候选逻辑 id，不是 def_id 或段 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedCandidateRelation {
    pub left: String,
    pub right: String,
    pub shared_samples: Vec<String>,
    pub shared_facts: Vec<String>,
}

/// 一条定义投影：`id` 是完整 def_id，`kind` 与 `content` 强绑定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublishedDefinition {
    Candidate {
        id: String,
        content: PublishedCandidateContent,
    },
    Segment {
        id: String,
        content: PublishedSegmentContent,
    },
    Relation {
        id: String,
        content: PublishedCandidateRelation,
    },
}

impl PublishedDefinition {
    /// def_id；三类定义合计全局唯一。
    pub fn id(&self) -> &str {
        match self {
            Self::Candidate { id, .. } | Self::Segment { id, .. } | Self::Relation { id, .. } => id,
        }
    }

    /// 定义类别名；与 wire `kind` 一致。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Candidate { .. } => "candidate",
            Self::Segment { .. } => "segment",
            Self::Relation { .. } => "relation",
        }
    }

    fn from_record(kind: &str, record: &DefinitionRecord) -> Result<Self, PublishedBuildError> {
        Ok(match kind {
            "candidate" => Self::Candidate {
                id: record.def_id.clone(),
                content: serde_json::from_value(record.content.clone())
                    .map_err(|_| PublishedBuildError::ContentMismatch)?,
            },
            "segment" => Self::Segment {
                id: record.def_id.clone(),
                content: serde_json::from_value(record.content.clone())
                    .map_err(|_| PublishedBuildError::ContentMismatch)?,
            },
            "relation" => Self::Relation {
                id: record.def_id.clone(),
                content: serde_json::from_value(record.content.clone())
                    .map_err(|_| PublishedBuildError::ContentMismatch)?,
            },
            _ => return Err(PublishedBuildError::CorruptPool),
        })
    }
}

/// 一条修订事件投影；引用一律 def_id，不发布内部池槽位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublishedChange {
    CandidateAdd {
        def: String,
    },
    CandidateReplace {
        previous: String,
        current: String,
        reason: PublishedChangeReason,
    },
    CandidateRemove {
        def: String,
        reason: PublishedChangeReason,
    },
    SegmentAdd {
        def: String,
    },
    SegmentReplace {
        previous: String,
        current: String,
        reason: PublishedChangeReason,
    },
    SegmentMerge {
        from: Vec<String>,
        into: String,
        reason: PublishedChangeReason,
    },
    SegmentRemove {
        def: String,
        reason: PublishedChangeReason,
    },
    RelationAdd {
        def: String,
    },
}

impl PublishedChange {
    fn from_canonical(
        change: &RevisionChange,
        dump: &DefinitionDump,
    ) -> Result<Self, PublishedBuildError> {
        Ok(match change {
            RevisionChange::CandidateAdd { def } => Self::CandidateAdd {
                def: slot_def_id(&dump.candidate_ids, *def)?,
            },
            RevisionChange::CandidateReplace {
                previous,
                current,
                reason,
            } => Self::CandidateReplace {
                previous: slot_def_id(&dump.candidate_ids, *previous)?,
                current: slot_def_id(&dump.candidate_ids, *current)?,
                reason: PublishedChangeReason::from(*reason),
            },
            RevisionChange::CandidateRemove { def, reason } => Self::CandidateRemove {
                def: slot_def_id(&dump.candidate_ids, *def)?,
                reason: PublishedChangeReason::from(*reason),
            },
            RevisionChange::SegmentAdd { def } => Self::SegmentAdd {
                def: slot_def_id(&dump.segment_ids, *def)?,
            },
            RevisionChange::SegmentReplace {
                previous,
                current,
                reason,
            } => Self::SegmentReplace {
                previous: slot_def_id(&dump.segment_ids, *previous)?,
                current: slot_def_id(&dump.segment_ids, *current)?,
                reason: PublishedChangeReason::from(*reason),
            },
            RevisionChange::SegmentMerge { from, into, reason } => Self::SegmentMerge {
                from: from
                    .iter()
                    .map(|slot| slot_def_id(&dump.segment_ids, *slot))
                    .collect::<Result<Vec<_>, _>>()?,
                into: slot_def_id(&dump.segment_ids, *into)?,
                reason: PublishedChangeReason::from(*reason),
            },
            RevisionChange::SegmentRemove { def, reason } => Self::SegmentRemove {
                def: slot_def_id(&dump.segment_ids, *def)?,
                reason: PublishedChangeReason::from(*reason),
            },
            RevisionChange::RelationAdd { def } => Self::RelationAdd {
                def: slot_def_id(&dump.relation_ids, *def)?,
            },
        })
    }

    /// 该事件引用的全部 def_id；用于引用封闭与定义集合核对。
    pub fn def_ids(&self) -> Vec<&str> {
        match self {
            Self::CandidateAdd { def }
            | Self::CandidateRemove { def, .. }
            | Self::SegmentAdd { def }
            | Self::SegmentRemove { def, .. }
            | Self::RelationAdd { def } => vec![def],
            Self::CandidateReplace {
                previous, current, ..
            }
            | Self::SegmentReplace {
                previous, current, ..
            } => vec![previous, current],
            Self::SegmentMerge { from, into, .. } => {
                let mut ids: Vec<&str> = from.iter().map(String::as_str).collect();
                ids.push(into);
                ids
            }
        }
    }
}

fn slot_def_id(ids: &[String], slot: u32) -> Result<String, PublishedBuildError> {
    ids.get(slot as usize)
        .cloned()
        .ok_or(PublishedBuildError::CorruptPool)
}

/// 一条修订记录投影；内部 `meta` 是构建诊断，不进入 wire。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedRevision {
    pub at: PublishedBatchKey,
    pub changes: Vec<PublishedChange>,
}

impl PublishedRevision {
    pub(crate) fn from_canonical(
        at: BatchKey,
        changes: &[RevisionChange],
        dump: &DefinitionDump,
    ) -> Result<Self, PublishedBuildError> {
        Ok(Self {
            at: PublishedBatchKey::from(at),
            changes: changes
                .iter()
                .map(|change| PublishedChange::from_canonical(change, dump))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}

/// 修订构建诊断投影。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedRevisionDiagnostic {
    pub code: PublishedRevisionDiagnosticCode,
    pub count: u64,
}

impl From<&RevisionDiagnostic> for PublishedRevisionDiagnostic {
    fn from(value: &RevisionDiagnostic) -> Self {
        Self {
            code: PublishedRevisionDiagnosticCode::from(value.code),
            count: value.count,
        }
    }
}

/// 修订构建使用量投影。
///
/// 首版不发布状态检查点，因此不发布检查点计数；其余字段是构建期实际保留值，
/// 校验端只做 wire 自洽与上限核对，不当可信授权依据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedRevisionUsage {
    pub entries: usize,
    pub committed_batches: usize,
    pub candidate_defs: usize,
    pub segment_defs: usize,
    pub relation_defs: usize,
    pub pool_refs: usize,
    pub definition_checks: usize,
}

impl From<RevisionUsage> for PublishedRevisionUsage {
    fn from(value: RevisionUsage) -> Self {
        Self {
            entries: value.entries,
            committed_batches: value.committed_batches,
            candidate_defs: value.candidate_defs,
            segment_defs: value.segment_defs,
            relation_defs: value.relation_defs,
            pool_refs: value.pool_refs,
            definition_checks: value.definition_checks,
        }
    }
}

/// 构建边界投影：`covered` 是最后提交批次，`interrupted_at` 是首个未覆盖批次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedBuild {
    pub covered: Option<PublishedBatchKey>,
    pub interrupted_at: Option<PublishedBatchKey>,
    pub complete: bool,
    pub diagnostics: Vec<PublishedRevisionDiagnostic>,
    pub usage: PublishedRevisionUsage,
}

impl PublishedBuild {
    pub(crate) fn from_canonical(log: &RevisionLog) -> Self {
        Self {
            covered: log.covered_through().map(PublishedBatchKey::from),
            interrupted_at: log.interrupted_at().map(PublishedBatchKey::from),
            complete: log.is_complete(),
            diagnostics: log
                .diagnostics()
                .iter()
                .map(PublishedRevisionDiagnostic::from)
                .collect(),
            usage: PublishedRevisionUsage::from(log.usage()),
        }
    }
}

/// 可选稀疏索引项：只定位，不携带活跃状态，不能用来跳过事件重放。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedIndexEntry {
    pub entry_index: usize,
    pub at: PublishedBatchKey,
}

/// 修订与定义投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSegments {
    pub definitions: Vec<PublishedDefinition>,
    pub revisions: Vec<PublishedRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<Vec<PublishedIndexEntry>>,
    pub build: PublishedBuild,
}

impl PublishedSegments {
    /// 从 canonical 日志构造发布投影；发布与校验共用。
    pub(crate) fn from_canonical(
        log: &RevisionLog,
        dump: &DefinitionDump,
    ) -> Result<Self, PublishedBuildError> {
        let mut definitions =
            Vec::with_capacity(dump.candidates.len() + dump.segments.len() + dump.relations.len());
        for record in &dump.candidates {
            definitions.push(PublishedDefinition::from_record("candidate", record)?);
        }
        for record in &dump.segments {
            definitions.push(PublishedDefinition::from_record("segment", record)?);
        }
        for record in &dump.relations {
            definitions.push(PublishedDefinition::from_record("relation", record)?);
        }
        let revisions = log
            .entries()
            .iter()
            .map(|entry| PublishedRevision::from_canonical(entry.at, &entry.changes, dump))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            definitions,
            revisions,
            // 首版不生成索引；发布即无可选字段，消费端从零重放。
            index: None,
            build: PublishedBuild::from_canonical(log),
        })
    }
}

/// 发布身份投影：只描述规则、参数与输入，不含派生结果自证摘要。
///
/// `PartialEq`／`Eq` 手写为位模式比较：`-0.0` 与 `0.0` 不是同一参数身份。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedMergeParameters {
    pub gap_s: f64,
    pub span_s: f64,
}

impl PartialEq for PublishedMergeParameters {
    fn eq(&self, other: &Self) -> bool {
        self.gap_s.to_bits() == other.gap_s.to_bits()
            && self.span_s.to_bits() == other.span_s.to_bits()
    }
}

impl Eq for PublishedMergeParameters {}

impl From<MergeParameters> for PublishedMergeParameters {
    fn from(value: MergeParameters) -> Self {
        Self {
            gap_s: value.gap_s(),
            span_s: value.span_s(),
        }
    }
}

impl PublishedMergeParameters {
    /// 复算合并参数身份；不可构造时返回 `None`。
    pub fn identity(&self) -> Option<String> {
        MergeParameters::new(self.gap_s, self.span_s)
            .ok()
            .map(|value| value.identity())
    }

    /// 转回核心合并参数；不可构造时返回 `None`。
    pub fn to_parameters(&self) -> Option<MergeParameters> {
        MergeParameters::new(self.gap_s, self.span_s).ok()
    }
}

/// 发布身份投影。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedIdentity {
    pub rules_version: String,
    pub revision_version: String,
    pub merge_parameters: Option<PublishedMergeParameters>,
    pub parameters_identity: Option<String>,
    pub input_digest: String,
}

/// 顶层 v2 发布投影。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedV2 {
    pub schema_version: String,
    pub identity: PublishedIdentity,
    pub input: AnalysisPayload,
    pub derivation: PublishedDerivation,
    pub segments: PublishedSegments,
}

impl PublishedV2 {
    /// 唯一构造：从已验证输入原值、canonical 派生与修订日志生成 v2 投影。
    ///
    /// 调用方必须先做预算预检；这里不接收 wire 自称的字段，也不重新解释输入。
    pub(crate) fn from_canonical(
        input: &AnalysisPayload,
        derivation: &Derivation,
        log: &RevisionLog,
        parameters: Option<MergeParameters>,
    ) -> Result<Self, PublishedBuildError> {
        let dump = log
            .definition_dump()
            .map_err(|_| PublishedBuildError::CorruptPool)?;
        let identity = PublishedIdentity {
            rules_version: RULES_VERSION.to_owned(),
            revision_version: REVISION_VERSION.to_owned(),
            merge_parameters: parameters.map(PublishedMergeParameters::from),
            parameters_identity: parameters.map(|value| value.identity()),
            input_digest: log.identity().input_digest().to_owned(),
        };
        Ok(Self {
            schema_version: SCHEMA_VERSION.to_owned(),
            identity,
            input: input.clone(),
            derivation: PublishedDerivation::from(derivation),
            segments: PublishedSegments::from_canonical(log, &dump)?,
        })
    }
}

// ---------------------------------------------------------------------------
// 独立语义校验
// ---------------------------------------------------------------------------

/// 校验 v2 发布：版本 → 结构 → 支持集合 → 已验证输入 → 派生重建 → 修订重建 →
/// wire 自洽 → canonical 对照。只有前 4 步的 wire 自证不构成授信。
///
/// 预算顺序固定：先按 wire 规模做对照槽预检，再做输入重验；派生与修订各自使用
/// [`VerificationBudget`] 的显式预算。任一阶段预算不足返回 `indeterminate`，
/// 不冒充完整，也不判 `invalid`。
pub fn validate(
    raw: &AnalysisPayload,
    context: &ValidationContext<'_>,
    budget: &VerificationBudget,
) -> Result<ValidatedPublished, PublishedValidationError> {
    use InvalidReason as Invalid;

    // 1. 顶层版本；未知版本不尝试历史代码。
    match raw.0.get("schema_version").and_then(Value::as_str) {
        Some(SCHEMA_VERSION) => {}
        Some(_) => {
            return Err(PublishedValidationError::Unsupported(
                UnsupportedReason::SchemaVersion,
            ));
        }
        None => return Err(invalid(Invalid::Structure)),
    }
    // 敏感键先于结构拒绝给出精确原因；其余未知键由 `deny_unknown_fields` 拒绝。
    if let Some(map) = raw.0.as_object() {
        for key in map.keys() {
            if !TOP_LEVEL_FIELDS.contains(&key.as_str()) && SENSITIVE_KEYS.contains(&key.as_str()) {
                return Err(invalid_at(Invalid::SensitiveKey, format!("$.{key}")));
            }
        }
    }

    // 2. 复制前全树预算扫描：节点／估算字节／深度／引用槽；扫描空间随深度有界。
    scan_wire_budget(&raw.0, budget)?;

    // 3. 结构：借用原值反序列化，不整体克隆；未知字段一律拒绝。
    let wire = PublishedV2::deserialize(&raw.0).map_err(|_| invalid(Invalid::Structure))?;

    // 3.1 结构级语义规模复核：数组长度与变更事件数。
    check_wire_shape_semantics(&wire, budget)?;

    // 4. 支持集合：规则、修订版本与合并参数身份。
    if wire.identity.rules_version != RULES_VERSION {
        return Err(PublishedValidationError::Unsupported(
            UnsupportedReason::RulesVersion,
        ));
    }
    if wire.identity.revision_version != REVISION_VERSION {
        return Err(PublishedValidationError::Unsupported(
            UnsupportedReason::RevisionVersion,
        ));
    }
    let parameters = match &wire.identity.merge_parameters {
        None => {
            if wire.identity.parameters_identity.is_some() {
                return Err(PublishedValidationError::Unsupported(
                    UnsupportedReason::MergeParameters,
                ));
            }
            None
        }
        Some(raw_parameters) => {
            let Some(parameters) = raw_parameters.to_parameters() else {
                return Err(PublishedValidationError::Unsupported(
                    UnsupportedReason::MergeParameters,
                ));
            };
            let expected_identity = parameters.identity();
            if wire.identity.parameters_identity.as_deref() != Some(expected_identity.as_str()) {
                return Err(PublishedValidationError::Unsupported(
                    UnsupportedReason::MergeParameters,
                ));
            }
            Some(parameters)
        }
    };

    // 5. 已验证 v1 输入：不接受 wire 自称已经验证。
    let input = match VerifiedInput::verify(&wire.input, context) {
        Ok(input) => input,
        Err(InputError::Validation(AnalysisValidationError::BudgetExceeded)) => {
            return Err(PublishedValidationError::Indeterminate(
                IndeterminateStage::Derivation,
            ));
        }
        Err(_) => return Err(invalid(Invalid::InputValidation)),
    };

    // 6. 输入身份复算。
    if input.input_digest() != wire.identity.input_digest {
        return Err(invalid_at(Invalid::InputDigest, "$.identity.input_digest"));
    }

    // 7. 确定性重建派生：wire 声明派生截断时只重建到该点的严格前缀。
    //
    // `truncated_at` 只是候选范围；实际前缀由输入批次顺序决定，随后与 wire 逐字段比较。
    // 验证预算不足以重建所需范围时一律 `indeterminate`，不判 wire 损坏。
    let selected = match &wire.derivation.truncated_at {
        None => {
            let derivation = match derive(&input, &budget.derivation) {
                Ok(derivation) => derivation,
                Err(DerivationError::BudgetExceeded { .. }) => {
                    return Err(PublishedValidationError::Indeterminate(
                        IndeterminateStage::Derivation,
                    ));
                }
                Err(_) => return Err(invalid(Invalid::DerivationMismatch)),
            };
            // 验证预算下重建被截断：无法核对 wire 的完整声明，也不能判它损坏。
            if derivation.truncated_at().is_some() {
                return Err(PublishedValidationError::Indeterminate(
                    IndeterminateStage::Derivation,
                ));
            }
            derivation
        }
        Some(raw) => {
            let Some(until) = raw.to_batch_key() else {
                return Err(invalid_at(Invalid::Structure, "$.derivation.truncated_at"));
            };
            match derive_until(&input, &budget.derivation, until) {
                Ok(derivation) => derivation,
                Err(DerivationError::BudgetExceeded { .. }) => {
                    return Err(PublishedValidationError::Indeterminate(
                        IndeterminateStage::Derivation,
                    ));
                }
                Err(_) => return Err(invalid(Invalid::DerivationMismatch)),
            }
        }
    };

    // 8. wire 派生的自洽检查（未来数据、引用封闭、样本唯一）先给出精确原因。
    check_derivation_semantics(&wire.derivation, &input)?;

    // 9. 重建派生投影规模先于对照受预算约束，避免小 wire 诱发无界 expected 构造。
    let expected_derivation_items = selected
        .samples()
        .len()
        .saturating_add(selected.summary().len())
        .saturating_add(selected.coverage().len())
        .saturating_add(selected.diagnostics().len());
    check_expected_derivation_budget(expected_derivation_items, budget)?;

    // 10. 派生逐字段对照；partial 路径同样逐字段比较，预算不足已在第 7 步返回。
    let expected_derivation = PublishedDerivation::from(&selected);
    if expected_derivation != wire.derivation {
        return Err(mismatch(
            Invalid::DerivationMismatch,
            "$.derivation",
            &expected_derivation,
            &wire.derivation,
        ));
    }

    // 11. 用同一预算重建修订日志；预算截断是合法状态，错误引用 fail-closed。
    let log = match RevisionLog::build(&input, &selected, parameters.as_ref(), &budget.revision) {
        Ok(log) => log,
        Err(RevisionError::IdentityMismatch) => {
            return Err(invalid_at(Invalid::BuildMismatch, "$.segments"));
        }
        Err(RevisionError::QueryBudgetExceeded(_)) => {
            return Err(PublishedValidationError::Indeterminate(
                IndeterminateStage::Revision,
            ));
        }
        Err(RevisionError::Segment(
            SegmentError::WorkBudgetExceeded | SegmentError::SelectionBudgetExceeded,
        )) => {
            return Err(PublishedValidationError::Indeterminate(
                IndeterminateStage::Revision,
            ));
        }
        Err(_) => return Err(invalid(Invalid::RevisionMismatch)),
    };

    // 11. wire 修订自洽：引用封闭、活跃逻辑 ID 唯一、事件顺序与批次归属。
    check_wire_semantics(&wire.segments, &input)?;

    // 12. canonical 投影规模预算：先于定义 dump 与规范结果构建。
    check_expected_segments_budget(&log, budget)?;

    // 13. 与 canonical 定义／修订／构建边界对照；预算不足显式降级。
    let dump = log
        .definition_dump()
        .map_err(|_| invalid(Invalid::DefinitionMismatch))?;
    let expected_segments = PublishedSegments::from_canonical(&log, &dump)
        .map_err(|_| invalid(Invalid::RevisionMismatch))?;
    let derivation_partial = selected.truncated_at().is_some();
    let state = compare_segments(&wire.segments, &expected_segments, &log, derivation_partial)?;

    // 14. 查询与身份只用已核对 wire 边界；重建日志可能比发布范围更长。
    //
    // 发布中断点取「修订中断」与「派生截断」两个真实截断点的较早者：派生截断而修订
    // 完整时不能暴露为完整边界，否则不同截断点会共享同一 artifact 身份。
    let build_interrupted = wire
        .segments
        .build
        .interrupted_at
        .and_then(|at| at.to_batch_key());
    let derivation_truncated = selected.truncated_at();
    let interrupted = match (build_interrupted, derivation_truncated) {
        (Some(build), Some(derivation)) => Some(build.min(derivation)),
        (build, derivation) => build.or(derivation),
    };
    let boundary = PublishedBoundary {
        revisions: wire.segments.revisions.len(),
        covered: wire.segments.build.covered.and_then(|at| at.to_batch_key()),
        interrupted,
    };
    Ok(ValidatedPublished::new(
        state,
        input,
        selected,
        log,
        wire.identity,
        boundary,
    ))
}

/// 复制前全树预算扫描；递归深度受 `max_wire_depth` 限制，空间随深度有界。
///
/// 统计节点、宽松估算字节、数组元素与字符串数（引用槽）。它只读原值、不复制子树，
/// 先于结构反序列化与 `input` 子树复制，因此小数组携带巨大嵌套引用也会先被拒绝。
fn scan_wire_budget(
    raw: &Value,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    let mut usage = WireScanUsage::default();
    scan_value(raw, 0, &mut usage, budget)?;
    Ok(())
}

#[derive(Default)]
struct WireScanUsage {
    nodes: usize,
    bytes: usize,
    slots: usize,
}

fn scan_value(
    value: &Value,
    depth: usize,
    usage: &mut WireScanUsage,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    usage.nodes = usage.nodes.saturating_add(1);
    if usage.nodes > budget.max_wire_nodes || depth > budget.max_wire_depth {
        return Err(PublishedValidationError::Indeterminate(
            IndeterminateStage::Wire,
        ));
    }
    usage.bytes = usage.bytes.saturating_add(2);
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                usage.slots = usage.slots.saturating_add(1);
                usage.bytes = usage
                    .bytes
                    .saturating_add(key.len().saturating_mul(2).saturating_add(4));
                scan_value(child, depth + 1, usage, budget)?;
            }
        }
        Value::Array(items) => {
            usage.slots = usage.slots.saturating_add(items.len());
            for item in items {
                scan_value(item, depth + 1, usage, budget)?;
            }
        }
        Value::String(text) => {
            usage.slots = usage.slots.saturating_add(1);
            usage.bytes = usage.bytes.saturating_add(text.len().saturating_mul(2));
        }
        Value::Number(_) => usage.bytes = usage.bytes.saturating_add(32),
        Value::Bool(_) | Value::Null => usage.bytes = usage.bytes.saturating_add(5),
    }
    if usage.bytes > budget.max_wire_bytes || usage.slots > budget.max_compare_slots {
        return Err(PublishedValidationError::Indeterminate(
            IndeterminateStage::Wire,
        ));
    }
    Ok(())
}

/// 结构级语义规模复核：外层数组长度与变更事件数。
fn check_wire_shape_semantics(
    wire: &PublishedV2,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    let derivation_items = wire
        .derivation
        .samples
        .len()
        .saturating_add(wire.derivation.summary.len())
        .saturating_add(wire.derivation.coverage.len())
        .saturating_add(wire.derivation.diagnostics.len());
    let changes: usize = wire
        .segments
        .revisions
        .iter()
        .map(|revision| revision.changes.len())
        .sum();
    if derivation_items > MAX_DERIVATION_ITEMS
        || wire.segments.revisions.len() > MAX_REVISIONS
        || wire.segments.definitions.len() > MAX_DEFINITIONS
        || changes > MAX_CHANGES
        || derivation_items
            .saturating_add(wire.segments.definitions.len())
            .saturating_add(changes)
            > budget.max_compare_slots
    {
        return Err(PublishedValidationError::Indeterminate(
            IndeterminateStage::Compare,
        ));
    }
    Ok(())
}

/// 派生投影规模预算；`items` 是样本＋汇总＋覆盖＋诊断的合计。
///
/// 独立成函数只为可在模块内做精确边界测试；调用路径的预算与顺序不变。
fn check_expected_derivation_budget(
    items: usize,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    if items > MAX_DERIVATION_ITEMS || items > budget.max_compare_slots {
        return Err(PublishedValidationError::Indeterminate(
            IndeterminateStage::Compare,
        ));
    }
    Ok(())
}

/// canonical 修订投影的规模分量；与边界检查分离，便于直接测试 Compare 两侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpectedSegmentsUsage {
    definitions: usize,
    entries: usize,
    changes: usize,
    slots: usize,
}

fn expected_segments_usage(log: &RevisionLog) -> ExpectedSegmentsUsage {
    let usage = log.usage();
    let definitions = usage
        .candidate_defs
        .saturating_add(usage.segment_defs)
        .saturating_add(usage.relation_defs);
    let changes: usize = log.entries().iter().map(|entry| entry.changes.len()).sum();
    let entries = log.entries().len();
    let slots = usage
        .pool_refs
        .saturating_add(changes)
        .saturating_add(entries);
    ExpectedSegmentsUsage {
        definitions,
        entries,
        changes,
        slots,
    }
}

fn check_expected_segments_usage(
    usage: ExpectedSegmentsUsage,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    if usage.definitions > MAX_DEFINITIONS
        || usage.entries > MAX_REVISIONS
        || usage.changes > MAX_CHANGES
        || usage.slots > budget.max_compare_slots
    {
        return Err(PublishedValidationError::Indeterminate(
            IndeterminateStage::Compare,
        ));
    }
    Ok(())
}

/// canonical 修订投影规模预算；先于 `definition_dump` 与规范结果构建。
fn check_expected_segments_budget(
    log: &RevisionLog,
    budget: &VerificationBudget,
) -> Result<(), PublishedValidationError> {
    check_expected_segments_usage(expected_segments_usage(log), budget)
}

/// 派生自洽：样本时间不得晚于最后输入批次，引用必须落在输入事实与样本集合内。
///
/// 派生截断点先转成可比较批次键：不可表示即 `structure`；声明截断后，任何样本都必须
/// 严格早于该点，否则是自相矛盾的 wire。
fn check_derivation_semantics(
    derivation: &PublishedDerivation,
    input: &VerifiedInput,
) -> Result<(), PublishedValidationError> {
    use InvalidReason as Invalid;
    let fact_ids: HashSet<&str> = input.facts().iter().map(|fact| fact.id.as_str()).collect();
    let max_batch = input
        .facts()
        .last()
        .and_then(|fact| BatchKey::new(fact.available_at.t_s, fact.available_at.record_index).ok());
    let truncated_at = match derivation.truncated_at {
        None => None,
        Some(raw) => {
            let Some(truncated) = raw.to_batch_key() else {
                return Err(invalid_at(Invalid::Structure, "$.derivation.truncated_at"));
            };
            Some(truncated)
        }
    };
    let mut sample_ids: HashSet<&str> = HashSet::new();
    for (index, sample) in derivation.samples.iter().enumerate() {
        let path = format!("$.derivation.samples[{index}]");
        let Some(at) = sample.available_at.to_batch_key() else {
            return Err(invalid_at(
                Invalid::FutureData,
                format!("{path}.available_at"),
            ));
        };
        if max_batch.is_some_and(|last| at > last) {
            return Err(invalid_at(
                Invalid::FutureData,
                format!("{path}.available_at"),
            ));
        }
        if truncated_at.is_some_and(|truncated| at >= truncated) {
            return Err(invalid_at(
                Invalid::DerivationMismatch,
                format!("{path}.available_at"),
            ));
        }
        if !sample_ids.insert(sample.id.as_str()) {
            return Err(invalid_at(
                Invalid::DefinitionReference,
                format!("{path}.id"),
            ));
        }
        for fact in &sample.facts {
            if !fact_ids.contains(fact.as_str()) {
                return Err(invalid_at(
                    Invalid::DefinitionReference,
                    format!("{path}.facts"),
                ));
            }
        }
    }
    for (index, metric) in derivation.summary.iter().enumerate() {
        let path = format!("$.derivation.summary[{index}]");
        for sample in &metric.samples {
            if !sample_ids.contains(sample.as_str()) {
                return Err(invalid_at(
                    Invalid::DefinitionReference,
                    format!("{path}.samples"),
                ));
            }
        }
        for fact in &metric.facts {
            if !fact_ids.contains(fact.as_str()) {
                return Err(invalid_at(
                    Invalid::DefinitionReference,
                    format!("{path}.facts"),
                ));
            }
        }
    }
    for (index, coverage) in derivation.coverage.iter().enumerate() {
        let path = format!("$.derivation.coverage[{index}]");
        if let Some(endpoint) = &coverage.endpoint {
            for component in &endpoint.components {
                if !fact_ids.contains(component.fact.as_str()) {
                    return Err(invalid_at(
                        Invalid::DefinitionReference,
                        format!("{path}.endpoint.facts"),
                    ));
                }
            }
        }
    }
    if let (Some(truncated), Some(last)) = (truncated_at, max_batch)
        && truncated > last
    {
        return Err(invalid_at(Invalid::FutureData, "$.derivation.truncated_at"));
    }
    Ok(())
}

/// 修订自洽：定义 id 唯一、引用封闭、活跃逻辑 ID 唯一、事件严格递增且属于输入批次。
fn check_wire_semantics(
    segments: &PublishedSegments,
    input: &VerifiedInput,
) -> Result<(), PublishedValidationError> {
    use InvalidReason as Invalid;
    let mut candidate_defs: HashMap<&str, &PublishedCandidateContent> = HashMap::new();
    let mut segment_defs: HashMap<&str, &PublishedSegmentContent> = HashMap::new();
    let mut relation_defs: HashMap<&str, &PublishedCandidateRelation> = HashMap::new();
    let mut relation_entries: Vec<(usize, &PublishedCandidateRelation)> = Vec::new();
    for (index, definition) in segments.definitions.iter().enumerate() {
        let path = format!("$.segments.definitions[{index}].id");
        match definition {
            PublishedDefinition::Candidate { id, content } => {
                if candidate_defs.insert(id.as_str(), content).is_some() {
                    return Err(invalid_at(Invalid::DefinitionReference, path));
                }
            }
            PublishedDefinition::Segment { id, content } => {
                if segment_defs.insert(id.as_str(), content).is_some() {
                    return Err(invalid_at(Invalid::DefinitionReference, path));
                }
            }
            PublishedDefinition::Relation { id, content } => {
                if relation_defs.insert(id.as_str(), content).is_some() {
                    return Err(invalid_at(Invalid::DefinitionReference, path));
                }
                relation_entries.push((index, content));
            }
        }
    }
    // 三类定义 id 合计唯一。
    let mut all_ids: HashSet<&str> = HashSet::new();
    for definition in &segments.definitions {
        if !all_ids.insert(definition.id()) {
            return Err(invalid_at(
                Invalid::DefinitionReference,
                "$.segments.definitions",
            ));
        }
    }
    // 关系两端必须是候选逻辑 id。
    let candidate_logic: HashSet<&str> = candidate_defs
        .values()
        .map(|content| content.id.as_str())
        .collect();
    for (index, relation) in relation_entries {
        if !candidate_logic.contains(relation.left.as_str())
            || !candidate_logic.contains(relation.right.as_str())
        {
            return Err(invalid_at(
                Invalid::DefinitionReference,
                format!("$.segments.definitions[{index}].content"),
            ));
        }
    }

    let fact_batches: BTreeSet<BatchKey> = input
        .facts()
        .iter()
        .filter_map(|fact| {
            BatchKey::new(fact.available_at.t_s, fact.available_at.record_index).ok()
        })
        .collect();
    let mut active_candidates: BTreeMap<&str, &str> = BTreeMap::new();
    let mut active_segments: BTreeMap<&str, &str> = BTreeMap::new();
    let mut active_relations: BTreeSet<&str> = BTreeSet::new();
    let mut previous_at: Option<BatchKey> = None;
    for (entry_index, revision) in segments.revisions.iter().enumerate() {
        let Some(at) = revision.at.to_batch_key() else {
            return Err(invalid_at(
                Invalid::ReplayOrder,
                format!("$.segments.revisions[{entry_index}].at"),
            ));
        };
        if previous_at.is_some_and(|last| at <= last) {
            return Err(invalid_at(
                Invalid::ReplayOrder,
                format!("$.segments.revisions[{entry_index}].at"),
            ));
        }
        if !fact_batches.contains(&at) {
            return Err(invalid_at(
                Invalid::ReplayOrder,
                format!("$.segments.revisions[{entry_index}].at"),
            ));
        }
        previous_at = Some(at);
        for (change_index, change) in revision.changes.iter().enumerate() {
            let path = format!("$.segments.revisions[{entry_index}].changes[{change_index}]");
            match change {
                PublishedChange::CandidateAdd { def } => {
                    let Some(content) = candidate_defs.get(def.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if active_candidates.contains_key(content.id.as_str()) {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                    active_candidates.insert(content.id.as_str(), def.as_str());
                }
                PublishedChange::CandidateReplace {
                    previous, current, ..
                } => {
                    let Some(previous_def) = candidate_defs.get(previous.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    let Some(current_def) = candidate_defs.get(current.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if previous_def.id != current_def.id
                        || active_candidates.get(previous_def.id.as_str()).copied()
                            != Some(previous.as_str())
                    {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                    active_candidates.insert(previous_def.id.as_str(), current.as_str());
                }
                PublishedChange::CandidateRemove { def, .. } => {
                    let Some(content) = candidate_defs.get(def.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if active_candidates.remove(content.id.as_str()) != Some(def.as_str()) {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                }
                PublishedChange::SegmentAdd { def } => {
                    let Some(content) = segment_defs.get(def.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if active_segments.contains_key(content.id.as_str()) {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                    active_segments.insert(content.id.as_str(), def.as_str());
                }
                PublishedChange::SegmentReplace {
                    previous, current, ..
                } => {
                    let Some(previous_def) = segment_defs.get(previous.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    let Some(current_def) = segment_defs.get(current.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if previous_def.id == current_def.id {
                        if active_segments.get(previous_def.id.as_str()).copied()
                            != Some(previous.as_str())
                        {
                            return Err(invalid_at(Invalid::ReplayOrder, path));
                        }
                        active_segments.insert(previous_def.id.as_str(), current.as_str());
                    } else {
                        if active_segments.remove(previous_def.id.as_str())
                            != Some(previous.as_str())
                        {
                            return Err(invalid_at(Invalid::ReplayOrder, path));
                        }
                        if !contains_all(&current_def.core_samples, &previous_def.core_samples)
                            || !contains_all(&current_def.core_facts, &previous_def.core_facts)
                        {
                            return Err(invalid_at(Invalid::DefinitionReference, path));
                        }
                        if active_segments.contains_key(current_def.id.as_str()) {
                            return Err(invalid_at(Invalid::ReplayOrder, path));
                        }
                        active_segments.insert(current_def.id.as_str(), current.as_str());
                    }
                }
                PublishedChange::SegmentMerge { from, into, .. } => {
                    let Some(into_def) = segment_defs.get(into.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if from.is_empty() {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    }
                    for previous in from {
                        let Some(previous_def) = segment_defs.get(previous.as_str()) else {
                            return Err(invalid_at(Invalid::DefinitionReference, path));
                        };
                        if active_segments.remove(previous_def.id.as_str())
                            != Some(previous.as_str())
                        {
                            return Err(invalid_at(Invalid::ReplayOrder, path));
                        }
                    }
                    if active_segments.contains_key(into_def.id.as_str()) {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                    active_segments.insert(into_def.id.as_str(), into.as_str());
                }
                PublishedChange::SegmentRemove { def, .. } => {
                    let Some(content) = segment_defs.get(def.as_str()) else {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    };
                    if active_segments.remove(content.id.as_str()) != Some(def.as_str()) {
                        return Err(invalid_at(Invalid::ReplayOrder, path));
                    }
                }
                PublishedChange::RelationAdd { def } => {
                    if !relation_defs.contains_key(def.as_str()) {
                        return Err(invalid_at(Invalid::DefinitionReference, path));
                    }
                    active_relations.insert(def.as_str());
                }
            }
        }
    }

    // 构建边界自洽：完成状态、覆盖点与中断点。
    if segments.build.complete != segments.build.interrupted_at.is_none() {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.complete",
        ));
    }
    if segments.build.covered != segments.revisions.last().map(|revision| revision.at) {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.covered",
        ));
    }
    if let (Some(covered), Some(interrupted)) =
        (segments.build.covered, segments.build.interrupted_at)
        && interrupted <= covered
    {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.interrupted_at",
        ));
    }
    // 使用量自洽；数值本身不是可信授权依据。
    let usage = segments.build.usage;
    if usage.entries != segments.revisions.len()
        || usage.committed_batches != segments.revisions.len()
        || usage.candidate_defs != candidate_defs.len()
        || usage.segment_defs != segment_defs.len()
        || usage.relation_defs != relation_defs.len()
        || usage.pool_refs > MAX_COMPARE_SLOTS
        || usage.definition_checks > MAX_COMPARE_SLOTS
    {
        return Err(invalid_at(Invalid::UsageMismatch, "$.segments.build.usage"));
    }
    // 可选索引只定位：严格递增、不越界、指向的修订 `at` 必须相等。
    if let Some(index) = &segments.index {
        let mut previous = 0usize;
        for (position, item) in index.iter().enumerate() {
            if item.entry_index == 0
                || item.entry_index <= previous
                || item.entry_index > segments.revisions.len()
                || segments.revisions[item.entry_index - 1].at != item.at
            {
                return Err(invalid_at(
                    Invalid::IndexMismatch,
                    format!("$.segments.index[{position}]"),
                ));
            }
            previous = item.entry_index;
        }
    }
    Ok(())
}

/// 与 canonical 对照：完整发布要求全等；部分发布只比较声明的已覆盖前缀。
///
/// `derivation_partial` 表示重建派生只覆盖 wire 声明的截断前缀。`segments.build.complete`
/// 只描述修订日志；派生截断而修订完整时是合法 partial，必须返回 `PartialVerified`，
/// 不能因修订日志完整就标成完整发布。
fn compare_segments(
    wire: &PublishedSegments,
    expected: &PublishedSegments,
    log: &RevisionLog,
    derivation_partial: bool,
) -> Result<PublishedState, PublishedValidationError> {
    use InvalidReason as Invalid;
    // validator 重建被预算截断时不判 wire 损坏；只有重建完整才把差异判为篡改。
    let validator_truncated = !log.is_complete();
    if wire.build.complete {
        if validator_truncated {
            return Err(PublishedValidationError::Indeterminate(
                IndeterminateStage::Revision,
            ));
        }
        if wire.definitions != expected.definitions {
            return Err(mismatch(
                Invalid::DefinitionMismatch,
                "$.segments.definitions",
                &expected.definitions,
                &wire.definitions,
            ));
        }
        if wire.revisions != expected.revisions {
            return Err(mismatch(
                Invalid::RevisionMismatch,
                "$.segments.revisions",
                &expected.revisions,
                &wire.revisions,
            ));
        }
        if wire.build != expected.build {
            return Err(mismatch(
                Invalid::BuildMismatch,
                "$.segments.build",
                &expected.build,
                &wire.build,
            ));
        }
        return Ok(if derivation_partial {
            PublishedState::PartialVerified
        } else {
            PublishedState::Verified
        });
    }

    // 部分发布：wire 修订必须是 canonical 修订的严格前缀。
    let count = wire.revisions.len();
    if count > expected.revisions.len() {
        // 重建被预算截断时无法排除"验证预算不足"；重建完整时更长即篡改。
        return Err(if validator_truncated {
            PublishedValidationError::Indeterminate(IndeterminateStage::Revision)
        } else {
            invalid_at(Invalid::RevisionMismatch, "$.segments.revisions.len")
        });
    }
    if wire.revisions.as_slice() != &expected.revisions[..count] {
        return Err(mismatch(
            Invalid::RevisionMismatch,
            "$.segments.revisions",
            &expected.revisions[..count],
            &wire.revisions,
        ));
    }
    let covered = count.checked_sub(1).map(|last| expected.revisions[last].at);
    if wire.build.covered != covered {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.covered",
        ));
    }
    let Some(interrupted) = wire.build.interrupted_at else {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.interrupted_at",
        ));
    };
    let Some(interrupted_key) = interrupted.to_batch_key() else {
        return Err(invalid_at(
            Invalid::ReplayOrder,
            "$.segments.build.interrupted_at",
        ));
    };
    if let Some(covered) = covered
        && covered
            .to_batch_key()
            .is_some_and(|covered_key| interrupted_key <= covered_key)
    {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.interrupted_at",
        ));
    }
    // 中断点必须是"下一个真实提交批次"，不能跳过中间批次或自造批次。
    let expected_interrupt = if count < expected.revisions.len() {
        Some(expected.revisions[count].at)
    } else {
        expected.build.interrupted_at
    };
    if expected_interrupt != Some(interrupted) {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.interrupted_at",
        ));
    }
    // 截断状态必须带对应诊断，不静默伪装完整。
    if !wire.build.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.code,
            PublishedRevisionDiagnosticCode::LogBudgetTruncated
                | PublishedRevisionDiagnosticCode::SegmentBudgetTruncated
                | PublishedRevisionDiagnosticCode::DefinitionBudgetTruncated
        )
    }) {
        return Err(invalid_at(
            Invalid::BuildMismatch,
            "$.segments.build.diagnostics",
        ));
    }
    // 定义集合必须恰为被声明修订引用的集合（不多发布未引用定义）。
    let mut referenced: BTreeSet<&str> = BTreeSet::new();
    for revision in &wire.revisions {
        for change in &revision.changes {
            referenced.extend(change.def_ids());
        }
    }
    let filtered: Vec<PublishedDefinition> = expected
        .definitions
        .iter()
        .filter(|definition| referenced.contains(definition.id()))
        .cloned()
        .collect();
    if wire.definitions != filtered {
        return Err(mismatch(
            Invalid::DefinitionMismatch,
            "$.segments.definitions",
            &filtered,
            &wire.definitions,
        ));
    }
    Ok(PublishedState::PartialVerified)
}

/// 引用包含检查；大集合走哈希，避免 `Vec::contains` 的二次放大。
fn contains_all(haystack: &[String], needles: &[String]) -> bool {
    if needles.is_empty() {
        return true;
    }
    if needles.len() <= 8 {
        return needles.iter().all(|needle| haystack.contains(needle));
    }
    let set: HashSet<&str> = haystack.iter().map(String::as_str).collect();
    needles.iter().all(|needle| set.contains(needle.as_str()))
}

/// 逐字段定位首个差异；只用于错误定位，不参与授信判断。
fn mismatch<T: Serialize + ?Sized>(
    reason: InvalidReason,
    prefix: &str,
    expected: &T,
    actual: &T,
) -> PublishedValidationError {
    let path = serde_json::to_value(expected)
        .ok()
        .zip(serde_json::to_value(actual).ok())
        .and_then(|(expected, actual)| find_difference(&expected, &actual, prefix));
    invalid_at(reason, path.unwrap_or_else(|| prefix.to_owned()))
}

fn find_difference(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(expected), Value::Object(actual)) => {
            for (key, value) in expected {
                let child = format!("{path}.{key}");
                match actual.get(key) {
                    Some(other) => {
                        if let Some(found) = find_difference(value, other, &child) {
                            return Some(found);
                        }
                    }
                    None => return Some(child),
                }
            }
            for key in actual.keys() {
                if !expected.contains_key(key) {
                    return Some(format!("{path}.{key}"));
                }
            }
            None
        }
        (Value::Array(expected), Value::Array(actual)) => {
            if expected.len() != actual.len() {
                return Some(format!("{path}.len"));
            }
            for (index, (left, right)) in expected.iter().zip(actual.iter()).enumerate() {
                if let Some(found) = find_difference(left, right, &format!("{path}[{index}]")) {
                    return Some(found);
                }
            }
            None
        }
        _ => {
            if expected == actual {
                None
            } else {
                Some(path.to_owned())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 已校验发布
// ---------------------------------------------------------------------------

/// 已通过独立语义校验的 v2 发布。
///
/// 字段私有；查询（前缀视图、稳定解析、指标重算）只使用 canonical 输入／派生／日志，
/// wire 值不参与。原始 wire 值由调用方按降级需要保留，本类型不复制整棵 Value。
pub struct ValidatedPublished {
    state: PublishedState,
    input: VerifiedInput,
    derivation: Derivation,
    log: RevisionLog,
    identity: PublishedIdentity,
    /// wire 声明的发布边界；查询、只读修订与身份都以此为准。
    boundary: PublishedBoundary,
    artifact: String,
}

/// 已通过校验的发布边界；来自 wire 声明并与 canonical 对照过。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PublishedBoundary {
    /// 已发布修订条目数（wire 声明的条数）。
    revisions: usize,
    /// 已发布覆盖点；零覆盖时为 `None`。
    covered: Option<BatchKey>,
    /// 已声明的首个未覆盖批次；完整发布时为 `None`。
    interrupted: Option<BatchKey>,
}

impl std::fmt::Debug for ValidatedPublished {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValidatedPublished")
            .field("state", &self.state)
            .field("artifact", &self.artifact)
            .finish_non_exhaustive()
    }
}

impl ValidatedPublished {
    fn new(
        state: PublishedState,
        input: VerifiedInput,
        derivation: Derivation,
        log: RevisionLog,
        identity: PublishedIdentity,
        boundary: PublishedBoundary,
    ) -> Self {
        let artifact = artifact_identity(&identity, &boundary, state);
        Self {
            state,
            input,
            derivation,
            log,
            identity,
            boundary,
            artifact,
        }
    }

    /// `verified` 或 `partial_verified`；不可用状态不会构造本类型。
    pub fn state(&self) -> PublishedState {
        self.state
    }

    /// wire 声明的身份（已与 canonical 复算一致）。
    pub fn identity(&self) -> &PublishedIdentity {
        &self.identity
    }

    /// 结构化解说用身份串；用于缓存与诊断，不能替代本类型的语义校验。
    ///
    /// 覆盖点／中断点只取已核 wire 声明，不随验证预算变化。
    pub fn artifact_identity(&self) -> &str {
        &self.artifact
    }

    /// 已验证输入；导出／查询不得另用未验证副本。
    pub fn input(&self) -> &VerifiedInput {
        &self.input
    }

    /// 确定性重建的派生结果。
    pub fn derivation(&self) -> &Derivation {
        &self.derivation
    }

    /// 已发布修订前缀；不暴露重建日志中未发布的后续条目。
    pub fn revisions(&self) -> &[RevisionEntry] {
        let published = self.boundary.revisions.min(self.log.entries().len());
        &self.log.entries()[..published]
    }

    /// 已发布覆盖点；零覆盖为 `None`。
    pub fn published_covered(&self) -> Option<BatchKey> {
        self.boundary.covered
    }

    /// 已声明的首个未覆盖批次；完整发布为 `None`。
    pub fn published_interrupted_at(&self) -> Option<BatchKey> {
        self.boundary.interrupted
    }

    /// 已发布前缀内的视图；部分发布不得查询未发布历史。
    pub fn view_at(
        &self,
        prefix: BatchKey,
        budget: &RevisionQueryBudget,
    ) -> Result<RevisionView, PublishedQueryError> {
        self.check_prefix(prefix)?;
        Ok(self
            .log
            .view_at(&self.input, &self.derivation, prefix, budget)?)
    }

    /// 用稳定事实锚点定位当前段；语义与 `RevisionLog::resolve` 相同。
    pub fn resolve(
        &self,
        view: &RevisionView,
        anchor: &SelectionAnchor,
        budget: &RevisionQueryBudget,
    ) -> Result<SelectionResolution, PublishedQueryError> {
        self.check_prefix(view.requested_prefix())?;
        Ok(self.log.resolve(view, anchor, budget)?)
    }

    /// 按段集合与指标族重算；语义与 `segments_metric` 相同，不读 wire 数值。
    pub fn metric(
        &self,
        view: &RevisionView,
        segment_ids: &[&str],
        family: MetricFamily,
        window: Option<Window>,
    ) -> Result<DerivedMetric, PublishedQueryError> {
        self.check_prefix(view.requested_prefix())?;
        Ok(segments_metric(
            &self.input,
            view.set(),
            segment_ids,
            family,
            window,
        )?)
    }

    /// 请求前缀必须在已发布范围内：零覆盖一律拒绝；部分发布会拒绝覆盖点之后。
    fn check_prefix(&self, prefix: BatchKey) -> Result<(), PublishedQueryError> {
        match self.boundary.covered {
            Some(covered) if prefix <= covered => Ok(()),
            covered => Err(PublishedQueryError::OutsidePublishedPrefix {
                requested: prefix,
                covered,
            }),
        }
    }
}

/// 结构化解说用身份串；格式见合同 §6。时间用位模式十六进制，避免浮点文本差异。
///
/// 覆盖点／中断点取已核 wire 边界，与验证预算无关。
fn artifact_identity(
    identity: &PublishedIdentity,
    boundary: &PublishedBoundary,
    state: PublishedState,
) -> String {
    let parameters = identity.parameters_identity.as_deref().unwrap_or("none");
    let state = match state {
        PublishedState::Verified => "available",
        PublishedState::PartialVerified => "partial",
    };
    format!(
        "wbr.analysis.artifact/v1|wire=v2|rules={RULES_VERSION}|revision={REVISION_VERSION}\
         |params={parameters}|input={}|covered={}|interrupted={}|state={state}",
        identity.input_digest,
        batch_identity(boundary.covered),
        batch_identity(boundary.interrupted),
    )
}

fn batch_identity(value: Option<BatchKey>) -> String {
    match value {
        Some(key) => format!("{:016x},{}", key.t_s().to_bits(), key.record_index()),
        None => "none".to_owned(),
    }
}

/// 对照预算 helper 的模块内精确边界测试（B05b1 R1-5）。
///
/// 只证明 helper 在「恰好通过／再少一个槽」两侧的判据；不冒充 `validate`
/// 全动态路径覆盖，也不依赖真实样本或扫描器。
#[cfg(test)]
mod budget_tests {
    use super::*;

    fn budget_with_slots(slots: usize) -> VerificationBudget {
        VerificationBudget {
            max_compare_slots: slots,
            ..VerificationBudget::default()
        }
    }

    fn compare_error(result: Result<(), PublishedValidationError>) -> bool {
        matches!(
            result,
            Err(PublishedValidationError::Indeterminate(
                IndeterminateStage::Compare
            ))
        )
    }

    #[test]
    fn expected_derivation_budget_boundary_is_exact() {
        let slots = budget_with_slots(10);
        assert!(check_expected_derivation_budget(10, &slots).is_ok());
        assert!(compare_error(check_expected_derivation_budget(11, &slots)));

        let items = budget_with_slots(MAX_DERIVATION_ITEMS);
        assert!(check_expected_derivation_budget(MAX_DERIVATION_ITEMS, &items).is_ok());
        assert!(compare_error(check_expected_derivation_budget(
            MAX_DERIVATION_ITEMS + 1,
            &items
        )));
    }

    #[test]
    fn expected_segments_usage_boundary_is_exact() {
        let slots = budget_with_slots(100);
        let within = ExpectedSegmentsUsage {
            definitions: 1,
            entries: 1,
            changes: 1,
            slots: 100,
        };
        assert!(check_expected_segments_usage(within, &slots).is_ok());
        let over = ExpectedSegmentsUsage {
            slots: 101,
            ..within
        };
        assert!(compare_error(check_expected_segments_usage(over, &slots)));

        let large = budget_with_slots(MAX_COMPARE_SLOTS);
        let at_definitions = ExpectedSegmentsUsage {
            definitions: MAX_DEFINITIONS,
            entries: 0,
            changes: 0,
            slots: 0,
        };
        assert!(check_expected_segments_usage(at_definitions, &large).is_ok());
        assert!(compare_error(check_expected_segments_usage(
            ExpectedSegmentsUsage {
                definitions: MAX_DEFINITIONS + 1,
                ..at_definitions
            },
            &large
        )));

        let at_entries = ExpectedSegmentsUsage {
            definitions: 0,
            entries: MAX_REVISIONS,
            changes: 0,
            slots: 0,
        };
        assert!(check_expected_segments_usage(at_entries, &large).is_ok());
        assert!(compare_error(check_expected_segments_usage(
            ExpectedSegmentsUsage {
                entries: MAX_REVISIONS + 1,
                ..at_entries
            },
            &large
        )));

        let at_changes = ExpectedSegmentsUsage {
            definitions: 0,
            entries: 0,
            changes: MAX_CHANGES,
            slots: 0,
        };
        assert!(check_expected_segments_usage(at_changes, &large).is_ok());
        assert!(compare_error(check_expected_segments_usage(
            ExpectedSegmentsUsage {
                changes: MAX_CHANGES + 1,
                ..at_changes
            },
            &large
        )));
    }
}
