//! D28 R04.1：阅读查询前缀、阶段过滤与有界同源窗口投影原语。
//!
//! 本模块只落 R03 设计（`WBR-Design-261027-004012-01`）§4.1—§4.2、§5.2、§6.5
//! 中批准的核心原语，**不是** v3 内容合同、对象目录或页面读取入口：
//!
//! - 查询三要素：`as_of` 唯一决定前缀 `P`，`scope` 只决定选集，`phase` 只做阶段过滤；
//!   默认 `phase=Both`，旧 `view_at`／`segments_metric` 行为不变。
//! - 前缀只来自同一个已校验发布（`ValidatedPublished`）；接口不接受调用方传入的
//!   view、set 或另一来源的派生，越界一律拒绝，不按 `analysis.covered` 钳制。
//! - `WindowAllFacts` 走 core `view_window`（窗口内全部相关事实，含端点与其他族）；
//!   `SelectedSegmentSamples` 走 core `segments_metric`（只选段 `core_samples`）。
//!   两种账本在身份上分开标注，段入口不扩大为窗口账本。
//! - HP 增量只进 `ProjectionRecord` 的 wrapper：`hp_window_context` 由本模块从
//!   已发布 `DerivedMetric` 派生，**不修改** `DerivedMetric`／v1／v2 形状。
//! - 本批不发布阅读对象目录（R04.3）：公开 `scope=Whole` 返回空对象列表且显式标
//!   `catalog=not_published`（空对象**不等于**本场无内容）；`scope=ReadingObject`
//!   与 `scope=Segment` 的公开解析在完成形状／阶段校验后返回 `selection_not_available`。
//!   窗口与段投影只经有界构造器 `project_window`／`project_segment` 产出，供 R04.3
//!   对象目录填充身份后调用；**不得**把任意窗口接到 server／export 形成拖区间入口
//!   （设计 §4.1 已明确 `Window` 不是用户可选 `scope`）。
//! - 有界性：条目、引用槽、身份字符串字节与计算工作都在归约／构造前预检，乘法与
//!   累加溢出视为预算不足；返回前再按实际条目、引用槽与身份字节复核，超限整批拒绝、
//!   不返回部分结果。身份字节只约束投影身份字符串，不能替代输入事实／样本预算。
//!   现行 v2 上限与设计 §6.6 的保守初值只作为默认值来源，不承诺容量。
//! - 参数与覆盖：负前缀与空对象／选择身份按 `invalid_argument` 拒绝；`Whole` 的
//!   `confirmed_through` 在内容目录未发布时为 `None`，分析覆盖不冒充内容覆盖。

use std::collections::BTreeSet;

use serde::Serialize;

use super::derive::{
    BatchKey, DEFAULT_MAX_SAMPLES, DerivedMetric, MetricFamily, MetricScope, Phase,
    SupportInterval, Window, view_window,
};
use super::published::{PublishedQueryError, ValidatedPublished};
use super::revision::RevisionQueryBudget;
use super::segments::{SegmentError, SegmentSet, segments_metric};
use super::{FactKind, MAX_FACTS, MAX_RECORD_INDEX};

/// 投影规则版本；设计 §5.5 示例值，随 R04.3 的 v3 合同冻结。
pub const PROJECTION_RULES_VERSION: &str = "wbr.analysis.projection.1";

/// 内容条目上限（设计 §6.6 保守初值，沿用派生条目上限）。
pub const MAX_PROJECTION_ITEMS: usize = 400_000;
/// 引用槽上限（设计 §6.6 沿用对照槽上限）。
pub const MAX_PROJECTION_REFERENCE_SLOTS: usize = 2_000_000;
/// 单次查询工作预算（设计 §6.6：工作计数 ≤ 2,000,000；与修订查询上限同量级）。
pub const MAX_PROJECTION_WORK: usize = 2_000_000;
/// 身份字符串克隆字节上限（设计 §6.6 wire 字节初值 64 MiB，只约束投影身份）。
pub const MAX_PROJECTION_IDENTITY_BYTES: usize = 64 * 1024 * 1024;
/// 段选择数量上限；与 `RevisionQueryBudget::max_materialized_segments` 对齐。
pub const MAX_SEGMENT_SELECTION: usize = 65_536;

/// 投影族顺序；与 core `derive::FAMILIES` 一致。
///
/// `derive::FAMILIES` 是私有常量，本模块不复制其算法，只在段选择入口按族调用
/// `segments_metric`；模块内测试会与 core 窗口视图逐族对照，避免顺序漂移。
pub const PROJECTION_FAMILIES: [MetricFamily; 9] = [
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

// ---------------------------------------------------------------------------
// 预算
// ---------------------------------------------------------------------------

/// 阅读查询预算。默认值只取现行 v2 上限与设计 §6.6 保守初值，不是容量承诺。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingBudget {
    /// 输入事实数上限。
    pub max_facts: usize,
    /// 派生样本数上限。
    pub max_samples: usize,
    /// 读数数上限（读数只来自 HP／MaxHP／恢复池／恢复累计事实）。
    pub max_readings: usize,
    /// 单次段选择（去重后）数量上限。
    pub max_segment_ids: usize,
    /// 输出引用槽上限（事实＋样本＋支持区间）。
    pub max_reference_slots: usize,
    /// 输出条目上限。
    pub max_items: usize,
    /// 计算工作上限；乘法／累加溢出同样视为预算不足。
    pub max_work: usize,
    /// 投影身份字符串克隆字节上限；在克隆前按条数上界检查。
    pub max_identity_bytes: usize,
}

impl Default for ReadingBudget {
    fn default() -> Self {
        Self {
            max_facts: MAX_FACTS,
            max_samples: DEFAULT_MAX_SAMPLES,
            max_readings: MAX_FACTS,
            max_segment_ids: MAX_SEGMENT_SELECTION,
            max_reference_slots: MAX_PROJECTION_REFERENCE_SLOTS,
            max_items: MAX_PROJECTION_ITEMS,
            max_work: MAX_PROJECTION_WORK,
            max_identity_bytes: MAX_PROJECTION_IDENTITY_BYTES,
        }
    }
}

/// 乘法预算：先检查乘法溢出，再检查上限；两者都返回同一阶段的预算不足。
fn check_product(
    stage: &'static str,
    left: usize,
    right: usize,
    allowed: usize,
) -> Result<usize, ReadingError> {
    let value = left
        .checked_mul(right)
        .ok_or(ReadingError::BudgetExceeded {
            stage,
            needed: usize::MAX,
            allowed,
        })?;
    if value > allowed {
        return Err(ReadingError::BudgetExceeded {
            stage,
            needed: value,
            allowed,
        });
    }
    Ok(value)
}

/// 加法预算：溢出与超限同样拒绝。
fn check_sum(
    stage: &'static str,
    left: usize,
    right: usize,
    allowed: usize,
) -> Result<usize, ReadingError> {
    let value = left
        .checked_add(right)
        .ok_or(ReadingError::BudgetExceeded {
            stage,
            needed: usize::MAX,
            allowed,
        })?;
    if value > allowed {
        return Err(ReadingError::BudgetExceeded {
            stage,
            needed: value,
            allowed,
        });
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// 阅读查询失败原因；按设计 §4.6 分类，不把内部路径带进错误文本。
#[derive(Debug, thiserror::Error)]
pub enum ReadingError {
    #[error("查询参数无效：{0}")]
    InvalidArgument(&'static str),
    #[error("分析发布零覆盖，不能查询")]
    NoCoverage,
    #[error("查询越过已发布前缀：请求 {requested:?}，已覆盖 {covered:?}")]
    OutsidePublishedPrefix {
        /// 请求的前缀。
        requested: BatchKey,
        /// 已发布覆盖点；零覆盖时为 `None`。
        covered: Option<BatchKey>,
    },
    #[error("尾段不可用：结果批次尚未可见")]
    PhaseUnavailable,
    #[error("选择非法：{0}")]
    InvalidSelection(&'static str),
    #[error("段选择与请求阶段不一致")]
    SegmentPhaseMismatch,
    #[error("选择在当前前缀不可用：{scope}（{detail}）")]
    SelectionNotAvailable {
        /// 选择类型，例如 `reading_object`／`segment`。
        scope: &'static str,
        /// 不泄露内部路径的具体标识或数量说明。
        detail: String,
    },
    #[error("段选择超过预算")]
    SegmentSelectionBudget,
    #[error("阅读预算超限：{stage} 需要 {needed}，允许 {allowed}")]
    BudgetExceeded {
        /// 预算阶段名；用于诊断。
        stage: &'static str,
        /// 实际需求；溢出时为 `usize::MAX`。
        needed: usize,
        /// 该阶段上限。
        allowed: usize,
    },
    #[error("投影来源与已发布对象不一致")]
    SourceMismatch,
    #[error(transparent)]
    Published(#[from] PublishedQueryError),
}

// ---------------------------------------------------------------------------
// 查询三要素
// ---------------------------------------------------------------------------

/// `as_of`：唯一决定查询前缀 `P`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReadingAsOf {
    /// `P = covered`；零覆盖拒绝。
    WholePublished,
    /// `P = key`；必须不越过已发布覆盖点。
    Batch(BatchKey),
    /// 先拒绝非有限／负 `t_s`，再 clamp 到 `[0, recorded_end]`，`P = (clamped, MAX)`。
    SnapshotAt {
        /// 请求秒；先拒绝非法值再 clamp。
        t_s: f64,
    },
}

/// 相位过滤；默认 `Both` 与旧输出一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReadingPhase {
    Battle,
    Tail,
    #[default]
    Both,
}

impl ReadingPhase {
    /// 该过滤是否包含单阶段投影。
    pub fn includes(self, phase: Phase) -> bool {
        match self {
            Self::Both => true,
            Self::Battle => phase == Phase::Battle,
            Self::Tail => phase == Phase::Tail,
        }
    }

    /// 单阶段取值；`Both` 返回 `None`。
    pub fn single(self) -> Option<Phase> {
        match self {
            Self::Both => None,
            Self::Battle => Some(Phase::Battle),
            Self::Tail => Some(Phase::Tail),
        }
    }
}

/// `scope`：只决定选集，不决定前缀。
#[derive(Debug, Clone, PartialEq)]
pub enum ReadingScope {
    /// `P` 处全部活跃阅读对象及其各自投影；不把重叠窗口相加。
    Whole,
    /// 单个已发布阅读对象（目录未发布前一律 `selection_not_available`）。
    ReadingObject {
        /// 阅读对象标识。
        object_id: String,
    },
    /// 一段或多段核心样本（必须同阶段，且与 `phase` 一致）。
    Segment {
        /// 段标识；空集合非法。
        segment_ids: Vec<String>,
    },
}

/// 查询三要素。
#[derive(Debug, Clone, PartialEq)]
pub struct ReadingQuery {
    pub as_of: ReadingAsOf,
    pub scope: ReadingScope,
    pub phase: ReadingPhase,
}

impl ReadingQuery {
    /// 默认 `phase=Both`。
    pub fn new(as_of: ReadingAsOf, scope: ReadingScope) -> Self {
        Self {
            as_of,
            scope,
            phase: ReadingPhase::default(),
        }
    }

    /// 显式阶段过滤。
    pub fn with_phase(mut self, phase: ReadingPhase) -> Self {
        self.phase = phase;
        self
    }
}

/// 查询前缀与结果分期；`prefix = requested`，不裁剪。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ReadingPrefix {
    pub requested: BatchKey,
    pub prefix: BatchKey,
    /// 分析发布覆盖点；零覆盖为 `None`。
    pub covered: Option<BatchKey>,
    /// 结果批次在 `P` 可见时为 `Some`。
    pub result: Option<BatchKey>,
    pub phase: ReadingPhase,
}

/// 查询元信息；只报告本次前缀与已确认覆盖，不写入投影身份。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct QueryMeta {
    pub query_prefix: BatchKey,
    pub confirmed_through: Option<BatchKey>,
}

/// 阅读对象目录状态；R04.3 前恒 `not_published`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogState {
    Published,
    NotPublished,
}

/// 查询页：前缀、元信息、目录状态与投影。
///
/// 本批 `catalog=not_published` 时 `projections` 必为空；空列表**不等于**本场无内容。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadingPage {
    pub prefix: ReadingPrefix,
    pub meta: QueryMeta,
    pub catalog: CatalogState,
    pub projections: Vec<ReadingProjection>,
}

// ---------------------------------------------------------------------------
// 投影身份
// ---------------------------------------------------------------------------

/// 投影选择身份；两种账本不互替。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelectionIdentity {
    /// 窗口内全部相关事实（含端点与其他族）。
    WindowAllFacts { window: Window },
    /// 只选段 `core_samples`，不补端点、不含其他族。
    SelectedSegmentSamples {
        /// 规范化（去重、排序）后的段标识。
        segment_ids: Vec<String>,
        /// 关联的阅读对象／选择标识；由对象目录提供。
        selection_id: String,
    },
}

/// 当时活跃定义引用。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DefinitionRef {
    pub logic_id: String,
    pub def_id: String,
    pub first_visible: BatchKey,
}

/// 投影的复合身份；`metric.id` 不作唯一键。
///
/// 本批 `context_input_digest` 为 `None`（v2 基线没有 v3 上下文），R04.3 由
/// `ContextInput` 重建后填入；`computed_at`／`available_at` 只表达本次前缀下的
/// 计算与首次可见批次，内容修订流接入后按设计 §4.3 推进。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContentIdentity {
    pub object_id: String,
    pub object_revision_id: String,
    pub family: MetricFamily,
    pub source_id: String,
    pub input_digest: String,
    pub context_input_digest: Option<String>,
    pub rules_version: String,
    pub revision_version: String,
    pub projection_rules_version: String,
    pub parameters_identity: Option<String>,
    pub selection: SelectionIdentity,
    pub phase: Phase,
    pub definition: Option<DefinitionRef>,
    pub computed_at: BatchKey,
    pub available_at: BatchKey,
}

/// HP 窗口增量，只存在于投影 wrapper；embedded `metric` 保持原形。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HpWindowContext {
    /// `window.start_t_s − previous.at.t_s`；前锚点不可得为 `None`。
    pub before_window_age_s: Option<f64>,
    /// 与 embedded metric 的 `age_s` 同一参考点。
    pub age_reference_t_s: f64,
}

/// 单条投影；`metric` 为 core 已发布形状，不新增键。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadingProjection {
    pub identity: ContentIdentity,
    pub title_key: Option<String>,
    pub metric: DerivedMetric,
    pub hp_window_context: Option<HpWindowContext>,
    pub facts_count: u64,
    pub samples_count: u64,
    pub support: Vec<SupportInterval>,
}

// ---------------------------------------------------------------------------
// 前缀解析
// ---------------------------------------------------------------------------

/// 由 `as_of` 决定前缀 `P`；越界拒绝，不钳制。
///
/// `SnapshotAt` 先拒绝非有限或负 `t_s`，再 clamp 到 `[0, recorded_end]`；clamp 后
/// 仍越过已发布覆盖点则 `outside_published_prefix`（沿用 export `prefix_for` 语义）。
pub fn resolve_prefix(
    as_of: ReadingAsOf,
    covered: Option<BatchKey>,
    recorded_end_t_s: f64,
) -> Result<BatchKey, ReadingError> {
    match as_of {
        ReadingAsOf::WholePublished => covered.ok_or(ReadingError::NoCoverage),
        ReadingAsOf::Batch(requested) => {
            if requested.t_s() < 0.0 {
                return Err(ReadingError::InvalidArgument("batch_prefix_t_s"));
            }
            match covered {
                None => Err(ReadingError::NoCoverage),
                Some(covered) if requested > covered => Err(ReadingError::OutsidePublishedPrefix {
                    requested,
                    covered: Some(covered),
                }),
                Some(_) => Ok(requested),
            }
        }
        ReadingAsOf::SnapshotAt { t_s } => {
            if !t_s.is_finite() || t_s < 0.0 {
                return Err(ReadingError::InvalidArgument("snapshot_t_s"));
            }
            if !recorded_end_t_s.is_finite() || recorded_end_t_s < 0.0 {
                return Err(ReadingError::InvalidArgument("recorded_end_t_s"));
            }
            let covered = covered.ok_or(ReadingError::NoCoverage)?;
            let clamped = t_s.clamp(0.0, recorded_end_t_s);
            let requested = BatchKey::new(clamped, MAX_RECORD_INDEX)
                .map_err(|_| ReadingError::InvalidArgument("snapshot_t_s"))?;
            if requested > covered {
                return Err(ReadingError::OutsidePublishedPrefix {
                    requested,
                    covered: Some(covered),
                });
            }
            Ok(requested)
        }
    }
}

// ---------------------------------------------------------------------------
// HP 窗口 wrapper
// ---------------------------------------------------------------------------

/// 从已发布的 HP 窗口指标派生 wrapper 增量；不修改 `DerivedMetric`。
///
/// 只对 `HpReadings` 且 `scope=Window(window)` 的指标返回 `Some`；参考点与 embedded
/// `age_s` 一致（窗口内最后读数，缺失时取窗口末端）。前锚点缺失时
/// `before_window_age_s=None`，不用 0 冒充。
pub fn hp_window_context(metric: &DerivedMetric, window: Window) -> Option<HpWindowContext> {
    if metric.family != MetricFamily::HpReadings {
        return None;
    }
    if metric.scope != MetricScope::Window(window) {
        return None;
    }
    let previous = metric
        .anchors
        .iter()
        .filter(|anchor| anchor.at.t_s() <= window.start_t_s())
        .max_by_key(|anchor| anchor.at);
    let current = metric
        .anchors
        .iter()
        .filter(|anchor| {
            anchor.at.t_s() > window.start_t_s() && anchor.at.t_s() <= window.end_t_s()
        })
        .max_by_key(|anchor| anchor.at);
    let reference_t_s = current.map_or(window.end_t_s(), |anchor| anchor.at.t_s());
    let before_window_age_s =
        previous.map(|anchor| normalize_zero(window.start_t_s() - anchor.at.t_s()));
    Some(HpWindowContext {
        before_window_age_s,
        age_reference_t_s: normalize_zero(reference_t_s),
    })
}

/// 把 `-0.0` 规范为 `+0.0`，避免身份与比较出现两种零。
fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

// ---------------------------------------------------------------------------
// 有界构造器
// ---------------------------------------------------------------------------

/// 构造器使用的对象身份；R04.3 前只由目录 owner 或测试提供，不是公开对象注册。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectionObject {
    pub object_id: String,
    pub object_revision_id: String,
    pub title_key: Option<String>,
    pub definition: DefinitionRef,
}

/// 窗口投影请求；`Window` 只出现在这里，不是用户可选 `scope`。
#[derive(Debug, Clone, PartialEq)]
pub struct WindowProjectionRequest {
    pub object: ProjectionObject,
    pub window: Window,
    pub phase: ReadingPhase,
}

/// 段投影请求；只选段核心样本，不补端点。
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentProjectionRequest {
    pub object: ProjectionObject,
    /// 关联到阅读对象的稳定选择标识。
    pub selection_id: String,
    pub segment_ids: Vec<String>,
    /// 单阶段；段选择不接受 `Both`。
    pub phase: Phase,
}

// ---------------------------------------------------------------------------
// 会话
// ---------------------------------------------------------------------------

/// 绑定单个已校验发布的阅读会话。
///
/// 字段私有且只持引用：查询不接受外部 view、set 或另一来源派生，前缀只对照本发布
/// 的 `published_covered`。会话不复制整棵发布，也不缓存查询结果。
pub struct ReadingSession<'a> {
    published: &'a ValidatedPublished,
    budget: ReadingBudget,
    revision: RevisionQueryBudget,
}

impl<'a> ReadingSession<'a> {
    /// 默认预算；构造不失败，预算在查询时预检。
    pub fn new(published: &'a ValidatedPublished) -> Self {
        Self {
            published,
            budget: ReadingBudget::default(),
            revision: RevisionQueryBudget::default(),
        }
    }

    /// 显式预算；只替换查询侧限值，不改变已发布内容。
    pub fn with_budgets(
        published: &'a ValidatedPublished,
        budget: ReadingBudget,
        revision: RevisionQueryBudget,
    ) -> Self {
        Self {
            published,
            budget,
            revision,
        }
    }

    /// 本会话绑定的已发布覆盖点。
    pub fn published_covered(&self) -> Option<BatchKey> {
        self.published.published_covered()
    }

    /// 本会话绑定的记录终点秒。
    pub fn recorded_end_t_s(&self) -> f64 {
        self.published.input().recorded_end_s()
    }

    /// 执行阅读查询。
    ///
    /// 顺序：`as_of` 决定 `P` → 输入预算预检 → `Tail` 可用性 → `scope` 形状与阶段；
    /// `Whole` 不合并任何窗口，`ReadingObject`／`Segment` 的公开解析在对象目录未发布时
    /// 返回 `selection_not_available`（段选择先做形状与阶段校验）。
    pub fn query(&self, query: &ReadingQuery) -> Result<ReadingPage, ReadingError> {
        let prefix = resolve_prefix(
            query.as_of,
            self.published_covered(),
            self.recorded_end_t_s(),
        )?;
        self.check_input_budget()?;
        let result = self.result_at(prefix);
        if query.phase == ReadingPhase::Tail && result.is_none() {
            return Err(ReadingError::PhaseUnavailable);
        }
        match &query.scope {
            ReadingScope::Whole => Ok(ReadingPage {
                prefix: ReadingPrefix {
                    requested: prefix,
                    prefix,
                    covered: self.published_covered(),
                    result,
                    phase: query.phase,
                },
                meta: QueryMeta {
                    // 内容目录未发布：分析的 `covered` 只是输入覆盖，不能冒充内容覆盖。
                    query_prefix: prefix,
                    confirmed_through: None,
                },
                catalog: CatalogState::NotPublished,
                projections: Vec::new(),
            }),
            ReadingScope::ReadingObject { object_id } => Err(ReadingError::SelectionNotAvailable {
                scope: "reading_object",
                detail: object_id.clone(),
            }),
            ReadingScope::Segment { segment_ids } => {
                if segment_ids.is_empty() {
                    return Err(ReadingError::InvalidArgument("empty_segment_ids"));
                }
                if query.phase == ReadingPhase::Both {
                    return Err(ReadingError::InvalidSelection(
                        "segment_scope_requires_single_phase",
                    ));
                }
                let phase = query
                    .phase
                    .single()
                    .ok_or(ReadingError::InvalidSelection("phase"))?;
                self.check_segment_count(segment_ids.len())?;
                let view = self.published.view_at(prefix, &self.revision)?;
                let ids = canonical_segment_ids(segment_ids);
                self.check_segment_phases(view.set(), &ids, phase)?;
                // 本批没有已发布对象目录；段选择尚无可解析的对象身份，不伪造。
                Err(ReadingError::SelectionNotAvailable {
                    scope: "segment",
                    detail: format!("{} segment(s)", ids.len()),
                })
            }
        }
    }

    /// 构造窗口投影：核心 `view_window` 的唯一包装，只供对象目录构造器使用。
    ///
    /// `prefix` 必须在本发布覆盖内；不按 `analysis.covered` 钳制或改写。
    pub fn project_window(
        &self,
        prefix: BatchKey,
        request: &WindowProjectionRequest,
    ) -> Result<Vec<ReadingProjection>, ReadingError> {
        self.check_prefix(prefix)?;
        self.check_definition(&request.object.definition, prefix)?;
        self.check_object_identity(&request.object)?;
        self.check_input_budget()?;
        let result = self.result_at(prefix);
        if request.phase == ReadingPhase::Tail && result.is_none() {
            return Err(ReadingError::PhaseUnavailable);
        }
        let phases = self.planned_phases(prefix, request.phase);
        let selection = SelectionIdentity::WindowAllFacts {
            window: request.window,
        };
        // 预算门禁全部在归约与构造之前：条目、引用槽、身份字节，然后计算工作。
        self.check_window_plan(request.window, &request.object, &selection, &phases)?;
        // 工作按 core `view_window` 的实际计算量收取：它先算全部可见阶段、再按请求过滤，
        // 结果可见时 Battle-only 也承担两阶段工作，不能按过滤后的 `phases.len()` 低估。
        let computed_phases = if result.is_some() { 2 } else { 1 };
        self.check_window_work(computed_phases)?;
        let view = view_window(self.published.derivation(), prefix, request.window);
        let mut projections = Vec::with_capacity(phases.len() * PROJECTION_FAMILIES.len());
        for phase_metrics in &view.phases {
            if !request.phase.includes(phase_metrics.phase) {
                continue;
            }
            for metric in &phase_metrics.metrics {
                projections.push(self.projection_for(
                    prefix,
                    request.object.clone(),
                    selection.clone(),
                    metric,
                ));
            }
        }
        self.check_projection_budget(&projections)?;
        Ok(projections)
    }

    /// 构造段投影：核心 `segments_metric` 的唯一包装，只选段核心样本。
    ///
    /// 段必须同阶段且与 `request.phase` 一致；不补端点、不含其他族。
    pub fn project_segment(
        &self,
        prefix: BatchKey,
        request: &SegmentProjectionRequest,
    ) -> Result<Vec<ReadingProjection>, ReadingError> {
        self.check_prefix(prefix)?;
        self.check_definition(&request.object.definition, prefix)?;
        self.check_object_identity(&request.object)?;
        if request.segment_ids.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_segment_ids"));
        }
        if request.selection_id.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_selection_id"));
        }
        self.check_segment_count(request.segment_ids.len())?;
        self.check_input_budget()?;
        let result = self.result_at(prefix);
        if request.phase == Phase::Tail && result.is_none() {
            return Err(ReadingError::PhaseUnavailable);
        }
        let view = self.published.view_at(prefix, &self.revision)?;
        let ids = canonical_segment_ids(&request.segment_ids);
        self.check_segment_phases(view.set(), &ids, request.phase)?;
        // 段选择的工作量按「所有所选段核心样本总引用」上界计，不按段数。
        let (selected, fact_refs) = self.selected_segment_scale(view.set(), &ids)?;
        let selection = SelectionIdentity::SelectedSegmentSamples {
            segment_ids: ids.clone(),
            selection_id: request.selection_id.clone(),
        };
        self.check_segment_plan(&request.object, &selection, selected, fact_refs)?;
        self.check_segment_work(ids.len(), selected)?;
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut projections = Vec::with_capacity(PROJECTION_FAMILIES.len());
        for family in PROJECTION_FAMILIES {
            let metric =
                segments_metric(self.published.input(), view.set(), &id_refs, family, None)
                    .map_err(map_segment_error)?;
            projections.push(self.projection_for(
                prefix,
                request.object.clone(),
                selection.clone(),
                &metric,
            ));
        }
        self.check_projection_budget(&projections)?;
        Ok(projections)
    }

    /// 请求前缀必须非负且在本发布覆盖内；零覆盖一律拒绝。
    fn check_prefix(&self, prefix: BatchKey) -> Result<(), ReadingError> {
        if prefix.t_s() < 0.0 {
            return Err(ReadingError::InvalidArgument("prefix_t_s"));
        }
        match self.published_covered() {
            None => Err(ReadingError::NoCoverage),
            Some(covered) if prefix > covered => Err(ReadingError::OutsidePublishedPrefix {
                requested: prefix,
                covered: Some(covered),
            }),
            Some(_) => Ok(()),
        }
    }

    /// 对象身份不得为空；空身份不生成伪投影。
    fn check_object_identity(&self, object: &ProjectionObject) -> Result<(), ReadingError> {
        if object.object_id.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_object_id"));
        }
        if object.object_revision_id.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_object_revision_id"));
        }
        if object.definition.logic_id.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_logic_id"));
        }
        if object.definition.def_id.is_empty() {
            return Err(ReadingError::InvalidArgument("empty_def_id"));
        }
        Ok(())
    }

    fn check_definition(
        &self,
        definition: &DefinitionRef,
        prefix: BatchKey,
    ) -> Result<(), ReadingError> {
        if definition.first_visible > prefix {
            return Err(ReadingError::InvalidArgument("definition_after_prefix"));
        }
        Ok(())
    }

    /// 结果批次只有在 `P` 可见时才进入前缀与阶段判断。
    fn result_at(&self, prefix: BatchKey) -> Option<BatchKey> {
        self.published
            .input()
            .result_available_at()
            .filter(|at| *at <= prefix)
    }

    /// 输入事实／样本／读数预检；读数只来自四类读数事实。
    fn check_input_budget(&self) -> Result<(), ReadingError> {
        let facts = self.published.input().facts();
        if facts.len() > self.budget.max_facts {
            return Err(ReadingError::BudgetExceeded {
                stage: "facts",
                needed: facts.len(),
                allowed: self.budget.max_facts,
            });
        }
        let readings = facts
            .iter()
            .filter(|fact| {
                matches!(
                    fact.kind,
                    FactKind::Hp
                        | FactKind::MaxHp
                        | FactKind::RegeneratedHealth
                        | FactKind::RegenerationHealth
                )
            })
            .count();
        if readings > self.budget.max_readings {
            return Err(ReadingError::BudgetExceeded {
                stage: "readings",
                needed: readings,
                allowed: self.budget.max_readings,
            });
        }
        let samples = self.published.derivation().samples().len();
        if samples > self.budget.max_samples {
            return Err(ReadingError::BudgetExceeded {
                stage: "samples",
                needed: samples,
                allowed: self.budget.max_samples,
            });
        }
        Ok(())
    }

    fn check_segment_count(&self, count: usize) -> Result<(), ReadingError> {
        if count > self.budget.max_segment_ids {
            return Err(ReadingError::BudgetExceeded {
                stage: "segment_ids",
                needed: count,
                allowed: self.budget.max_segment_ids,
            });
        }
        Ok(())
    }

    /// 计划阶段索引：`Both` 在结果可见时两阶段，否则只 Battle；单阶段只取该阶段。
    fn planned_phases(&self, prefix: BatchKey, phase: ReadingPhase) -> Vec<usize> {
        match phase {
            ReadingPhase::Battle => vec![0],
            ReadingPhase::Tail => vec![1],
            ReadingPhase::Both => {
                if self.result_at(prefix).is_some() {
                    vec![0, 1]
                } else {
                    vec![0]
                }
            }
        }
    }

    /// 窗口投影的事前门禁：条目、引用槽与身份字节都在归约前估算并检查。
    ///
    /// 引用上界复用 core `window_scale`（与归约同一窗口判定），
    /// 读数锚点按阶段读数总量保守计入每个族；不做归约、不克隆身份。
    fn check_window_plan(
        &self,
        window: Window,
        object: &ProjectionObject,
        selection: &SelectionIdentity,
        phases: &[usize],
    ) -> Result<(), ReadingError> {
        let counts = self.published.derivation().budget_counts();
        let scale = self.published.derivation().window_scale(window);
        let items = check_product(
            "items",
            phases.len(),
            PROJECTION_FAMILIES.len(),
            self.budget.max_items,
        )?;
        let mut slots = 0usize;
        for phase in phases {
            for family in 0..PROJECTION_FAMILIES.len() {
                let samples = scale.phase_samples[*phase][family];
                let facts = scale.phase_fact_refs[*phase][family];
                let unknowns = scale.phase_unknowns[*phase][family];
                for value in [samples, facts, samples, unknowns, counts.readings] {
                    slots = check_sum(
                        "reference_slots",
                        slots,
                        value,
                        self.budget.max_reference_slots,
                    )?;
                }
            }
        }
        self.check_identity_bytes(object, selection, items)
    }

    /// 段投影的事前门禁：条目、引用槽（按所选样本总引用）与身份字节。
    fn check_segment_plan(
        &self,
        object: &ProjectionObject,
        selection: &SelectionIdentity,
        selected: usize,
        fact_refs: usize,
    ) -> Result<(), ReadingError> {
        let items = PROJECTION_FAMILIES.len();
        if items > self.budget.max_items {
            return Err(ReadingError::BudgetExceeded {
                stage: "items",
                needed: items,
                allowed: self.budget.max_items,
            });
        }
        let counts = self.published.derivation().budget_counts();
        let mut per_family = 0usize;
        // 样本引用、事实引用、支持区间（每样本一条，未知另计）与读数锚点。
        for value in [selected, fact_refs, selected, selected, counts.readings] {
            per_family = check_sum(
                "reference_slots",
                per_family,
                value,
                self.budget.max_reference_slots,
            )?;
        }
        check_product(
            "reference_slots",
            per_family,
            PROJECTION_FAMILIES.len(),
            self.budget.max_reference_slots,
        )?;
        self.check_identity_bytes(object, selection, items)
    }

    /// 身份字符串克隆字节门禁：按每项身份字节 × 条目上界检查，在克隆前执行。
    fn check_identity_bytes(
        &self,
        object: &ProjectionObject,
        selection: &SelectionIdentity,
        items: usize,
    ) -> Result<(), ReadingError> {
        let identity = self.published.identity();
        let mut per_item = 0usize;
        for len in [
            object.object_id.len(),
            object.object_revision_id.len(),
            object.title_key.as_deref().map_or(0, str::len),
            object.definition.logic_id.len(),
            object.definition.def_id.len(),
            self.published.input().source_id().len(),
            identity.input_digest.len(),
            identity.rules_version.len(),
            identity.revision_version.len(),
            PROJECTION_RULES_VERSION.len(),
            identity.parameters_identity.as_deref().map_or(0, str::len),
            selection_bytes(selection),
        ] {
            per_item = check_sum(
                "identity_bytes",
                per_item,
                len,
                self.budget.max_identity_bytes,
            )?;
        }
        check_product(
            "identity_bytes",
            per_item,
            items,
            self.budget.max_identity_bytes,
        )?;
        Ok(())
    }

    /// 所选段的核心样本总引用与支持事实总引用；溢出视为预算不足。
    fn selected_segment_scale(
        &self,
        set: &SegmentSet,
        ids: &[String],
    ) -> Result<(usize, usize), ReadingError> {
        let mut samples = 0usize;
        let mut facts = 0usize;
        for id in ids {
            let segment = set
                .segment(id)
                .ok_or_else(|| ReadingError::SelectionNotAvailable {
                    scope: "segment",
                    detail: id.clone(),
                })?;
            samples = check_sum(
                "segment_work",
                samples,
                segment.core_samples.len(),
                usize::MAX,
            )?;
            facts = check_sum(
                "segment_work",
                facts,
                segment.support_facts.len(),
                usize::MAX,
            )?;
        }
        Ok((samples, facts))
    }

    /// 窗口投影工作预检：事实读取、样本／读数／首次观测的每阶段扫描与九族归约。
    fn check_window_work(&self, phases: usize) -> Result<(), ReadingError> {
        let counts = self.published.derivation().budget_counts();
        let facts = check_product(
            "window_work",
            counts.facts,
            WINDOW_FACT_WORK,
            self.budget.max_work,
        )?;
        let mut scanned = 0usize;
        for value in [counts.samples, counts.readings, counts.firsts] {
            scanned = check_sum("window_work", scanned, value, self.budget.max_work)?;
        }
        let per_phase = check_product(
            "window_work",
            scanned,
            WINDOW_WORK_PER_SAMPLE,
            self.budget.max_work,
        )?;
        let phased = check_product("window_work", per_phase, phases, self.budget.max_work)?;
        check_sum("window_work", facts, phased, self.budget.max_work)?;
        Ok(())
    }

    /// 段投影工作预检：每族重建一次样本（事实＋样本＋读数＋首次观测），
    /// 再按所选样本总量在全集样本中查找（二次放大在归约前计入）。
    fn check_segment_work(&self, segments: usize, selected: usize) -> Result<(), ReadingError> {
        let counts = self.published.derivation().budget_counts();
        let mut base = 0usize;
        for value in [counts.facts, counts.samples, counts.readings, counts.firsts] {
            base = check_sum("segment_rebuild", base, value, self.budget.max_work)?;
        }
        let rebuild = check_product(
            "segment_rebuild",
            base,
            PROJECTION_FAMILIES.len(),
            self.budget.max_work,
        )?;
        let scan = check_product(
            "segment_scan",
            selected,
            counts.samples,
            self.budget.max_work,
        )?;
        let scan = check_product(
            "segment_scan",
            scan,
            PROJECTION_FAMILIES.len(),
            self.budget.max_work,
        )?;
        // 段视图查找与规范化也计入：按所选段数与所选核心样本总引用计常数上界。
        let view = check_product(
            "segment_view",
            segments,
            SEGMENT_VIEW_WORK,
            self.budget.max_work,
        )?;
        let normalize = check_product(
            "segment_normalize",
            selected,
            SEGMENT_NORMALIZE_WORK,
            self.budget.max_work,
        )?;
        let total = check_sum("segment_work", rebuild, scan, self.budget.max_work)?;
        let total = check_sum("segment_work", total, view, self.budget.max_work)?;
        check_sum("segment_work", total, normalize, self.budget.max_work)?;
        Ok(())
    }

    /// 输出条目、引用槽与身份字节复核；超限整批拒绝，不返回部分结果。
    fn check_projection_budget(
        &self,
        projections: &[ReadingProjection],
    ) -> Result<(), ReadingError> {
        if projections.len() > self.budget.max_items {
            return Err(ReadingError::BudgetExceeded {
                stage: "items",
                needed: projections.len(),
                allowed: self.budget.max_items,
            });
        }
        let mut slots = 0usize;
        let mut bytes = 0usize;
        for projection in projections {
            let facts = usize::try_from(projection.facts_count).unwrap_or(usize::MAX);
            slots = check_sum(
                "reference_slots",
                slots,
                facts,
                self.budget.max_reference_slots,
            )?;
            let samples = usize::try_from(projection.samples_count).unwrap_or(usize::MAX);
            slots = check_sum(
                "reference_slots",
                slots,
                samples,
                self.budget.max_reference_slots,
            )?;
            slots = check_sum(
                "reference_slots",
                slots,
                projection.support.len(),
                self.budget.max_reference_slots,
            )?;
            bytes = check_sum(
                "identity_bytes",
                bytes,
                projection_identity_bytes(projection),
                self.budget.max_identity_bytes,
            )?;
        }
        Ok(())
    }

    /// 段集合校验：段必须存在、同阶段，且与请求阶段一致。
    fn check_segment_phases(
        &self,
        set: &SegmentSet,
        ids: &[String],
        phase: Phase,
    ) -> Result<(), ReadingError> {
        let mut selected_phase: Option<Phase> = None;
        for id in ids {
            let segment = set
                .segment(id)
                .ok_or_else(|| ReadingError::SelectionNotAvailable {
                    scope: "segment",
                    detail: id.clone(),
                })?;
            match selected_phase {
                Some(existing) if existing != segment.phase => {
                    return Err(ReadingError::InvalidSelection("segment_scope_cross_phase"));
                }
                Some(_) => {}
                None => selected_phase = Some(segment.phase),
            }
        }
        match selected_phase {
            Some(existing) if existing != phase => Err(ReadingError::SegmentPhaseMismatch),
            _ => Ok(()),
        }
    }

    /// 单条投影：身份只取本发布身份，数值只取 canonical 归约结果。
    fn projection_for(
        &self,
        prefix: BatchKey,
        object: ProjectionObject,
        selection: SelectionIdentity,
        metric: &DerivedMetric,
    ) -> ReadingProjection {
        let window = match &selection {
            SelectionIdentity::WindowAllFacts { window } => Some(*window),
            SelectionIdentity::SelectedSegmentSamples { .. } => None,
        };
        let hp_context = window.and_then(|window| hp_window_context(metric, window));
        ReadingProjection {
            identity: ContentIdentity {
                object_id: object.object_id,
                object_revision_id: object.object_revision_id,
                family: metric.family,
                source_id: self.published.input().source_id().to_owned(),
                input_digest: self.published.identity().input_digest.clone(),
                context_input_digest: None,
                rules_version: self.published.identity().rules_version.clone(),
                revision_version: self.published.identity().revision_version.clone(),
                projection_rules_version: PROJECTION_RULES_VERSION.to_owned(),
                parameters_identity: self.published.identity().parameters_identity.clone(),
                selection,
                phase: metric.phase,
                definition: Some(object.definition),
                computed_at: prefix,
                available_at: prefix,
            },
            title_key: object.title_key,
            metric: metric.clone(),
            hp_window_context: hp_context,
            facts_count: metric.facts.len() as u64,
            samples_count: metric.samples.len() as u64,
            support: metric.support.clone(),
        }
    }
}

/// 窗口投影的保守工作常数：前缀过滤、两阶段、九族与逐阶段覆盖／诊断。
const WINDOW_WORK_PER_SAMPLE: usize = 32;
/// 事实读取的保守工作常数：输入规模统计与前缀过滤。
const WINDOW_FACT_WORK: usize = 2;
/// 每个所选段的视图查找常数。
const SEGMENT_VIEW_WORK: usize = 16;
/// 每个所选核心样本的规范化／查找常数。
const SEGMENT_NORMALIZE_WORK: usize = 2;

/// 选择身份字符串的字节上界；用于克隆前门禁。
fn selection_bytes(selection: &SelectionIdentity) -> usize {
    match selection {
        SelectionIdentity::WindowAllFacts { .. } => 16,
        SelectionIdentity::SelectedSegmentSamples {
            segment_ids,
            selection_id,
        } => {
            let mut bytes = 16usize;
            for id in segment_ids {
                bytes = bytes.saturating_add(id.len());
            }
            bytes.saturating_add(selection_id.len())
        }
    }
}

/// 单条投影的身份字符串字节（含标题键）；用于返回前复核。
fn projection_identity_bytes(projection: &ReadingProjection) -> usize {
    let identity = &projection.identity;
    let mut bytes = 0usize;
    for len in [
        identity.object_id.len(),
        identity.object_revision_id.len(),
        projection.title_key.as_deref().map_or(0, str::len),
        identity.source_id.len(),
        identity.input_digest.len(),
        identity.context_input_digest.as_deref().map_or(0, str::len),
        identity.rules_version.len(),
        identity.revision_version.len(),
        identity.projection_rules_version.len(),
        identity.parameters_identity.as_deref().map_or(0, str::len),
        identity.definition.as_ref().map_or(0, |definition| {
            definition.logic_id.len() + definition.def_id.len()
        }),
        selection_bytes(&identity.selection),
    ] {
        bytes = bytes.saturating_add(len);
    }
    bytes
}

/// 段标识规范化：去重后按字典序，保证同一选择得到同一身份。
fn canonical_segment_ids(ids: &[String]) -> Vec<String> {
    ids.iter()
        .cloned()
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

fn map_segment_error(error: SegmentError) -> ReadingError {
    match error {
        SegmentError::EmptySelection => ReadingError::InvalidArgument("empty_segment_ids"),
        SegmentError::UnknownSegment(id) => ReadingError::SelectionNotAvailable {
            scope: "segment",
            detail: id,
        },
        SegmentError::PhaseMismatch => ReadingError::SegmentPhaseMismatch,
        SegmentError::SelectionBudgetExceeded => ReadingError::SegmentSelectionBudget,
        SegmentError::SourceMismatch => ReadingError::SourceMismatch,
        other => ReadingError::Published(PublishedQueryError::Segment(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::derive::{
        HpAnchor, HpBoundary, MetricStatus, MetricUnit, SampleStatus, SupportKind,
    };

    fn key(t_s: f64, record_index: u64) -> BatchKey {
        BatchKey::new(t_s, record_index).expect("合法批次键")
    }

    fn anchor(t_s: f64, value: f64, age_s: Option<f64>) -> HpAnchor {
        HpAnchor {
            fact: format!("fact:{t_s}"),
            at: key(t_s, t_s as u64),
            value,
            age_s,
        }
    }

    fn hp_metric(
        window: Window,
        anchors: Vec<HpAnchor>,
        boundary: Option<HpBoundary>,
    ) -> DerivedMetric {
        DerivedMetric {
            id: "metric:test".into(),
            family: MetricFamily::HpReadings,
            unit: MetricUnit::Health,
            scope: MetricScope::Window(window),
            phase: Phase::Battle,
            value: None,
            status: MetricStatus::Known,
            samples: Vec::new(),
            facts: Vec::new(),
            support: Vec::new(),
            unknown: Vec::new(),
            endpoint: None,
            anchors,
            boundary,
        }
    }

    #[test]
    fn reading_phase_defaults_to_both_and_filters() {
        assert_eq!(ReadingPhase::default(), ReadingPhase::Both);
        assert!(ReadingPhase::Both.includes(Phase::Battle));
        assert!(ReadingPhase::Both.includes(Phase::Tail));
        assert!(ReadingPhase::Battle.includes(Phase::Battle));
        assert!(!ReadingPhase::Battle.includes(Phase::Tail));
        assert!(ReadingPhase::Tail.includes(Phase::Tail));
        assert!(!ReadingPhase::Tail.includes(Phase::Battle));
        assert_eq!(ReadingPhase::Both.single(), None);
        assert_eq!(ReadingPhase::Battle.single(), Some(Phase::Battle));
        assert_eq!(ReadingPhase::Tail.single(), Some(Phase::Tail));
    }

    #[test]
    fn whole_published_requires_coverage() {
        let covered = key(6.0, 12);
        assert_eq!(
            resolve_prefix(ReadingAsOf::WholePublished, Some(covered), 120.0).expect("覆盖"),
            covered
        );
        assert!(matches!(
            resolve_prefix(ReadingAsOf::WholePublished, None, 120.0),
            Err(ReadingError::NoCoverage)
        ));
    }

    #[test]
    fn batch_prefix_is_not_clamped() {
        let covered = key(6.0, 12);
        let requested = key(6.0, 12);
        assert_eq!(
            resolve_prefix(ReadingAsOf::Batch(requested), Some(covered), 120.0).expect("等界"),
            requested
        );
        let over = key(6.0, 13);
        assert!(matches!(
            resolve_prefix(ReadingAsOf::Batch(over), Some(covered), 120.0),
            Err(ReadingError::OutsidePublishedPrefix {
                requested,
                covered: Some(_)
            }) if requested == over
        ));
        assert!(matches!(
            resolve_prefix(ReadingAsOf::Batch(requested), None, 120.0),
            Err(ReadingError::NoCoverage)
        ));
    }

    #[test]
    fn batch_negative_prefix_is_rejected() {
        let covered = key(6.0, 12);
        let negative = key(-1.0, 1);
        assert!(matches!(
            resolve_prefix(ReadingAsOf::Batch(negative), Some(covered), 120.0),
            Err(ReadingError::InvalidArgument("batch_prefix_t_s"))
        ));
    }

    #[test]
    fn snapshot_rejects_invalid_then_clamps() {
        let covered = key(6.0, 12);
        for t_s in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(
                matches!(
                    resolve_prefix(ReadingAsOf::SnapshotAt { t_s }, Some(covered), 120.0),
                    Err(ReadingError::InvalidArgument("snapshot_t_s"))
                ),
                "t_s={t_s} 必须拒绝"
            );
        }
        let within = resolve_prefix(ReadingAsOf::SnapshotAt { t_s: 5.0 }, Some(covered), 120.0)
            .expect("合法秒");
        assert_eq!(within.t_s(), 5.0);
        assert_eq!(within.record_index(), MAX_RECORD_INDEX);
        let clamped = resolve_prefix(ReadingAsOf::SnapshotAt { t_s: 500.0 }, Some(covered), 120.0)
            .expect_err("clamp 后仍越过发布覆盖点");
        assert!(matches!(
            clamped,
            ReadingError::OutsidePublishedPrefix { .. }
        ));
        // clamp 的上界由 recorded_end 决定：覆盖点足够晚时直接取 recorded_end。
        let end = resolve_prefix(
            ReadingAsOf::SnapshotAt { t_s: 500.0 },
            Some(key(600.0, 1)),
            120.0,
        )
        .expect("clamp 到记录终点");
        assert_eq!(end.t_s(), 120.0);
    }

    #[test]
    fn hp_window_context_matches_synthetic_fixture() {
        let window = Window::new(10.0, 20.0).expect("窗口");
        let previous = anchor(8.0, 100.0, Some(10.0));
        let current = anchor(18.0, 90.0, Some(0.0));
        let boundary = HpBoundary {
            change: -10.0,
            previous: previous.clone(),
            current: current.clone(),
        };
        let metric = hp_metric(window, vec![previous, current], Some(boundary));
        let context = hp_window_context(&metric, window).expect("HP 窗口上下文");
        assert_eq!(context.before_window_age_s, Some(2.0));
        assert_eq!(context.age_reference_t_s, 18.0);
    }

    #[test]
    fn hp_window_context_without_previous_is_none() {
        let window = Window::new(10.0, 20.0).expect("窗口");
        let current = anchor(18.0, 90.0, Some(0.0));
        let metric = hp_metric(window, vec![current], None);
        let context = hp_window_context(&metric, window).expect("HP 窗口上下文");
        assert_eq!(context.before_window_age_s, None);
        assert_eq!(context.age_reference_t_s, 18.0);
    }

    #[test]
    fn hp_window_context_without_current_uses_window_end() {
        let window = Window::new(10.0, 20.0).expect("窗口");
        let previous = anchor(8.0, 100.0, Some(12.0));
        let metric = hp_metric(window, vec![previous], None);
        let context = hp_window_context(&metric, window).expect("HP 窗口上下文");
        assert_eq!(context.before_window_age_s, Some(2.0));
        assert_eq!(context.age_reference_t_s, 20.0);
    }

    #[test]
    fn hp_window_context_rejects_non_hp_and_prefix_scopes() {
        let window = Window::new(10.0, 20.0).expect("窗口");
        let mut metric = hp_metric(window, vec![anchor(18.0, 90.0, Some(0.0))], None);
        metric.family = MetricFamily::IncomingEvents;
        assert!(hp_window_context(&metric, window).is_none());
        let mut metric = hp_metric(window, vec![anchor(18.0, 90.0, Some(0.0))], None);
        metric.scope = MetricScope::WholeBattle;
        assert!(hp_window_context(&metric, window).is_none());
    }

    #[test]
    fn budget_product_rejects_overflow_as_budget_shortfall() {
        assert_eq!(check_product("work", 3, 4, 12).expect("恰好通过"), 12);
        assert!(matches!(
            check_product("work", 3, 5, 12),
            Err(ReadingError::BudgetExceeded {
                stage: "work",
                needed: 15,
                allowed: 12
            })
        ));
        assert!(matches!(
            check_product("work", usize::MAX, 2, usize::MAX),
            Err(ReadingError::BudgetExceeded {
                stage: "work",
                needed: usize::MAX,
                allowed: usize::MAX
            })
        ));
        assert!(matches!(
            check_sum("slots", usize::MAX, 1, usize::MAX),
            Err(ReadingError::BudgetExceeded { .. })
        ));
    }

    #[test]
    fn segment_ids_are_canonicalized() {
        let ids = vec!["s:b".to_owned(), "s:a".to_owned(), "s:b".to_owned()];
        assert_eq!(canonical_segment_ids(&ids), vec!["s:a", "s:b"]);
    }

    #[test]
    fn projection_families_match_core_order() {
        assert_eq!(PROJECTION_FAMILIES.len(), 9);
        let mut sorted = PROJECTION_FAMILIES;
        sorted.sort();
        let mut all = [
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
        all.sort();
        assert_eq!(sorted, all);
        // 结构位：支持区间与状态类型仍可构造，防止上游形状漂移。
        let point = SupportInterval {
            start: Some(key(0.0, 0)),
            end: Some(key(0.0, 0)),
            kind: SupportKind::Point,
        };
        assert_eq!(point.kind, SupportKind::Point);
        let _ = SampleStatus::Known;
    }
}
