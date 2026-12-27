//! D28 TP15.2：把已签收的 `derive` 输出组织为中性候选与有界段。
//!
//! 本模块不是 `wbr.analysis/v2` wire 合同：类型只供核心内部、报告与测试使用。
//! 纪律：
//! - 只接受 [`VerifiedInput`] 与由同一事实内容生成的 [`Derivation`]；事实内容摘要
//!   不一致直接拒绝，不能只凭 `source_id` 混搭。
//! - 核心事实只取该样本的当前通知事实；区间样本的前一端点只作支持事实，不参与身份、
//!   锚点、去重或共享判定。
//! - 未知／冲突／跨阶段样本进入明确的中性单例，不隐藏、不参与时间连接、不冒充 Known。
//! - 无参数只做结构去重与关联；显式参数才做同主体／阶段／主题、整簇端点跨度有界的合并。
//! - 任何前缀视图、覆盖、限制与结果边界只使用最后完整提交批次；预算中断整批回滚。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::Channel;
use super::derive::{
    BatchKey, ChannelCoverage, DamageDirection, Derivation, DerivationError, DerivedMetric,
    MetricFamily, MetricSample, MetricSpec, Phase, PrefixView, SampleKind, SampleStatus,
    SupportInterval, UnknownReason, VerifiedInput, Window, merge_supports, metric_from_samples,
};

/// 参数身份版本；不进入 `wbr.analysis` wire。
pub const MERGE_PARAMETERS_VERSION: &str = "wbr.analysis.merge.1";

// ---------------------------------------------------------------------------
// 参数
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParameterError {
    #[error("合并参数必须是有限值")]
    NonFinite,
    #[error("gap_s 不能为负")]
    NegativeGap,
    #[error("span_s 必须为正")]
    NonPositiveSpan,
    #[error("gap_s 不能大于 span_s")]
    GapGreaterThanSpan,
}

/// 显式时间合并参数。没有默认值；`None` 表示只做结构去重。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MergeParameters {
    gap_s: f64,
    span_s: f64,
}

impl MergeParameters {
    pub fn new(gap_s: f64, span_s: f64) -> Result<Self, ParameterError> {
        if !gap_s.is_finite() || !span_s.is_finite() {
            return Err(ParameterError::NonFinite);
        }
        if gap_s < 0.0 {
            return Err(ParameterError::NegativeGap);
        }
        if span_s <= 0.0 {
            return Err(ParameterError::NonPositiveSpan);
        }
        if gap_s > span_s {
            return Err(ParameterError::GapGreaterThanSpan);
        }
        Ok(Self {
            gap_s: normalize_zero(gap_s),
            span_s: normalize_zero(span_s),
        })
    }

    pub fn gap_s(self) -> f64 {
        self.gap_s
    }

    pub fn span_s(self) -> f64 {
        self.span_s
    }

    pub fn validate(&self) -> Result<(), ParameterError> {
        Self::new(self.gap_s, self.span_s).map(|_| ())
    }

    /// 定长十六进制位模式；`-0.0` 已在构造时规范化为 `+0.0`。
    pub fn identity(self) -> String {
        format!(
            "merge1:gap={:016x};span={:016x}",
            self.gap_s.to_bits(),
            self.span_s.to_bits()
        )
    }
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

// ---------------------------------------------------------------------------
// 预算
// ---------------------------------------------------------------------------

/// 组织预算。默认值是工程提案，不是产品承诺。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentBudget {
    pub max_candidates: usize,
    pub max_segments: usize,
    pub max_relations: usize,
    pub max_support_intervals: usize,
    pub max_referenced_facts: usize,
    pub max_reference_slots: usize,
    pub max_build_checks_per_batch: usize,
    pub max_context_checks: usize,
    pub max_relation_checks: usize,
    pub max_selection_samples: usize,
}

impl Default for SegmentBudget {
    fn default() -> Self {
        Self {
            max_candidates: 65_536,
            max_segments: 65_536,
            max_relations: 65_536,
            max_support_intervals: 262_144,
            max_referenced_facts: 200_000,
            max_reference_slots: 1_000_000,
            max_build_checks_per_batch: 1_000_000,
            max_context_checks: 1_000_000,
            max_relation_checks: 1_000_000,
            max_selection_samples: 65_536,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SegmentBudgetUsage {
    pub examined_samples: usize,
    pub batches: usize,
    pub candidates: usize,
    pub segments: usize,
    pub relations: usize,
    pub support_intervals: usize,
    pub referenced_facts: usize,
    pub reference_slots: usize,
    pub build_checks: usize,
    pub context_checks: usize,
    pub relation_checks: usize,
}

// ---------------------------------------------------------------------------
// 中性主题与限制
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTheme {
    RecordedDamageIncoming,
    RecordedDamageOutgoing,
    RecordedDamageAmbiguous,
    CumulativeEnemy,
    CumulativeSpot,
    CumulativeAgro,
    Regeneration,
    HpReadout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitationCode {
    PartialCoverage,
    NewWeaponFirstValue,
    ResetGap,
    OpenTail,
    HpReadoutOnly,
    NoAttribution,
    MissingChannel,
    UnknownSupport,
    CrossesStage,
    AmbiguousDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportanceState {
    Unevaluated,
}

// ---------------------------------------------------------------------------
// 输出结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Anchor {
    pub at: BatchKey,
    pub fact: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Candidate {
    pub id: String,
    pub themes: Vec<EvidenceTheme>,
    pub phase: Phase,
    pub subject: String,
    pub anchor: Anchor,
    pub core_samples: Vec<String>,
    pub core_facts: Vec<String>,
    /// 核心样本全部 facts（区间样本含前一端点），用于回查与汇总选择；不进入身份。
    pub support_facts: Vec<String>,
    /// 汇总选择所用事实集合；本批与 `support_facts` 相同。
    pub recompute_facts: Vec<String>,
    pub context_samples: Vec<String>,
    pub context_facts: Vec<String>,
    pub support: Vec<SupportInterval>,
    pub targets: Vec<String>,
    pub sources: Vec<String>,
    pub status: SampleStatus,
    pub limitations: Vec<LimitationCode>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Segment {
    pub id: String,
    pub themes: Vec<EvidenceTheme>,
    pub phase: Phase,
    pub subject: String,
    pub anchor: Anchor,
    pub core_samples: Vec<String>,
    pub core_facts: Vec<String>,
    pub support_facts: Vec<String>,
    pub recompute_facts: Vec<String>,
    pub context_samples: Vec<String>,
    pub context_facts: Vec<String>,
    pub support: Vec<SupportInterval>,
    pub targets: Vec<String>,
    pub sources: Vec<String>,
    pub status: SampleStatus,
    pub limitations: Vec<LimitationCode>,
    pub importance: ImportanceState,
    pub merged_from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CandidateRelation {
    pub left: String,
    pub right: String,
    pub shared_samples: Vec<String>,
    pub shared_facts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentDiagnosticCode {
    BudgetTruncated,
    UnknownOrganized,
    SpanExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SegmentDiagnostic {
    pub code: SegmentDiagnosticCode,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactResolution {
    Found(String),
    Ambiguous(Vec<String>),
    NotFound,
}

#[derive(Debug, thiserror::Error)]
pub enum SegmentError {
    #[error("派生与输入不是同一事实内容")]
    SourceMismatch,
    #[error("缺少本舰主体")]
    UndefinedSubject,
    #[error("事实不存在：{0}")]
    UnknownFact(String),
    #[error("事实重复：{0}")]
    DuplicateFact(String),
    #[error("样本重复：{0}")]
    DuplicateSample(String),
    #[error("核心事实冲突：{0}")]
    CoreFactCollision(String),
    #[error("ID 碰撞：{0}")]
    IdCollision(String),
    #[error("段不存在：{0}")]
    UnknownSegment(String),
    #[error("所选段跨阶段")]
    PhaseMismatch,
    #[error("汇总选择为空")]
    EmptySelection,
    #[error("汇总选择超过预算")]
    SelectionBudgetExceeded,
    #[error("组织扫描超过工作预算")]
    WorkBudgetExceeded,
    #[error("没有可用的完整前缀")]
    NoVisiblePrefix,
    #[error(transparent)]
    Parameter(#[from] ParameterError),
    #[error(transparent)]
    Derivation(#[from] DerivationError),
}

// ---------------------------------------------------------------------------
// 组织结果
// ---------------------------------------------------------------------------

/// 候选与段的只读组织结果。字段私有，仅经 getter 读取。
#[derive(Debug)]
pub struct SegmentSet {
    source_id: String,
    input_digest: String,
    rules_version: &'static str,
    parameters: Option<MergeParameters>,
    parameters_identity: Option<String>,
    requested_prefix: BatchKey,
    effective_prefix: Option<BatchKey>,
    available_at: Option<BatchKey>,
    result_boundary: Option<Anchor>,
    candidates: Vec<Candidate>,
    segments: Vec<Segment>,
    relations: Vec<CandidateRelation>,
    diagnostics: Vec<SegmentDiagnostic>,
    budget: SegmentBudgetUsage,
    truncated_at: Option<BatchKey>,
    selection_limit: usize,
    fact_index: BTreeMap<String, Vec<String>>,
}

impl SegmentSet {
    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn rules_version(&self) -> &'static str {
        self.rules_version
    }

    pub fn parameters(&self) -> Option<MergeParameters> {
        self.parameters
    }

    pub fn parameters_identity(&self) -> Option<&str> {
        self.parameters_identity.as_deref()
    }

    pub fn requested_prefix(&self) -> BatchKey {
        self.requested_prefix
    }

    /// 最后完整提交批次；所有覆盖、限制、结果边界只以它为准。
    pub fn effective_prefix(&self) -> Option<BatchKey> {
        self.effective_prefix
    }

    pub fn available_at(&self) -> Option<BatchKey> {
        self.available_at
    }

    pub fn result_boundary(&self) -> Option<&Anchor> {
        self.result_boundary.as_ref()
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn relations(&self) -> &[CandidateRelation] {
        &self.relations
    }

    pub fn diagnostics(&self) -> &[SegmentDiagnostic] {
        &self.diagnostics
    }

    pub fn budget(&self) -> SegmentBudgetUsage {
        self.budget
    }

    pub fn truncated_at(&self) -> Option<BatchKey> {
        self.truncated_at
    }

    pub fn segment(&self, id: &str) -> Option<&Segment> {
        self.segments.iter().find(|segment| segment.id == id)
    }

    /// 当前前缀快照的核心事实定位；不实现修订历史或 `NotVisible`。
    pub fn resolve_fact(&self, fact_id: &str) -> FactResolution {
        match self.fact_index.get(fact_id) {
            Some(ids) if ids.len() == 1 => FactResolution::Found(ids[0].clone()),
            Some(ids) => FactResolution::Ambiguous(ids.clone()),
            None => FactResolution::NotFound,
        }
    }

    pub(crate) fn input_digest(&self) -> &str {
        &self.input_digest
    }

    pub(crate) fn selection_limit(&self) -> usize {
        self.selection_limit
    }
}

// ---------------------------------------------------------------------------
// 组织入口
// ---------------------------------------------------------------------------

/// 组织过程的可恢复构建器。
///
/// `organize` 是它的公开对照 oracle；修订日志逐批推进同一构建器并记录差异，
/// 不另写一套组织语义。类型只在 crate 内可见。
pub(crate) struct SegmentBuilder<'a> {
    input: &'a VerifiedInput,
    derivation: &'a Derivation,
    requested_prefix: BatchKey,
    parameters: Option<MergeParameters>,
    budget: &'a SegmentBudget,
    subject: &'a str,
    fact_batches: HashMap<String, BatchKey>,
    batches: Vec<(BatchKey, Vec<&'a MetricSample>)>,
    next: usize,
    state: OrganizerState,
    last_committed: Option<BatchKey>,
    budget_truncated: Option<BatchKey>,
    inherited_truncation: Option<BatchKey>,
    done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuilderStep {
    Committed(BatchKey),
    Truncated(BatchKey),
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct BuilderMeta {
    pub examined_samples: usize,
    pub batches: usize,
    pub build_checks: usize,
    pub context_checks: usize,
    pub relation_checks: usize,
    pub span_exceeded: u64,
}

impl<'a> SegmentBuilder<'a> {
    pub(crate) fn new(
        input: &'a VerifiedInput,
        derivation: &'a Derivation,
        requested_prefix: BatchKey,
        parameters: Option<&MergeParameters>,
        budget: &'a SegmentBudget,
    ) -> Result<Self, SegmentError> {
        validate_binding(input, derivation)?;
        let subject = input.self_object_id();
        if subject.is_empty() {
            return Err(SegmentError::UndefinedSubject);
        }
        let fact_batches = build_fact_batches(input)?;
        let inherited_truncation = derivation.truncated_at();
        let mut samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| sample.available_at <= requested_prefix)
            .filter(|sample| {
                inherited_truncation.is_none_or(|truncated| sample.available_at < truncated)
            })
            .collect();
        samples.sort_by(|left, right| {
            left.available_at
                .cmp(&right.available_at)
                .then(left.id.cmp(&right.id))
        });
        let mut sample_seen: BTreeSet<String> = BTreeSet::new();
        for sample in &samples {
            if !sample_seen.insert(sample.id.clone()) {
                return Err(SegmentError::DuplicateSample(sample.id.clone()));
            }
            for fact in &sample.facts {
                if !fact_batches.contains_key(fact) {
                    return Err(SegmentError::UnknownFact(fact.clone()));
                }
            }
        }
        let mut grouped: BTreeMap<BatchKey, Vec<&MetricSample>> = BTreeMap::new();
        for sample in &samples {
            grouped
                .entry(sample.available_at)
                .or_default()
                .push(*sample);
        }
        Ok(Self {
            input,
            derivation,
            requested_prefix,
            parameters: parameters.copied(),
            budget,
            subject,
            fact_batches,
            batches: grouped.into_iter().collect(),
            next: 0,
            state: OrganizerState::default(),
            last_committed: None,
            budget_truncated: None,
            inherited_truncation,
            done: false,
        })
    }

    /// 下一个尚未处理的完整通知批次；用于日志中断时标记首个未覆盖批次。
    pub(crate) fn next_batch(&self) -> Option<BatchKey> {
        self.batches.get(self.next).map(|(batch, _)| *batch)
    }

    pub(crate) fn step(&mut self) -> Result<BuilderStep, SegmentError> {
        if self.done {
            return Ok(BuilderStep::Finished);
        }
        let Some((batch, batch_samples)) = self
            .batches
            .get(self.next)
            .map(|(batch, samples)| (*batch, samples.clone()))
        else {
            self.done = true;
            return Ok(BuilderStep::Finished);
        };
        let snapshot = self.state.clone();
        let mut batch_ok = true;
        let mut new_candidates: Vec<String> = Vec::new();
        match ingest_batch(
            &mut self.state,
            &batch_samples,
            self.subject,
            self.input.source_id(),
            &self.fact_batches,
            self.budget,
            &mut new_candidates,
        ) {
            Ok(()) => {}
            Err(SegmentError::SelectionBudgetExceeded | SegmentError::WorkBudgetExceeded) => {
                // 引用或扫描超限：整批回滚并以该批次作为首个未完成批次。
                batch_ok = false;
            }
            Err(error) => return Err(error),
        }
        if batch_ok {
            let mut batch_work = 0usize;
            match build_segments(
                &self.state.candidates,
                self.parameters,
                self.input.source_id(),
                self.subject,
                self.budget,
                &mut batch_work,
            ) {
                Ok((segments, span_exceeded)) => {
                    let mut candidate = self.state.clone();
                    candidate.span_exceeded = span_exceeded;
                    candidate.build_checks = self.state.build_checks.saturating_add(batch_work);
                    if let Err(SegmentError::IdCollision(id)) =
                        check_unique_ids(&candidate.candidates, &segments)
                    {
                        return Err(SegmentError::IdCollision(id));
                    }
                    if budget_exceeded(&candidate, &segments, self.budget) {
                        batch_ok = false;
                    } else {
                        self.state = candidate;
                        self.state.segments = segments;
                        self.state.batches += 1;
                        self.state.examined_samples += batch_samples.len();
                        self.last_committed = Some(batch);
                    }
                }
                Err(SegmentError::WorkBudgetExceeded) => {
                    batch_ok = false;
                }
                Err(error) => return Err(error),
            }
        }
        self.next += 1;
        if !batch_ok {
            self.state = snapshot;
            self.budget_truncated = Some(batch);
            self.done = true;
            return Ok(BuilderStep::Truncated(batch));
        }
        Ok(BuilderStep::Committed(batch))
    }

    pub(crate) fn candidates(&self) -> &[Candidate] {
        &self.state.candidates
    }

    pub(crate) fn segments(&self) -> &[Segment] {
        &self.state.segments
    }

    pub(crate) fn relations(&self) -> &[CandidateRelation] {
        &self.state.relations
    }

    pub(crate) fn meta(&self) -> BuilderMeta {
        BuilderMeta {
            examined_samples: self.state.examined_samples,
            batches: self.state.batches,
            build_checks: self.state.build_checks,
            context_checks: self.state.context_checks,
            relation_checks: self.state.relation_checks,
            span_exceeded: self.state.span_exceeded,
        }
    }

    pub(crate) fn finish(self) -> Result<SegmentSet, SegmentError> {
        finish(
            self.input,
            self.derivation,
            self.requested_prefix,
            self.parameters,
            self.budget,
            self.last_committed,
            self.budget_truncated,
            self.inherited_truncation,
            self.state,
        )
    }
}

pub fn organize(
    input: &VerifiedInput,
    derivation: &Derivation,
    prefix: BatchKey,
    parameters: Option<&MergeParameters>,
    budget: &SegmentBudget,
) -> Result<SegmentSet, SegmentError> {
    let mut builder = SegmentBuilder::new(input, derivation, prefix, parameters, budget)?;
    while let BuilderStep::Committed(_) = builder.step()? {}
    builder.finish()
}

fn ingest_batch(
    state: &mut OrganizerState,
    batch_samples: &[&MetricSample],
    subject: &str,
    source_id: &str,
    fact_batches: &HashMap<String, BatchKey>,
    budget: &SegmentBudget,
    new_candidates: &mut Vec<String>,
) -> Result<(), SegmentError> {
    let mut buckets: BTreeMap<(u8, u8), Vec<&MetricSample>> = BTreeMap::new();
    let mut unknown: Vec<&MetricSample> = Vec::new();
    let mut hp_known: Vec<&MetricSample> = Vec::new();
    for sample in batch_samples {
        match sample.status {
            SampleStatus::Known => match &sample.kind {
                SampleKind::DamageReceived { direction, .. } => {
                    let tag = match direction {
                        DamageDirection::Incoming => (0, 0),
                        DamageDirection::Outgoing => (0, 1),
                        DamageDirection::Ambiguous => continue,
                    };
                    buckets.entry(tag).or_default().push(*sample);
                }
                SampleKind::CumulativeDelta { category, .. } => {
                    buckets
                        .entry((1, category_rank(*category)))
                        .or_default()
                        .push(*sample);
                }
                SampleKind::RegenerationDelta => {
                    if sample.value.is_some_and(|value| value > 0.0) {
                        buckets.entry((2, 0)).or_default().push(*sample);
                    }
                }
                SampleKind::HpChange { .. } => {
                    if sample.observed.is_some_and(|value| value != 0.0) {
                        hp_known.push(*sample);
                    }
                }
                SampleKind::RegenerationPoolRead
                | SampleKind::MaxHpRead
                | SampleKind::ResultBoundary => {}
            },
            SampleStatus::Unknown(_) | SampleStatus::Conflict(_) => {
                if theme_for_sample(sample).is_some() {
                    unknown.push(*sample);
                }
            }
        }
    }
    for ((tag, category), samples) in buckets {
        let theme = match tag {
            0 if category == 0 => EvidenceTheme::RecordedDamageIncoming,
            0 => EvidenceTheme::RecordedDamageOutgoing,
            1 => match category {
                0 => EvidenceTheme::CumulativeEnemy,
                1 => EvidenceTheme::CumulativeSpot,
                _ => EvidenceTheme::CumulativeAgro,
            },
            2 => EvidenceTheme::Regeneration,
            _ => continue,
        };
        let candidate = make_candidate(
            subject,
            source_id,
            &samples,
            theme,
            SampleStatus::Known,
            fact_batches,
        )?;
        let candidate_id = candidate.id.clone();
        if insert_candidate(state, candidate)? {
            new_candidates.push(candidate_id);
        }
    }
    for sample in unknown {
        let Some(theme) = theme_for_sample(sample) else {
            continue;
        };
        let candidate = make_candidate(
            subject,
            source_id,
            &[sample],
            theme,
            sample.status,
            fact_batches,
        )?;
        let candidate_id = candidate.id.clone();
        if insert_candidate(state, candidate)? {
            new_candidates.push(candidate_id);
        }
    }
    // HP 变化：与已知非 HP 候选支持相交时只作上下文；否则单独成 HP-only 候选。
    let mut hp_only: Vec<&MetricSample> = Vec::new();
    for sample in hp_known {
        let mut matched = false;
        for index in 0..state.candidates.len() {
            state.context_checks = state.context_checks.saturating_add(1);
            if state.context_checks > budget.max_context_checks {
                return Err(SegmentError::WorkBudgetExceeded);
            }
            let candidate = &state.candidates[index];
            if candidate.status != SampleStatus::Known
                || candidate.phase != sample.phase
                || candidate.themes.contains(&EvidenceTheme::HpReadout)
            {
                continue;
            }
            if !supports_intersect(&candidate.support, &sample.support) {
                continue;
            }
            let context = HpContext {
                sample_id: sample.id.clone(),
                facts: sample.facts.clone(),
                support: sample.support,
                phase: sample.phase,
            };
            push_hp_context(&mut state.candidates[index], &context);
            matched = true;
        }
        if !matched {
            hp_only.push(sample);
        }
        state.hp_arrived.push(HpContext {
            sample_id: sample.id.clone(),
            facts: sample.facts.clone(),
            support: sample.support,
            phase: sample.phase,
        });
    }
    if !hp_only.is_empty() {
        let candidate = make_candidate(
            subject,
            source_id,
            &hp_only,
            EvidenceTheme::HpReadout,
            SampleStatus::Known,
            fact_batches,
        )?;
        let candidate_id = candidate.id.clone();
        if insert_candidate(state, candidate)? {
            new_candidates.push(candidate_id);
        }
    }
    // 已到达的 HP 上下文可补挂后续到达的候选；只使用已到达样本，不改核心身份。
    attach_arrived_contexts(state, new_candidates, budget)?;
    add_relations(state, new_candidates, budget)?;
    Ok(())
}

fn push_hp_context(candidate: &mut Candidate, context: &HpContext) {
    if candidate.context_samples.contains(&context.sample_id) {
        return;
    }
    candidate.context_samples.push(context.sample_id.clone());
    candidate
        .context_facts
        .extend(context.facts.iter().cloned());
    sort_dedup(&mut candidate.context_samples);
    sort_dedup(&mut candidate.context_facts);
}

/// 后续批次的新候选可获之前已到达的 HP 上下文；未来 HP 不会提前挂载。
fn attach_arrived_contexts(
    state: &mut OrganizerState,
    new_candidates: &[String],
    budget: &SegmentBudget,
) -> Result<(), SegmentError> {
    let contexts = state.hp_arrived.clone();
    if contexts.is_empty() {
        return Ok(());
    }
    for id in new_candidates {
        let Some(index) = state.candidate_index.get(id).copied() else {
            continue;
        };
        {
            let candidate = &state.candidates[index];
            if candidate.status != SampleStatus::Known
                || candidate.themes.contains(&EvidenceTheme::HpReadout)
            {
                continue;
            }
        }
        for context in &contexts {
            state.context_checks = state.context_checks.saturating_add(1);
            if state.context_checks > budget.max_context_checks {
                return Err(SegmentError::WorkBudgetExceeded);
            }
            let candidate = &state.candidates[index];
            if candidate.phase != context.phase
                || !supports_intersect(&candidate.support, &context.support)
            {
                continue;
            }
            push_hp_context(&mut state.candidates[index], context);
        }
    }
    Ok(())
}

fn add_relations(
    state: &mut OrganizerState,
    new_candidates: &[String],
    budget: &SegmentBudget,
) -> Result<(), SegmentError> {
    for new_id in new_candidates {
        let Some(new_index) = state.candidate_index.get(new_id).copied() else {
            continue;
        };
        let (core_samples, core_facts) = {
            let candidate = &state.candidates[new_index];
            (candidate.core_samples.clone(), candidate.core_facts.clone())
        };
        for other in 0..state.candidates.len() {
            if other == new_index {
                continue;
            }
            state.relation_checks = state.relation_checks.saturating_add(1);
            if state.relation_checks > budget.max_relation_checks {
                return Err(SegmentError::WorkBudgetExceeded);
            }
            let other_candidate = &state.candidates[other];
            if other_candidate.core_samples == core_samples {
                continue;
            }
            let shared_facts: Vec<String> = other_candidate
                .core_facts
                .iter()
                .filter(|fact| core_facts.contains(fact))
                .cloned()
                .collect();
            if shared_facts.is_empty() {
                continue;
            }
            let shared_samples: Vec<String> = other_candidate
                .core_samples
                .iter()
                .filter(|sample| core_samples.contains(sample))
                .cloned()
                .collect();
            let left = new_id.clone();
            let right = other_candidate.id.clone();
            let pair = if left <= right {
                (left, right)
            } else {
                (right, left)
            };
            if state.relation_pairs.contains(&pair) {
                continue;
            }
            if state.relations.len() >= budget.max_relations {
                return Err(SegmentError::SelectionBudgetExceeded);
            }
            state.relation_pairs.insert(pair.clone());
            state.relations.push(CandidateRelation {
                left: pair.0,
                right: pair.1,
                shared_samples,
                shared_facts,
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 候选构造与去重
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct StructKey {
    subject: String,
    phase_rank: u8,
    core_samples: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct OrganizerState {
    candidates: Vec<Candidate>,
    segments: Vec<Segment>,
    relations: Vec<CandidateRelation>,
    struct_index: BTreeMap<StructKey, usize>,
    candidate_index: BTreeMap<String, usize>,
    relation_pairs: BTreeSet<(String, String)>,
    hp_arrived: Vec<HpContext>,
    context_checks: usize,
    relation_checks: usize,
    build_checks: usize,
    span_exceeded: u64,
    batches: usize,
    examined_samples: usize,
}

#[derive(Debug, Clone)]
struct HpContext {
    sample_id: String,
    facts: Vec<String>,
    support: SupportInterval,
    phase: Phase,
}

fn insert_candidate(
    state: &mut OrganizerState,
    candidate: Candidate,
) -> Result<bool, SegmentError> {
    let key = StructKey {
        subject: candidate.subject.clone(),
        phase_rank: phase_rank(candidate.phase),
        core_samples: candidate.core_samples.clone(),
    };
    if let Some(index) = state.struct_index.get(&key).copied() {
        let existing = &mut state.candidates[index];
        if existing.core_facts != candidate.core_facts {
            return Err(SegmentError::CoreFactCollision(candidate.id));
        }
        union_themes(&mut existing.themes, &candidate.themes);
        union_support(&mut existing.support, &candidate.support);
        extend_sorted(&mut existing.support_facts, &candidate.support_facts);
        extend_sorted(&mut existing.recompute_facts, &candidate.recompute_facts);
        extend_sorted(&mut existing.context_samples, &candidate.context_samples);
        extend_sorted(&mut existing.context_facts, &candidate.context_facts);
        extend_sorted(&mut existing.targets, &candidate.targets);
        extend_sorted(&mut existing.sources, &candidate.sources);
        union_limitations(&mut existing.limitations, &candidate.limitations);
        return Ok(false);
    }
    let id = candidate.id.clone();
    if let Some(index) = state.candidate_index.get(&id).copied() {
        let existing = &state.candidates[index];
        if existing != &candidate {
            return Err(SegmentError::IdCollision(id));
        }
        return Ok(false);
    }
    let index = state.candidates.len();
    state.candidate_index.insert(id, index);
    state.struct_index.insert(key, index);
    state.candidates.push(candidate);
    Ok(true)
}

fn make_candidate(
    subject: &str,
    source_id: &str,
    samples: &[&MetricSample],
    theme: EvidenceTheme,
    status: SampleStatus,
    fact_batches: &HashMap<String, BatchKey>,
) -> Result<Candidate, SegmentError> {
    let Some(first) = samples.first() else {
        return Err(SegmentError::UnknownFact("empty candidate".into()));
    };
    let mut core_samples = Vec::new();
    let mut core_facts = Vec::new();
    let mut support_facts = Vec::new();
    let mut targets = Vec::new();
    let mut sources = Vec::new();
    let mut supports = Vec::new();
    for sample in samples {
        core_samples.push(sample.id.clone());
        core_facts.extend(core_facts_of(sample));
        support_facts.extend(sample.facts.iter().cloned());
        supports.push(sample.support);
        if let SampleKind::DamageReceived { actor, target, .. } = &sample.kind {
            if let Some(actor) = actor {
                sources.push(actor.clone());
            }
            if let Some(target) = target {
                targets.push(target.clone());
            }
        }
    }
    sort_dedup(&mut core_samples);
    sort_dedup(&mut core_facts);
    sort_dedup(&mut support_facts);
    sort_dedup(&mut targets);
    sort_dedup(&mut sources);
    let support = if status == SampleStatus::Known {
        merge_supports(supports)
    } else {
        vec![first.support]
    };
    let anchor = core_facts
        .iter()
        .filter_map(|fact| {
            fact_batches.get(fact).copied().map(|at| Anchor {
                at,
                fact: fact.clone(),
            })
        })
        .min()
        .ok_or_else(|| {
            SegmentError::UnknownFact(core_facts.first().cloned().unwrap_or_default())
        })?;
    let id = candidate_id(source_id, subject, first.phase, &core_samples, &core_facts);
    Ok(Candidate {
        id,
        themes: vec![theme],
        phase: first.phase,
        subject: subject.to_owned(),
        anchor,
        core_samples,
        core_facts,
        support_facts: support_facts.clone(),
        recompute_facts: support_facts,
        context_samples: Vec::new(),
        context_facts: Vec::new(),
        support,
        targets,
        sources,
        status,
        limitations: Vec::new(),
    })
}

/// 区间样本的第一个 fact 只是支持左端；核心事实取其余当前通知事实。
fn core_facts_of(sample: &MetricSample) -> Vec<String> {
    match sample.kind {
        SampleKind::CumulativeDelta { .. }
        | SampleKind::HpChange { .. }
        | SampleKind::RegenerationDelta => {
            if sample.facts.len() > 1 {
                sample.facts[1..].to_vec()
            } else {
                sample.facts.clone()
            }
        }
        _ => sample.facts.clone(),
    }
}

fn theme_for_sample(sample: &MetricSample) -> Option<EvidenceTheme> {
    match &sample.kind {
        SampleKind::DamageReceived { direction, .. } => Some(match direction {
            DamageDirection::Incoming => EvidenceTheme::RecordedDamageIncoming,
            DamageDirection::Outgoing => EvidenceTheme::RecordedDamageOutgoing,
            DamageDirection::Ambiguous => EvidenceTheme::RecordedDamageAmbiguous,
        }),
        SampleKind::CumulativeDelta { category, .. } => Some(match category {
            super::StatCategory::Enemy => EvidenceTheme::CumulativeEnemy,
            super::StatCategory::Spot => EvidenceTheme::CumulativeSpot,
            super::StatCategory::Agro => EvidenceTheme::CumulativeAgro,
        }),
        SampleKind::RegenerationDelta => Some(EvidenceTheme::Regeneration),
        SampleKind::HpChange { .. } => Some(EvidenceTheme::HpReadout),
        SampleKind::RegenerationPoolRead | SampleKind::MaxHpRead | SampleKind::ResultBoundary => {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 有界合并
// ---------------------------------------------------------------------------

fn build_segments(
    candidates: &[Candidate],
    parameters: Option<MergeParameters>,
    source_id: &str,
    subject: &str,
    budget: &SegmentBudget,
    work: &mut usize,
) -> Result<(Vec<Segment>, u64), SegmentError> {
    let mut order: Vec<&Candidate> = candidates.iter().collect();
    order.sort_by(|left, right| left.anchor.cmp(&right.anchor).then(left.id.cmp(&right.id)));
    let mut segments: Vec<Segment> = Vec::new();
    let mut span_exceeded = 0u64;
    for candidate in order {
        spend_build_work(work, budget)?;
        if candidate.status != SampleStatus::Known {
            segments.push(make_segment(candidate, parameters, source_id));
            continue;
        }
        let Some(params) = parameters else {
            segments.push(make_segment(candidate, parameters, source_id));
            continue;
        };
        let Some((start, end)) = closed_span(&candidate.support) else {
            segments.push(make_segment(candidate, Some(params), source_id));
            continue;
        };
        let span = end.t_s() - start.t_s();
        if !span.is_finite() || span > params.span_s() {
            span_exceeded = span_exceeded.saturating_add(1);
            segments.push(make_segment(candidate, Some(params), source_id));
            continue;
        }
        let mut compatible: Vec<usize> = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            spend_build_work(work, budget)?;
            if compatible_candidate(candidate, segment) && connects(candidate, segment, params) {
                compatible.push(index);
            }
        }
        match compatible.len() {
            0 => segments.push(make_segment(candidate, Some(params), source_id)),
            1 => {
                let index = compatible[0];
                append_candidate(
                    &mut segments[index],
                    candidate,
                    Some(params),
                    source_id,
                    subject,
                );
            }
            _ => {
                let spans: Vec<(BatchKey, BatchKey)> = compatible
                    .iter()
                    .filter_map(|index| closed_span(&segments[*index].support))
                    .chain(std::iter::once((start, end)))
                    .collect();
                if spans.len() == compatible.len() + 1
                    && cluster_fits(&spans, params.gap_s(), params.span_s(), budget, work)?
                {
                    let mut merged = make_segment(candidate, Some(params), source_id);
                    for index in &compatible {
                        union_segment_with_segment(
                            &mut merged,
                            &segments[*index],
                            Some(params),
                            source_id,
                            subject,
                        );
                    }
                    let mut indices = compatible.clone();
                    indices.sort_unstable();
                    for index in indices.into_iter().rev() {
                        segments.remove(index);
                    }
                    segments.push(merged);
                } else {
                    let nearest = compatible
                        .iter()
                        .copied()
                        .max_by(|left, right| {
                            let left_end = segments[*left]
                                .support
                                .iter()
                                .filter_map(|item| item.end)
                                .max();
                            let right_end = segments[*right]
                                .support
                                .iter()
                                .filter_map(|item| item.end)
                                .max();
                            match (left_end, right_end) {
                                (Some(left_end), Some(right_end)) => left_end
                                    .cmp(&right_end)
                                    .then(segments[*left].id.cmp(&segments[*right].id)),
                                _ => segments[*left].id.cmp(&segments[*right].id),
                            }
                        })
                        .unwrap_or(compatible[0]);
                    append_candidate(
                        &mut segments[nearest],
                        candidate,
                        Some(params),
                        source_id,
                        subject,
                    );
                }
            }
        }
    }
    Ok((segments, span_exceeded))
}

fn make_segment(
    candidate: &Candidate,
    parameters: Option<MergeParameters>,
    source_id: &str,
) -> Segment {
    Segment {
        id: segment_id(
            source_id,
            &candidate.subject,
            candidate.phase,
            &candidate.anchor,
            &candidate.themes,
            &candidate.core_samples,
            &candidate.core_facts,
            parameters,
        ),
        themes: candidate.themes.clone(),
        phase: candidate.phase,
        subject: candidate.subject.clone(),
        anchor: candidate.anchor.clone(),
        core_samples: candidate.core_samples.clone(),
        core_facts: candidate.core_facts.clone(),
        support_facts: candidate.support_facts.clone(),
        recompute_facts: candidate.recompute_facts.clone(),
        context_samples: candidate.context_samples.clone(),
        context_facts: candidate.context_facts.clone(),
        support: candidate.support.clone(),
        targets: candidate.targets.clone(),
        sources: candidate.sources.clone(),
        status: candidate.status,
        limitations: candidate.limitations.clone(),
        importance: ImportanceState::Unevaluated,
        merged_from: vec![candidate.id.clone()],
    }
}

fn append_candidate(
    segment: &mut Segment,
    candidate: &Candidate,
    parameters: Option<MergeParameters>,
    source_id: &str,
    subject: &str,
) {
    union_segment(segment, candidate, parameters, source_id, subject);
}

fn union_segment(
    segment: &mut Segment,
    candidate: &Candidate,
    parameters: Option<MergeParameters>,
    source_id: &str,
    subject: &str,
) {
    union_themes(&mut segment.themes, &candidate.themes);
    extend_sorted(&mut segment.core_samples, &candidate.core_samples);
    extend_sorted(&mut segment.core_facts, &candidate.core_facts);
    extend_sorted(&mut segment.support_facts, &candidate.support_facts);
    extend_sorted(&mut segment.recompute_facts, &candidate.recompute_facts);
    extend_sorted(&mut segment.context_samples, &candidate.context_samples);
    extend_sorted(&mut segment.context_facts, &candidate.context_facts);
    extend_sorted(&mut segment.targets, &candidate.targets);
    extend_sorted(&mut segment.sources, &candidate.sources);
    extend_sorted(
        &mut segment.merged_from,
        std::slice::from_ref(&candidate.id),
    );
    union_limitations(&mut segment.limitations, &candidate.limitations);
    union_support(&mut segment.support, &candidate.support);
    if candidate.anchor < segment.anchor {
        segment.anchor = candidate.anchor.clone();
    }
    segment.subject = subject.to_owned();
    segment.id = segment_id(
        source_id,
        subject,
        segment.phase,
        &segment.anchor,
        &segment.themes,
        &segment.core_samples,
        &segment.core_facts,
        parameters,
    );
}

fn union_segment_with_segment(
    segment: &mut Segment,
    other: &Segment,
    parameters: Option<MergeParameters>,
    source_id: &str,
    subject: &str,
) {
    union_themes(&mut segment.themes, &other.themes);
    extend_sorted(&mut segment.core_samples, &other.core_samples);
    extend_sorted(&mut segment.core_facts, &other.core_facts);
    extend_sorted(&mut segment.support_facts, &other.support_facts);
    extend_sorted(&mut segment.recompute_facts, &other.recompute_facts);
    extend_sorted(&mut segment.context_samples, &other.context_samples);
    extend_sorted(&mut segment.context_facts, &other.context_facts);
    extend_sorted(&mut segment.targets, &other.targets);
    extend_sorted(&mut segment.sources, &other.sources);
    extend_sorted(&mut segment.merged_from, &other.merged_from);
    union_limitations(&mut segment.limitations, &other.limitations);
    union_support(&mut segment.support, &other.support);
    if other.anchor < segment.anchor {
        segment.anchor = other.anchor.clone();
    }
    segment.subject = subject.to_owned();
    segment.id = segment_id(
        source_id,
        subject,
        segment.phase,
        &segment.anchor,
        &segment.themes,
        &segment.core_samples,
        &segment.core_facts,
        parameters,
    );
}

fn compatible_candidate(candidate: &Candidate, segment: &Segment) -> bool {
    candidate.status == SampleStatus::Known
        && segment.status == SampleStatus::Known
        && candidate.subject == segment.subject
        && candidate.phase == segment.phase
        && candidate.themes == segment.themes
}

fn connects(candidate: &Candidate, segment: &Segment, parameters: MergeParameters) -> bool {
    let (Some((candidate_start, candidate_end)), Some((segment_start, segment_end))) = (
        closed_span(&candidate.support),
        closed_span(&segment.support),
    ) else {
        return false;
    };
    let distance = candidate_start.t_s() - segment_end.t_s();
    if !distance.is_finite() || distance > parameters.gap_s() {
        return false;
    }
    if candidate_end < segment_start {
        return false;
    }
    let union_start = candidate_start.min(segment_start);
    let union_end = candidate_end.max(segment_end);
    let span = union_end.t_s() - union_start.t_s();
    span.is_finite() && span <= parameters.span_s()
}

fn spend_build_work(work: &mut usize, budget: &SegmentBudget) -> Result<(), SegmentError> {
    *work = work.saturating_add(1);
    if *work > budget.max_build_checks_per_batch {
        return Err(SegmentError::WorkBudgetExceeded);
    }
    Ok(())
}

fn cluster_fits(
    spans: &[(BatchKey, BatchKey)],
    gap_s: f64,
    span_s: f64,
    budget: &SegmentBudget,
    work: &mut usize,
) -> Result<bool, SegmentError> {
    for (index, left) in spans.iter().enumerate() {
        for right in spans.iter().skip(index + 1) {
            spend_build_work(work, budget)?;
            if !pair_within_gap(*left, *right, gap_s) {
                return Ok(false);
            }
        }
    }
    let start = spans.iter().map(|(start, _)| *start).min();
    let end = spans.iter().map(|(_, end)| *end).max();
    match (start, end) {
        (Some(start), Some(end)) => {
            let span = end.t_s() - start.t_s();
            Ok(span.is_finite() && span <= span_s)
        }
        _ => Ok(false),
    }
}

fn pair_within_gap(left: (BatchKey, BatchKey), right: (BatchKey, BatchKey), gap_s: f64) -> bool {
    let distance = if left.1 < right.0 {
        right.0.t_s() - left.1.t_s()
    } else if right.1 < left.0 {
        left.0.t_s() - right.1.t_s()
    } else {
        0.0
    };
    distance.is_finite() && distance <= gap_s
}

fn closed_span(support: &[SupportInterval]) -> Option<(BatchKey, BatchKey)> {
    let mut start: Option<BatchKey> = None;
    let mut end: Option<BatchKey> = None;
    for interval in support {
        let interval_start = interval.start?;
        let interval_end = interval.end?;
        start = Some(start.map_or(interval_start, |value| value.min(interval_start)));
        end = Some(end.map_or(interval_end, |value| value.max(interval_end)));
    }
    start.zip(end)
}

// ---------------------------------------------------------------------------
// 汇总
// ---------------------------------------------------------------------------

pub fn segment_metric(
    input: &VerifiedInput,
    set: &SegmentSet,
    segment_id: &str,
    family: MetricFamily,
    window: Option<Window>,
) -> Result<DerivedMetric, SegmentError> {
    let segment = set
        .segment(segment_id)
        .ok_or_else(|| SegmentError::UnknownSegment(segment_id.to_owned()))?;
    let sample_ids: BTreeSet<String> = segment.core_samples.iter().cloned().collect();
    metric_for_selection(input, set, segment.phase, &sample_ids, family, window)
}

pub fn segments_metric(
    input: &VerifiedInput,
    set: &SegmentSet,
    segment_ids: &[&str],
    family: MetricFamily,
    window: Option<Window>,
) -> Result<DerivedMetric, SegmentError> {
    if segment_ids.is_empty() {
        return Err(SegmentError::EmptySelection);
    }
    let mut phase: Option<Phase> = None;
    let mut sample_ids: BTreeSet<String> = BTreeSet::new();
    for segment_id in segment_ids {
        let segment = set
            .segment(segment_id)
            .ok_or_else(|| SegmentError::UnknownSegment((*segment_id).to_owned()))?;
        match phase {
            Some(existing) if existing != segment.phase => return Err(SegmentError::PhaseMismatch),
            Some(_) => {}
            None => phase = Some(segment.phase),
        }
        sample_ids.extend(segment.core_samples.iter().cloned());
    }
    let phase = phase.unwrap_or(Phase::Battle);
    metric_for_selection(input, set, phase, &sample_ids, family, window)
}

fn metric_for_selection(
    input: &VerifiedInput,
    set: &SegmentSet,
    phase: Phase,
    sample_ids: &BTreeSet<String>,
    family: MetricFamily,
    window: Option<Window>,
) -> Result<DerivedMetric, SegmentError> {
    validate_set_binding(input, set)?;
    if sample_ids.len() > set.selection_limit() {
        return Err(SegmentError::SelectionBudgetExceeded);
    }
    let prefix = set
        .effective_prefix()
        .ok_or(SegmentError::NoVisiblePrefix)?;
    let spec = MetricSpec {
        family,
        prefix,
        phase,
        window,
    };
    metric_from_samples(input, sample_ids, &spec).map_err(SegmentError::from)
}

// ---------------------------------------------------------------------------
// 收尾
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) fn assemble_parts(
    input: &VerifiedInput,
    derivation: &Derivation,
    requested_prefix: BatchKey,
    parameters: Option<MergeParameters>,
    budget: &SegmentBudget,
    last_committed: Option<BatchKey>,
    budget_truncated: Option<BatchKey>,
    inherited_truncation: Option<BatchKey>,
    parts: AssemblyParts,
) -> Result<SegmentSet, SegmentError> {
    let AssemblyParts {
        mut candidates,
        mut segments,
        mut relations,
        examined_samples,
        batches,
        build_checks,
        context_checks,
        relation_checks,
        span_exceeded,
    } = parts;
    let view = last_committed.map(|prefix| super::derive::view_prefix(derivation, prefix));
    let truncated_at = earliest(inherited_truncation, budget_truncated);
    for candidate in &mut candidates {
        candidate.limitations = limitations_for(
            candidate.status,
            &candidate.themes,
            candidate.phase,
            view.as_ref(),
        );
    }
    for segment in &mut segments {
        segment.limitations = limitations_for(
            segment.status,
            &segment.themes,
            segment.phase,
            view.as_ref(),
        );
    }
    candidates.sort_by(|left, right| left.anchor.cmp(&right.anchor).then(left.id.cmp(&right.id)));
    segments.sort_by(|left, right| left.anchor.cmp(&right.anchor).then(left.id.cmp(&right.id)));
    relations.sort_by(|left, right| {
        (left.left.as_str(), left.right.as_str()).cmp(&(right.left.as_str(), right.right.as_str()))
    });
    let usage = retained_usage(&candidates, &segments, &relations);
    let mut diagnostics: Vec<SegmentDiagnostic> = Vec::new();
    if truncated_at.is_some() {
        diagnostics.push(SegmentDiagnostic {
            code: SegmentDiagnosticCode::BudgetTruncated,
            count: 1,
        });
    }
    let unknown = candidates
        .iter()
        .filter(|candidate| candidate.status != SampleStatus::Known)
        .count() as u64;
    if unknown > 0 {
        diagnostics.push(SegmentDiagnostic {
            code: SegmentDiagnosticCode::UnknownOrganized,
            count: unknown,
        });
    }
    if span_exceeded > 0 {
        diagnostics.push(SegmentDiagnostic {
            code: SegmentDiagnosticCode::SpanExceeded,
            count: span_exceeded,
        });
    }
    diagnostics.sort_by_key(|item| item.code);
    let available_at = view.as_ref().and_then(|item| item.available_at);
    let result_boundary = if view.as_ref().is_some_and(|item| item.result_visible) {
        result_anchor(derivation)
    } else {
        None
    };
    let budget_usage = SegmentBudgetUsage {
        examined_samples,
        batches,
        candidates: candidates.len(),
        segments: segments.len(),
        relations: relations.len(),
        support_intervals: usage.support_intervals,
        referenced_facts: usage.referenced_facts,
        reference_slots: usage.reference_slots,
        build_checks,
        context_checks,
        relation_checks,
    };
    let mut set = SegmentSet {
        source_id: input.source_id().to_owned(),
        input_digest: input.input_digest().to_owned(),
        rules_version: super::derive::RULES_VERSION,
        parameters,
        parameters_identity: parameters.map(|value| value.identity()),
        requested_prefix,
        effective_prefix: last_committed,
        available_at,
        result_boundary,
        candidates,
        segments,
        relations,
        diagnostics,
        budget: budget_usage,
        truncated_at,
        selection_limit: budget.max_selection_samples,
        fact_index: BTreeMap::new(),
    };
    build_indexes(&mut set);
    Ok(set)
}

/// 组装结果的中性组成部分。修订日志重放后也经 [`assemble_parts`] 构造
/// `SegmentSet`，保证前缀派生字段只有一套算法。
pub(crate) struct AssemblyParts {
    pub candidates: Vec<Candidate>,
    pub segments: Vec<Segment>,
    pub relations: Vec<CandidateRelation>,
    pub examined_samples: usize,
    pub batches: usize,
    pub build_checks: usize,
    pub context_checks: usize,
    pub relation_checks: usize,
    pub span_exceeded: u64,
}

#[allow(clippy::too_many_arguments)]
fn finish(
    input: &VerifiedInput,
    derivation: &Derivation,
    requested_prefix: BatchKey,
    parameters: Option<MergeParameters>,
    budget: &SegmentBudget,
    last_committed: Option<BatchKey>,
    budget_truncated: Option<BatchKey>,
    inherited_truncation: Option<BatchKey>,
    state: OrganizerState,
) -> Result<SegmentSet, SegmentError> {
    assemble_parts(
        input,
        derivation,
        requested_prefix,
        parameters,
        budget,
        last_committed,
        budget_truncated,
        inherited_truncation,
        AssemblyParts {
            candidates: state.candidates,
            segments: state.segments,
            relations: state.relations,
            examined_samples: state.examined_samples,
            batches: state.batches,
            build_checks: state.build_checks,
            context_checks: state.context_checks,
            relation_checks: state.relation_checks,
            span_exceeded: state.span_exceeded,
        },
    )
}

fn build_indexes(set: &mut SegmentSet) {
    for segment in &set.segments {
        for fact in &segment.core_facts {
            set.fact_index
                .entry(fact.clone())
                .or_default()
                .push(segment.id.clone());
        }
    }
    for ids in set.fact_index.values_mut() {
        sort_dedup(ids);
    }
}

fn result_anchor(derivation: &Derivation) -> Option<Anchor> {
    let at = derivation.result_available_at()?;
    let sample = derivation
        .samples()
        .iter()
        .find(|sample| sample.kind == SampleKind::ResultBoundary && sample.available_at == at)?;
    Some(Anchor {
        at,
        fact: sample.facts.first()?.clone(),
    })
}

fn limitations_for(
    status: SampleStatus,
    themes: &[EvidenceTheme],
    phase: Phase,
    view: Option<&PrefixView>,
) -> Vec<LimitationCode> {
    let mut out: BTreeSet<LimitationCode> = BTreeSet::new();
    for theme in themes {
        let channel = theme_channel(*theme);
        match coverage_for(view, phase, channel) {
            Some(coverage) => {
                if matches!(
                    *theme,
                    EvidenceTheme::CumulativeEnemy
                        | EvidenceTheme::CumulativeSpot
                        | EvidenceTheme::CumulativeAgro
                        | EvidenceTheme::Regeneration
                ) && !coverage.closed_start
                {
                    out.insert(LimitationCode::PartialCoverage);
                }
                if phase == Phase::Tail {
                    out.insert(LimitationCode::OpenTail);
                }
                for unknown in &coverage.unknown {
                    match unknown.reason {
                        UnknownReason::FirstObserved | UnknownReason::NewWeaponObserved => {
                            out.insert(LimitationCode::NewWeaponFirstValue);
                        }
                        UnknownReason::ResetObserved => {
                            out.insert(LimitationCode::ResetGap);
                        }
                        _ => {}
                    }
                }
            }
            None => {
                out.insert(LimitationCode::MissingChannel);
            }
        }
    }
    if status != SampleStatus::Known {
        out.insert(LimitationCode::UnknownSupport);
    }
    if let SampleStatus::Unknown(reason) = status {
        match reason {
            UnknownReason::CrossesStage => {
                out.insert(LimitationCode::CrossesStage);
            }
            UnknownReason::AmbiguousDirection => {
                out.insert(LimitationCode::AmbiguousDirection);
            }
            _ => {}
        }
    }
    if themes.contains(&EvidenceTheme::HpReadout) {
        out.insert(LimitationCode::HpReadoutOnly);
        out.insert(LimitationCode::NoAttribution);
    }
    if themes.iter().any(|theme| {
        matches!(
            *theme,
            EvidenceTheme::CumulativeEnemy
                | EvidenceTheme::CumulativeSpot
                | EvidenceTheme::CumulativeAgro
        )
    }) {
        out.insert(LimitationCode::NoAttribution);
    }
    out.into_iter().collect()
}

fn coverage_for(
    view: Option<&PrefixView>,
    phase: Phase,
    channel: Channel,
) -> Option<&ChannelCoverage> {
    view?
        .phases
        .iter()
        .find(|item| item.phase == phase)?
        .coverage
        .iter()
        .find(|item| item.channel == channel)
}

// ---------------------------------------------------------------------------
// 绑定与工具
// ---------------------------------------------------------------------------

fn validate_binding(input: &VerifiedInput, derivation: &Derivation) -> Result<(), SegmentError> {
    if input.source_id() != derivation.source_id()
        || input.input_digest() != derivation.input_digest()
        || input.self_object_id() != derivation.self_object_id()
        || input.recorded_end_s().to_bits() != derivation.recorded_end_s().to_bits()
        || input.result_available_at() != derivation.result_available_at()
    {
        return Err(SegmentError::SourceMismatch);
    }
    Ok(())
}

fn validate_set_binding(input: &VerifiedInput, set: &SegmentSet) -> Result<(), SegmentError> {
    if input.source_id() != set.source_id
        || input.input_digest() != set.input_digest()
        || set.rules_version != super::derive::RULES_VERSION
    {
        return Err(SegmentError::SourceMismatch);
    }
    Ok(())
}

fn build_fact_batches(input: &VerifiedInput) -> Result<HashMap<String, BatchKey>, SegmentError> {
    let mut batches = HashMap::new();
    for fact in input.facts() {
        let at = BatchKey::new(fact.available_at.t_s, fact.available_at.record_index)
            .map_err(|_| SegmentError::UnknownFact(fact.id.clone()))?;
        if batches.insert(fact.id.clone(), at).is_some() {
            return Err(SegmentError::DuplicateFact(fact.id.clone()));
        }
    }
    Ok(batches)
}

fn budget_exceeded(state: &OrganizerState, segments: &[Segment], budget: &SegmentBudget) -> bool {
    if state.candidates.len() > budget.max_candidates
        || segments.len() > budget.max_segments
        || state.relations.len() > budget.max_relations
    {
        return true;
    }
    let usage = retained_usage(&state.candidates, segments, &state.relations);
    usage.support_intervals > budget.max_support_intervals
        || usage.referenced_facts > budget.max_referenced_facts
        || usage.reference_slots > budget.max_reference_slots
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RetainedUsage {
    support_intervals: usize,
    referenced_facts: usize,
    reference_slots: usize,
}

fn retained_usage(
    candidates: &[Candidate],
    segments: &[Segment],
    relations: &[CandidateRelation],
) -> RetainedUsage {
    let mut support_intervals = 0usize;
    let mut reference_slots = 0usize;
    let mut facts: BTreeSet<&str> = BTreeSet::new();
    for candidate in candidates {
        support_intervals = support_intervals.saturating_add(candidate.support.len());
        reference_slots = reference_slots
            .saturating_add(candidate.core_samples.len())
            .saturating_add(candidate.core_facts.len())
            .saturating_add(candidate.support_facts.len())
            .saturating_add(candidate.recompute_facts.len())
            .saturating_add(candidate.context_samples.len())
            .saturating_add(candidate.context_facts.len())
            .saturating_add(candidate.targets.len())
            .saturating_add(candidate.sources.len());
        facts.extend(candidate.core_facts.iter().map(String::as_str));
        facts.extend(candidate.support_facts.iter().map(String::as_str));
        facts.extend(candidate.context_facts.iter().map(String::as_str));
    }
    for segment in segments {
        support_intervals = support_intervals.saturating_add(segment.support.len());
        reference_slots = reference_slots
            .saturating_add(segment.core_samples.len())
            .saturating_add(segment.core_facts.len())
            .saturating_add(segment.support_facts.len())
            .saturating_add(segment.recompute_facts.len())
            .saturating_add(segment.context_samples.len())
            .saturating_add(segment.context_facts.len())
            .saturating_add(segment.targets.len())
            .saturating_add(segment.sources.len())
            .saturating_add(segment.merged_from.len());
        facts.extend(segment.core_facts.iter().map(String::as_str));
        facts.extend(segment.support_facts.iter().map(String::as_str));
        facts.extend(segment.context_facts.iter().map(String::as_str));
    }
    for relation in relations {
        reference_slots = reference_slots
            .saturating_add(2)
            .saturating_add(relation.shared_samples.len())
            .saturating_add(relation.shared_facts.len());
        facts.extend(relation.shared_facts.iter().map(String::as_str));
    }
    RetainedUsage {
        support_intervals,
        referenced_facts: facts.len(),
        reference_slots,
    }
}

fn check_unique_ids(candidates: &[Candidate], segments: &[Segment]) -> Result<(), SegmentError> {
    let mut candidate_ids: BTreeMap<&str, &Candidate> = BTreeMap::new();
    for candidate in candidates {
        if let Some(existing) = candidate_ids.get(candidate.id.as_str()) {
            if *existing != candidate {
                return Err(SegmentError::IdCollision(candidate.id.clone()));
            }
        } else {
            candidate_ids.insert(candidate.id.as_str(), candidate);
        }
    }
    let mut segment_ids: BTreeMap<&str, &Segment> = BTreeMap::new();
    for segment in segments {
        if let Some(existing) = segment_ids.get(segment.id.as_str()) {
            if *existing != segment {
                return Err(SegmentError::IdCollision(segment.id.clone()));
            }
        } else {
            segment_ids.insert(segment.id.as_str(), segment);
        }
    }
    Ok(())
}

fn earliest(left: Option<BatchKey>, right: Option<BatchKey>) -> Option<BatchKey> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn supports_intersect(left: &[SupportInterval], right: &SupportInterval) -> bool {
    left.iter().any(
        |interval| match (interval.start, interval.end, right.start, right.end) {
            (Some(left_start), Some(left_end), Some(right_start), Some(right_end)) => {
                left_start <= right_end && right_start <= left_end
            }
            _ => false,
        },
    )
}

fn candidate_id(
    source_id: &str,
    subject: &str,
    phase: Phase,
    core_samples: &[String],
    core_facts: &[String],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"wbr.analysis.candidate.1|");
    hasher.update(source_id.as_bytes());
    hasher.update(b"|rules|");
    hasher.update(super::derive::RULES_VERSION.as_bytes());
    hasher.update(b"|subject|");
    hasher.update(subject.as_bytes());
    hasher.update(b"|phase|");
    hasher.update(phase_token(phase).as_bytes());
    hasher.update(b"|samples|");
    for sample in core_samples {
        hasher.update(sample.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"|facts|");
    for fact in core_facts {
        hasher.update(fact.as_bytes());
        hasher.update(b"\n");
    }
    format!("cand:{}", hex_full(&hasher.finalize()))
}

#[allow(clippy::too_many_arguments)]
fn segment_id(
    source_id: &str,
    subject: &str,
    phase: Phase,
    anchor: &Anchor,
    themes: &[EvidenceTheme],
    core_samples: &[String],
    core_facts: &[String],
    parameters: Option<MergeParameters>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"wbr.analysis.segment.1|");
    hasher.update(source_id.as_bytes());
    hasher.update(b"|rules|");
    hasher.update(super::derive::RULES_VERSION.as_bytes());
    hasher.update(b"|params|");
    match parameters {
        Some(value) => hasher.update(value.identity().as_bytes()),
        None => hasher.update(b"none"),
    }
    hasher.update(b"|subject|");
    hasher.update(subject.as_bytes());
    hasher.update(b"|phase|");
    hasher.update(phase_token(phase).as_bytes());
    hasher.update(b"|anchor|");
    hasher.update(anchor.fact.as_bytes());
    hasher.update(anchor.at.t_s().to_bits().to_le_bytes());
    hasher.update(anchor.at.record_index().to_le_bytes());
    hasher.update(b"|themes|");
    for theme in themes {
        hasher.update(theme_token(*theme).as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"|samples|");
    for sample in core_samples {
        hasher.update(sample.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"|facts|");
    for fact in core_facts {
        hasher.update(fact.as_bytes());
        hasher.update(b"\n");
    }
    format!("seg:{}", hex_full(&hasher.finalize()))
}

fn theme_channel(theme: EvidenceTheme) -> Channel {
    match theme {
        EvidenceTheme::RecordedDamageIncoming
        | EvidenceTheme::RecordedDamageOutgoing
        | EvidenceTheme::RecordedDamageAmbiguous => Channel::DamageReceived,
        EvidenceTheme::CumulativeEnemy => Channel::CumulativeEnemy,
        EvidenceTheme::CumulativeSpot => Channel::CumulativeSpot,
        EvidenceTheme::CumulativeAgro => Channel::CumulativeAgro,
        EvidenceTheme::Regeneration => Channel::RegeneratedHealth,
        EvidenceTheme::HpReadout => Channel::Hp,
    }
}

fn theme_token(theme: EvidenceTheme) -> &'static str {
    match theme {
        EvidenceTheme::RecordedDamageIncoming => "recorded_damage_incoming",
        EvidenceTheme::RecordedDamageOutgoing => "recorded_damage_outgoing",
        EvidenceTheme::RecordedDamageAmbiguous => "recorded_damage_ambiguous",
        EvidenceTheme::CumulativeEnemy => "cumulative_enemy",
        EvidenceTheme::CumulativeSpot => "cumulative_spot",
        EvidenceTheme::CumulativeAgro => "cumulative_agro",
        EvidenceTheme::Regeneration => "regeneration",
        EvidenceTheme::HpReadout => "hp_readout",
    }
}

fn phase_token(phase: Phase) -> &'static str {
    match phase {
        Phase::Battle => "battle",
        Phase::Tail => "tail",
    }
}

fn phase_rank(phase: Phase) -> u8 {
    match phase {
        Phase::Battle => 0,
        Phase::Tail => 1,
    }
}

fn category_rank(category: super::StatCategory) -> u8 {
    match category {
        super::StatCategory::Enemy => 0,
        super::StatCategory::Spot => 1,
        super::StatCategory::Agro => 2,
    }
}

fn extend_sorted(target: &mut Vec<String>, source: &[String]) {
    target.extend(source.iter().cloned());
    sort_dedup(target);
}

fn sort_dedup(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}

fn union_support(target: &mut Vec<SupportInterval>, extra: &[SupportInterval]) {
    let mut all = target.clone();
    all.extend(extra.iter().copied());
    *target = merge_supports(all);
}

fn union_themes(target: &mut Vec<EvidenceTheme>, extra: &[EvidenceTheme]) {
    target.extend(extra.iter().copied());
    target.sort();
    target.dedup();
}

fn union_limitations(target: &mut Vec<LimitationCode>, extra: &[LimitationCode]) {
    target.extend(extra.iter().copied());
    target.sort();
    target.dedup();
}

fn hex_full(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::analysis::derive::{DerivationBudget, SupportKind, derive};
    use crate::analysis::{
        AnalysisEnvelope, AnalysisPayload, ChannelAvailability, ChannelState, EvidenceFact,
        FactKind, GenerationState, SCHEMA_VERSION, SourceRef, Stamp, StatCategory,
        ValidationContext, fact_id, source_id,
    };

    fn object_set() -> HashSet<String> {
        ["self", "enemy"].into_iter().map(String::from).collect()
    }

    fn unit_source() -> String {
        source_id(b"tp15-2-unit")
    }

    fn batch(t_s: f64, record_index: u64) -> BatchKey {
        BatchKey::new(t_s, record_index).expect("valid batch")
    }

    fn damage(
        source: &str,
        record: u64,
        object: &str,
        actor: Option<&str>,
        value: f64,
    ) -> EvidenceFact {
        let source_ref = SourceRef::new(record, "damage_received", 0);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(record as f64, record, 0),
            Some(object.into()),
            actor.map(String::from),
            FactKind::DamageReceived,
            Some(value),
        )
    }

    fn scalar(source: &str, record: u64, kind: FactKind, value: f64, field: &str) -> EvidenceFact {
        let source_ref = SourceRef::new(record, field, 0);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(record as f64, record, 0),
            Some("self".into()),
            None,
            kind,
            Some(value),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cumulative(
        source: &str,
        record: u64,
        category: StatCategory,
        weapon: &str,
        value: f64,
        state: Option<crate::analysis::StatisticState>,
    ) -> EvidenceFact {
        let field = format!("damage_stat.{}", weapon);
        let source_ref = SourceRef::new(record, field, 0);
        let mut fact = EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(record as f64, record, 0),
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

    fn result(source: &str, record: u64) -> EvidenceFact {
        let source_ref = SourceRef::new(record, "battle_result", 0);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(record as f64, record, 0),
            None,
            None,
            FactKind::BattleResult,
            None,
        )
    }

    fn fact_channel(fact: &EvidenceFact) -> Option<Channel> {
        Some(match fact.kind {
            FactKind::DamageReceived => Channel::DamageReceived,
            FactKind::CumulativeStatistic => match fact.category? {
                StatCategory::Enemy => Channel::CumulativeEnemy,
                StatCategory::Spot => Channel::CumulativeSpot,
                StatCategory::Agro => Channel::CumulativeAgro,
            },
            FactKind::Hp => Channel::Hp,
            FactKind::MaxHp => Channel::MaxHp,
            FactKind::RegeneratedHealth => Channel::RegeneratedHealth,
            FactKind::RegenerationHealth => Channel::RegenerationHealth,
            FactKind::BattleResult => Channel::BattleResult,
        })
    }

    struct Fixture {
        payload: AnalysisPayload,
        objects: HashSet<String>,
    }

    impl Fixture {
        fn new(source: &str, facts: Vec<EvidenceFact>) -> Self {
            Self::new_with_state(source, facts, ChannelState::Partial)
        }

        fn new_with_state(source: &str, mut facts: Vec<EvidenceFact>, state: ChannelState) -> Self {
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
                    availability: state,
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
                payload: AnalysisPayload::from_envelope(&envelope).expect("fixture envelope"),
                objects: object_set(),
            }
        }

        fn verified(&self) -> VerifiedInput {
            self.verified_with_end(1000.0)
        }

        fn verified_with_end(&self, recorded_end_s: f64) -> VerifiedInput {
            let context = ValidationContext {
                object_ids: &self.objects,
                self_object_id: Some("self"),
                recorded_end_s: Some(recorded_end_s),
            };
            VerifiedInput::verify(&self.payload, &context).expect("fixture verified")
        }

        fn derivation(&self) -> Derivation {
            derive(&self.verified(), &DerivationBudget::default()).expect("derive")
        }

        fn organized(
            &self,
            prefix: BatchKey,
            parameters: Option<&MergeParameters>,
            budget: &SegmentBudget,
        ) -> SegmentSet {
            let input = self.verified();
            let derivation = self.derivation();
            super::organize(&input, &derivation, prefix, parameters, budget).expect("organize")
        }
    }

    fn damage_fixture(source: &str, records: &[u64]) -> Fixture {
        Fixture::new(
            source,
            records
                .iter()
                .map(|record| damage(source, *record, "self", Some("enemy"), 100.0))
                .collect(),
        )
    }

    #[test]
    fn no_parameters_do_not_merge_by_time() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2, 3]);
        let set = fixture.organized(batch(3.0, 3), None, &SegmentBudget::default());
        assert_eq!(set.candidates().len(), 3);
        assert_eq!(set.segments().len(), 3);
        assert!(set.relations().is_empty());
    }

    #[test]
    fn explicit_parameters_merge_same_theme_within_cluster_span() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 9, 17]);
        let span_10 = MergeParameters::new(10.0, 10.0).expect("params");
        let set = fixture.organized(batch(17.0, 17), Some(&span_10), &SegmentBudget::default());
        assert_eq!(set.segments().len(), 2);
        let merged = set
            .segments()
            .iter()
            .map(|segment| segment.merged_from.len())
            .max()
            .unwrap_or_default();
        assert_eq!(merged, 2);
        let span_20 = MergeParameters::new(10.0, 20.0).expect("params");
        let set = fixture.organized(batch(17.0, 17), Some(&span_20), &SegmentBudget::default());
        assert_eq!(set.segments().len(), 1);
        assert_eq!(set.segments()[0].merged_from.len(), 3);
    }

    #[test]
    fn same_value_different_facts_are_not_deduplicated() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2]);
        let set = fixture.organized(batch(2.0, 2), None, &SegmentBudget::default());
        assert_eq!(set.candidates().len(), 2);
        assert_eq!(set.candidates()[0].core_facts.len(), 1);
        assert_ne!(
            set.candidates()[0].core_facts,
            set.candidates()[1].core_facts
        );
    }

    #[test]
    fn unknown_and_conflict_are_explicit_singletons() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    1,
                    StatCategory::Enemy,
                    "main",
                    100.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    2,
                    StatCategory::Enemy,
                    "main",
                    50.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
            ],
        );
        let set = fixture.organized(batch(2.0, 2), None, &SegmentBudget::default());
        let conflict = set
            .candidates()
            .iter()
            .find(|candidate| matches!(candidate.status, SampleStatus::Conflict(_)))
            .expect("conflict candidate");
        assert_eq!(conflict.core_samples.len(), 1);
        assert!(conflict.core_facts.iter().any(|fact| fact.contains(":2:")));
        let fact = conflict.core_facts[0].clone();
        assert!(matches!(set.resolve_fact(&fact), FactResolution::Found(_)));
        let segment = set
            .segments()
            .iter()
            .find(|segment| segment.themes.contains(&EvidenceTheme::CumulativeEnemy))
            .expect("conflict segment");
        assert!(matches!(segment.status, SampleStatus::Conflict(_)));
        assert!(
            segment
                .limitations
                .contains(&LimitationCode::UnknownSupport)
        );
    }

    #[test]
    fn crosses_stage_is_visible_and_not_known() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                result(&source, 2),
                scalar(&source, 3, FactKind::Hp, 90.0, "hp"),
            ],
        );
        let set = fixture.organized(batch(3.0, 3), None, &SegmentBudget::default());
        let hp = set
            .candidates()
            .iter()
            .find(|candidate| candidate.themes.contains(&EvidenceTheme::HpReadout))
            .expect("hp candidate");
        assert_eq!(
            hp.status,
            SampleStatus::Unknown(UnknownReason::CrossesStage)
        );
        assert!(hp.limitations.contains(&LimitationCode::CrossesStage));
        let segment = set
            .segments()
            .iter()
            .find(|segment| segment.themes.contains(&EvidenceTheme::HpReadout))
            .expect("hp segment");
        assert_eq!(segment.phase, Phase::Tail);
    }

    #[test]
    fn hp_context_is_not_a_core_anchor_and_hp_only_is_explicit() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 2, "self", Some("enemy"), 100.0),
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 2, FactKind::Hp, 90.0, "hp"),
                scalar(&source, 4, FactKind::Hp, 80.0, "hp"),
                scalar(&source, 5, FactKind::Hp, 70.0, "hp"),
            ],
        );
        let set = fixture.organized(batch(5.0, 5), None, &SegmentBudget::default());
        let damage_segment = set
            .segments()
            .iter()
            .find(|segment| {
                segment
                    .themes
                    .contains(&EvidenceTheme::RecordedDamageIncoming)
            })
            .expect("damage segment");
        assert_eq!(damage_segment.context_samples.len(), 2);
        let hp_segment = set
            .segments()
            .iter()
            .find(|segment| {
                segment.themes.contains(&EvidenceTheme::HpReadout) && segment.phase == Phase::Battle
            })
            .expect("hp segment");
        assert_eq!(hp_segment.core_samples.len(), 1);
        assert!(
            hp_segment
                .limitations
                .contains(&LimitationCode::HpReadoutOnly)
        );
        let metric = segment_metric(
            &fixture.verified(),
            &set,
            &hp_segment.id,
            MetricFamily::HpReadings,
            None,
        )
        .expect("hp metric");
        assert_eq!(metric.value, Some(-10.0));
        let context_fact = set
            .candidates()
            .iter()
            .find(|candidate| {
                candidate
                    .themes
                    .contains(&EvidenceTheme::RecordedDamageIncoming)
            })
            .and_then(|candidate| candidate.context_facts.first())
            .expect("context fact");
        assert_eq!(set.resolve_fact(context_fact), FactResolution::NotFound);
    }

    #[test]
    fn tail_and_battle_are_never_merged() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                result(&source, 2),
                damage(&source, 3, "self", Some("enemy"), 100.0),
            ],
        );
        let params = MergeParameters::new(100.0, 100.0).expect("params");
        let set = fixture.organized(batch(3.0, 3), Some(&params), &SegmentBudget::default());
        assert_eq!(set.segments().len(), 2);
        let mut phases: Vec<Phase> = set.segments().iter().map(|item| item.phase).collect();
        phases.sort_by_key(|phase| phase_rank(*phase));
        assert_eq!(phases, vec![Phase::Battle, Phase::Tail]);
    }

    #[test]
    fn prefix_does_not_expose_future_result_or_candidates() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                damage(&source, 3, "self", Some("enemy"), 100.0),
                result(&source, 4),
            ],
        );
        let early = fixture.organized(batch(1.0, 1), None, &SegmentBudget::default());
        assert_eq!(early.candidates().len(), 1);
        assert_eq!(early.effective_prefix(), Some(batch(1.0, 1)));
        assert!(early.result_boundary().is_none());
        assert_eq!(early.available_at(), Some(batch(1.0, 1)));
        let full = fixture.organized(batch(4.0, 4), None, &SegmentBudget::default());
        assert_eq!(full.candidates().len(), 2);
        assert!(full.result_boundary().is_some());
    }

    #[test]
    fn budget_aborts_batch_atomically() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2]);
        let budget = SegmentBudget {
            max_candidates: 1,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(2.0, 2), None, &budget);
        assert_eq!(set.candidates().len(), 1);
        assert_eq!(set.segments().len(), 1);
        assert_eq!(set.effective_prefix(), Some(batch(1.0, 1)));
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert_eq!(set.budget().batches, 1);
        assert!(
            set.diagnostics()
                .iter()
                .any(|item| item.code == SegmentDiagnosticCode::BudgetTruncated)
        );
    }

    #[test]
    fn context_scan_budget_aborts_before_unbounded_scan() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                damage(&source, 2, "self", Some("enemy"), 100.0),
                scalar(&source, 2, FactKind::Hp, 90.0, "hp"),
            ],
        );
        let budget = SegmentBudget {
            max_context_checks: 0,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(2.0, 2), None, &budget);
        assert!(set.candidates().is_empty());
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert!(set.effective_prefix().is_none());
    }

    #[test]
    fn structure_key_dedup_and_core_fact_relation_use_production_helpers() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[2]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let fact_batches = build_fact_batches(&input).expect("fact batches");
        let sample = derivation
            .samples()
            .iter()
            .find(|sample| matches!(sample.kind, SampleKind::DamageReceived { .. }))
            .expect("damage sample");
        let candidate = make_candidate(
            "self",
            input.source_id(),
            &[sample],
            EvidenceTheme::RecordedDamageIncoming,
            SampleStatus::Known,
            &fact_batches,
        )
        .expect("candidate");
        let mut state = OrganizerState::default();
        assert!(insert_candidate(&mut state, candidate.clone()).expect("insert"));
        assert!(!insert_candidate(&mut state, candidate.clone()).expect("dedup"));
        assert_eq!(state.candidates.len(), 1);
        let mut partial = candidate.clone();
        partial.core_samples.push("sample:manual".into());
        partial.core_facts.push("fact:manual".into());
        partial.id = candidate_id(
            input.source_id(),
            "self",
            partial.phase,
            &partial.core_samples,
            &partial.core_facts,
        );
        assert!(insert_candidate(&mut state, partial.clone()).expect("partial"));
        add_relations(&mut state, &[partial.id.clone()], &SegmentBudget::default())
            .expect("relations");
        assert_eq!(state.relations.len(), 1);
        assert!(
            state.relations[0]
                .shared_facts
                .contains(&candidate.core_facts[0])
        );
        let usage = retained_usage(&state.candidates, &[], &state.relations);
        assert_eq!(usage.support_intervals, 2);
        assert_eq!(usage.reference_slots, 16);
        assert!(usage.referenced_facts >= 2);
    }

    #[test]
    fn same_source_different_content_is_rejected() {
        let source = unit_source();
        let first = Fixture::new(
            &source,
            vec![damage(&source, 1, "self", Some("enemy"), 100.0)],
        );
        let second = Fixture::new(
            &source,
            vec![damage(&source, 1, "self", Some("enemy"), 200.0)],
        );
        let input = first.verified();
        let derivation = derive(&input, &DerivationBudget::default()).expect("derive");
        let other = second.verified();
        let error = super::organize(
            &other,
            &derivation,
            batch(1.0, 1),
            None,
            &SegmentBudget::default(),
        )
        .expect_err("must reject");
        assert!(matches!(error, SegmentError::SourceMismatch));
    }

    #[test]
    fn segment_id_distinguishes_same_anchor_themes() {
        let anchor = Anchor {
            at: batch(1.0, 1),
            fact: "fact:1:damage_received:0".into(),
        };
        let incoming = segment_id(
            "source",
            "self",
            Phase::Battle,
            &anchor,
            &[EvidenceTheme::RecordedDamageIncoming],
            &["sample:1".into()],
            &["fact:1".into()],
            None,
        );
        let outgoing = segment_id(
            "source",
            "self",
            Phase::Battle,
            &anchor,
            &[EvidenceTheme::RecordedDamageOutgoing],
            &["sample:1".into()],
            &["fact:1".into()],
            None,
        );
        let other_core = segment_id(
            "source",
            "self",
            Phase::Battle,
            &anchor,
            &[EvidenceTheme::RecordedDamageIncoming],
            &["sample:2".into()],
            &["fact:2".into()],
            None,
        );
        assert_ne!(incoming, outgoing);
        assert_ne!(incoming, other_core);
        assert!(incoming.starts_with("seg:"));
        assert_eq!(incoming.len(), 4 + 64);
    }

    #[test]
    fn metric_from_samples_excludes_unselected_intermediate_intervals() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(&source, 1, StatCategory::Enemy, "main", 0.0, None),
                cumulative(&source, 2, StatCategory::Enemy, "main", 10.0, None),
                cumulative(&source, 3, StatCategory::Enemy, "main", 20.0, None),
                cumulative(&source, 4, StatCategory::Enemy, "main", 30.0, None),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(sample.kind, SampleKind::CumulativeDelta { .. }))
            .collect();
        assert_eq!(samples.len(), 3);
        let selected: BTreeSet<String> = [samples[0].id.clone(), samples[2].id.clone()]
            .into_iter()
            .collect();
        let spec = MetricSpec {
            family: MetricFamily::EnemyCumulative,
            prefix: batch(4.0, 4),
            phase: Phase::Battle,
            window: None,
        };
        let metric = metric_from_samples(&input, &selected, &spec).expect("metric");
        assert_eq!(metric.value, Some(20.0));
        assert_eq!(metric.samples.len(), 2);
        let other_family = MetricSpec {
            family: MetricFamily::HpReadings,
            ..spec
        };
        let cross = metric_from_samples(&input, &selected, &other_family).expect("cross family");
        assert_eq!(cross.value, None);
    }

    #[test]
    fn hp_discontinuous_selection_keeps_own_anchors_and_value() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 2, FactKind::Hp, 90.0, "hp"),
                scalar(&source, 3, FactKind::Hp, 50.0, "hp"),
                scalar(&source, 4, FactKind::Hp, 40.0, "hp"),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let samples: Vec<&MetricSample> = derivation
            .samples()
            .iter()
            .filter(|sample| matches!(sample.kind, SampleKind::HpChange { .. }))
            .collect();
        assert_eq!(samples.len(), 3);
        let selected: BTreeSet<String> = [samples[0].id.clone(), samples[2].id.clone()]
            .into_iter()
            .collect();
        let spec = MetricSpec {
            family: MetricFamily::HpReadings,
            prefix: batch(4.0, 4),
            phase: Phase::Battle,
            window: None,
        };
        let metric = metric_from_samples(&input, &selected, &spec).expect("metric");
        assert_eq!(metric.value, Some(-20.0));
        assert!(!metric.anchors.is_empty());
    }

    #[test]
    fn parameters_reject_invalid_and_normalize_signed_zero() {
        assert_eq!(
            MergeParameters::new(f64::NAN, 1.0),
            Err(ParameterError::NonFinite)
        );
        assert_eq!(
            MergeParameters::new(1.0, f64::INFINITY),
            Err(ParameterError::NonFinite)
        );
        assert_eq!(
            MergeParameters::new(-1.0, 1.0),
            Err(ParameterError::NegativeGap)
        );
        assert_eq!(
            MergeParameters::new(0.0, 0.0),
            Err(ParameterError::NonPositiveSpan)
        );
        assert_eq!(
            MergeParameters::new(2.0, 1.0),
            Err(ParameterError::GapGreaterThanSpan)
        );
        let zero = MergeParameters::new(-0.0, 5.0).expect("params");
        assert!(zero.gap_s().is_sign_positive());
        assert_eq!(zero.gap_s(), 0.0);
        assert!(zero.identity().starts_with("merge1:"));
    }

    #[test]
    fn support_union_keeps_nested_max_and_real_gap() {
        let interval = |start: f64, end: f64| SupportInterval {
            start: Some(batch(start, start as u64)),
            end: Some(batch(end, end as u64)),
            kind: SupportKind::Between,
        };
        let mut support = vec![interval(0.0, 20.0)];
        union_support(
            &mut support,
            &[
                interval(5.0, 10.0),
                interval(15.0, 25.0),
                interval(30.0, 40.0),
            ],
        );
        assert_eq!(support.len(), 2);
        assert_eq!(support[0].end, Some(batch(25.0, 25)));
        assert_eq!(support[1].start, Some(batch(30.0, 30)));
    }

    #[test]
    fn deterministic_output_for_same_input() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 9, 17]);
        let params = MergeParameters::new(10.0, 10.0).expect("params");
        let first = fixture.organized(batch(17.0, 17), Some(&params), &SegmentBudget::default());
        let second = fixture.organized(batch(17.0, 17), Some(&params), &SegmentBudget::default());
        assert_eq!(
            serde_json::to_string(first.candidates()).expect("json"),
            serde_json::to_string(second.candidates()).expect("json")
        );
        assert_eq!(
            serde_json::to_string(first.segments()).expect("json"),
            serde_json::to_string(second.segments()).expect("json")
        );
        assert_eq!(first.segments()[0].id, second.segments()[0].id);
    }

    #[test]
    fn multi_segment_metric_unions_sample_ids_only_once() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2]);
        let set = fixture.organized(batch(2.0, 2), None, &SegmentBudget::default());
        assert_eq!(set.segments().len(), 2);
        let ids: Vec<&str> = set
            .segments()
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        let union = segments_metric(
            &fixture.verified(),
            &set,
            &ids,
            MetricFamily::IncomingEvents,
            None,
        )
        .expect("union metric");
        assert_eq!(union.value, Some(200.0));
        assert_eq!(union.samples.len(), 2);
        let duplicate = segments_metric(
            &fixture.verified(),
            &set,
            &[ids[0], ids[0]],
            MetricFamily::IncomingEvents,
            None,
        )
        .expect("duplicate metric");
        assert_eq!(duplicate.value, Some(100.0));
        assert_eq!(duplicate.samples.len(), 1);
    }

    #[test]
    fn truncated_derivation_limits_metadata_to_committed_prefix() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                damage(&source, 2, "self", Some("enemy"), 100.0),
                result(&source, 3),
            ],
        );
        let input = fixture.verified();
        let derivation = derive(
            &input,
            &DerivationBudget {
                max_samples: 1,
                ..DerivationBudget::default()
            },
        )
        .expect("derive truncated");
        assert_eq!(derivation.truncated_at(), Some(batch(2.0, 2)));
        let set = super::organize(
            &input,
            &derivation,
            batch(3.0, 3),
            None,
            &SegmentBudget::default(),
        )
        .expect("organize");
        assert_eq!(set.effective_prefix(), Some(batch(1.0, 1)));
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert!(set.result_boundary().is_none());
        assert!(set.available_at().is_some_and(|at| at <= batch(1.0, 1)));
    }

    #[test]
    fn same_batch_cumulative_core_facts_use_current_not_previous_endpoint() {
        let source = unit_source();
        let mut first = cumulative(
            &source,
            2,
            StatCategory::Enemy,
            "main",
            150.0,
            Some(crate::analysis::StatisticState::Observed),
        );
        first.source.sub_index = 0;
        first.available_at.sub_index = 0;
        let mut second = cumulative(
            &source,
            2,
            StatCategory::Enemy,
            "main",
            120.0,
            Some(crate::analysis::StatisticState::Observed),
        );
        second.source.sub_index = 1;
        second.available_at.sub_index = 1;
        second.id = fact_id(&source, &second.source);
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    1,
                    StatCategory::Enemy,
                    "main",
                    100.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                first,
                second,
            ],
        );
        let derivation = fixture.derivation();
        let sample = derivation
            .samples()
            .iter()
            .find(|sample| matches!(sample.kind, SampleKind::CumulativeDelta { .. }))
            .expect("cumulative sample");
        let core = core_facts_of(sample);
        assert_eq!(core.len(), 1);
        assert!(core[0].contains(":2:"));
        assert!(sample.facts.len() >= 2);
        assert!(sample.facts[0].contains(":1:"));
    }

    #[test]
    fn future_hp_is_not_attached_to_earlier_candidate() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                scalar(&source, 3, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 4, FactKind::Hp, 90.0, "hp"),
            ],
        );
        let early = fixture.organized(batch(1.0, 1), None, &SegmentBudget::default());
        let damage = early
            .candidates()
            .iter()
            .find(|candidate| {
                candidate
                    .themes
                    .contains(&EvidenceTheme::RecordedDamageIncoming)
            })
            .expect("damage candidate");
        assert!(damage.context_samples.is_empty());
        assert_eq!(early.available_at(), Some(batch(1.0, 1)));
    }

    #[test]
    fn relation_scan_budget_is_bounded() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[2]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let fact_batches = build_fact_batches(&input).expect("fact batches");
        let sample = derivation
            .samples()
            .iter()
            .find(|sample| matches!(sample.kind, SampleKind::DamageReceived { .. }))
            .expect("damage sample");
        let candidate = make_candidate(
            "self",
            input.source_id(),
            &[sample],
            EvidenceTheme::RecordedDamageIncoming,
            SampleStatus::Known,
            &fact_batches,
        )
        .expect("candidate");
        let mut state = OrganizerState::default();
        insert_candidate(&mut state, candidate.clone()).expect("insert");
        let mut partial = candidate.clone();
        partial.core_samples.push("sample:manual".into());
        partial.core_facts.push("fact:manual".into());
        partial.id = candidate_id(
            input.source_id(),
            "self",
            partial.phase,
            &partial.core_samples,
            &partial.core_facts,
        );
        insert_candidate(&mut state, partial.clone()).expect("insert partial");
        let budget = SegmentBudget {
            max_relation_checks: 0,
            ..SegmentBudget::default()
        };
        let error = add_relations(&mut state, &[partial.id.clone()], &budget)
            .expect_err("must stop before unbounded relation scan");
        assert!(matches!(error, SegmentError::WorkBudgetExceeded));
    }

    #[test]
    fn unknown_singleton_does_not_bridge_known_candidates() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                cumulative(
                    &source,
                    2,
                    StatCategory::Enemy,
                    "main",
                    100.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    3,
                    StatCategory::Enemy,
                    "main",
                    50.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                damage(&source, 20, "self", Some("enemy"), 100.0),
            ],
        );
        let params = MergeParameters::new(10.0, 100.0).expect("params");
        let set = fixture.organized(batch(20.0, 20), Some(&params), &SegmentBudget::default());
        assert_eq!(set.segments().len(), 3);
        let unknown = set
            .segments()
            .iter()
            .find(|segment| segment.themes.contains(&EvidenceTheme::CumulativeEnemy))
            .expect("unknown segment");
        assert!(matches!(unknown.status, SampleStatus::Conflict(_)));
    }

    #[test]
    fn context_reference_slots_count_each_mount_without_duplicates() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 2, FactKind::Hp, 90.0, "hp"),
                damage(&source, 2, "self", Some("enemy"), 100.0),
                cumulative(
                    &source,
                    1,
                    StatCategory::Enemy,
                    "main",
                    0.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    2,
                    StatCategory::Enemy,
                    "main",
                    10.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
            ],
        );
        let set = fixture.organized(batch(2.0, 2), None, &SegmentBudget::default());
        assert_eq!(set.candidates().len(), 2);
        for candidate in set.candidates() {
            assert_eq!(candidate.context_samples.len(), 1);
        }
        assert!(set.budget().reference_slots >= 32);
        let low = SegmentBudget {
            max_reference_slots: 20,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(2.0, 2), None, &low);
        assert!(set.candidates().is_empty());
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
    }

    #[test]
    fn cluster_fits_nested_checks_are_budgeted() {
        let spans = [
            (batch(0.0, 1), batch(1.0, 1)),
            (batch(3.0, 3), batch(4.0, 4)),
            (batch(6.0, 6), batch(7.0, 7)),
        ];
        let budget = SegmentBudget {
            max_build_checks_per_batch: 2,
            ..SegmentBudget::default()
        };
        let mut work = 0usize;
        let error = cluster_fits(&spans, 10.0, 100.0, &budget, &mut work)
            .expect_err("third pair must exceed work budget");
        assert!(matches!(error, SegmentError::WorkBudgetExceeded));
    }

    #[test]
    fn same_facts_different_channels_are_rejected() {
        let source = unit_source();
        let facts = vec![damage(&source, 1, "self", Some("enemy"), 100.0)];
        let partial = Fixture::new_with_state(&source, facts.clone(), ChannelState::Partial);
        let available = Fixture::new_with_state(&source, facts, ChannelState::Available);
        let input = partial.verified();
        let derivation = derive(&input, &DerivationBudget::default()).expect("derive");
        let other = available.verified();
        let error = super::organize(
            &other,
            &derivation,
            batch(1.0, 1),
            None,
            &SegmentBudget::default(),
        )
        .expect_err("different channel state must be rejected");
        assert!(matches!(error, SegmentError::SourceMismatch));
    }

    #[test]
    fn different_validation_context_is_rejected() {
        let source = unit_source();
        let facts = vec![damage(&source, 1, "self", Some("enemy"), 100.0)];
        let fixture = Fixture::new(&source, facts);
        let input = fixture.verified_with_end(1000.0);
        let derivation = derive(&input, &DerivationBudget::default()).expect("derive");
        let other = fixture.verified_with_end(2000.0);
        let error = super::organize(
            &other,
            &derivation,
            batch(1.0, 1),
            None,
            &SegmentBudget::default(),
        )
        .expect_err("different context must be rejected");
        assert!(matches!(error, SegmentError::SourceMismatch));
    }

    #[test]
    fn different_object_context_is_rejected() {
        let source = unit_source();
        let mut altered = Fixture::new(
            &source,
            vec![damage(&source, 1, "self", Some("enemy"), 100.0)],
        );
        let input = altered.verified();
        let derivation = derive(&input, &DerivationBudget::default()).expect("derive");
        altered.objects.insert("other".into());
        let other = altered.verified();
        let error = super::organize(
            &other,
            &derivation,
            batch(1.0, 1),
            None,
            &SegmentBudget::default(),
        )
        .expect_err("object context difference must be rejected");
        assert!(matches!(error, SegmentError::SourceMismatch));
    }

    #[test]
    fn late_hp_context_attaches_to_later_candidate() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 5, FactKind::Hp, 90.0, "hp"),
                cumulative(
                    &source,
                    3,
                    StatCategory::Enemy,
                    "main",
                    0.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                cumulative(
                    &source,
                    6,
                    StatCategory::Enemy,
                    "main",
                    10.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
            ],
        );
        let early = fixture.organized(batch(5.0, 5), None, &SegmentBudget::default());
        assert!(
            early
                .segments()
                .iter()
                .any(|segment| segment.themes.contains(&EvidenceTheme::HpReadout))
        );
        let full = fixture.organized(batch(6.0, 6), None, &SegmentBudget::default());
        let candidate = full
            .segments()
            .iter()
            .find(|segment| segment.themes.contains(&EvidenceTheme::CumulativeEnemy))
            .expect("cumulative segment");
        assert_eq!(candidate.context_samples.len(), 1);
        assert!(!candidate.core_facts.is_empty());
        let context_fact = candidate
            .context_facts
            .first()
            .expect("context fact")
            .clone();
        assert_eq!(full.resolve_fact(&context_fact), FactResolution::NotFound);
    }

    #[test]
    fn reference_and_support_budgets_cover_candidates_and_segments() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2]);
        let budget = SegmentBudget {
            max_reference_slots: 12,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(2.0, 2), None, &budget);
        assert_eq!(set.candidates().len(), 1);
        assert_eq!(set.effective_prefix(), Some(batch(1.0, 1)));
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert!(set.budget().reference_slots <= budget.max_reference_slots);
        let support_budget = SegmentBudget {
            max_support_intervals: 1,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(1.0, 1), None, &support_budget);
        assert!(set.candidates().is_empty());
        assert_eq!(set.truncated_at(), Some(batch(1.0, 1)));
    }

    #[test]
    fn no_parameter_rebuild_work_is_budgeted() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2]);
        let budget = SegmentBudget {
            max_build_checks_per_batch: 1,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(2.0, 2), None, &budget);
        assert_eq!(set.candidates().len(), 1);
        assert_eq!(set.effective_prefix(), Some(batch(1.0, 1)));
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert_eq!(set.budget().build_checks, 1);
    }

    #[test]
    fn merge_scan_work_is_budgeted() {
        let source = unit_source();
        let fixture = damage_fixture(&source, &[1, 2, 3]);
        let params = MergeParameters::new(10.0, 10.0).expect("params");
        let budget = SegmentBudget {
            max_build_checks_per_batch: 1,
            ..SegmentBudget::default()
        };
        let set = fixture.organized(batch(3.0, 3), Some(&params), &budget);
        assert_eq!(set.segments().len(), 1);
        assert_eq!(set.effective_prefix(), Some(batch(1.0, 1)));
        assert_eq!(set.truncated_at(), Some(batch(2.0, 2)));
        assert_eq!(set.budget().build_checks, 1);
    }

    #[test]
    fn span_exceeded_is_current_not_accumulated() {
        let source = unit_source();
        let mut long = cumulative(
            &source,
            2,
            StatCategory::Enemy,
            "main",
            100.0,
            Some(crate::analysis::StatisticState::Observed),
        );
        long.available_at.t_s = 100.0;
        let mut later = damage(&source, 3, "self", Some("enemy"), 100.0);
        later.available_at.t_s = 101.0;
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(
                    &source,
                    1,
                    StatCategory::Enemy,
                    "main",
                    0.0,
                    Some(crate::analysis::StatisticState::Observed),
                ),
                long,
                later,
            ],
        );
        let params = MergeParameters::new(10.0, 10.0).expect("params");
        let set = fixture.organized(batch(101.0, 3), Some(&params), &SegmentBudget::default());
        let diagnostic = set
            .diagnostics()
            .iter()
            .find(|item| item.code == SegmentDiagnosticCode::SpanExceeded)
            .expect("span diagnostic");
        assert_eq!(diagnostic.count, 1);
    }

    #[test]
    fn metric_from_samples_mixed_family_filters_readings() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 2, FactKind::Hp, 90.0, "hp"),
                damage(&source, 2, "self", Some("enemy"), 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let hp = derivation
            .samples()
            .iter()
            .find(|sample| matches!(sample.kind, SampleKind::HpChange { .. }))
            .expect("hp sample");
        let damage_sample = derivation
            .samples()
            .iter()
            .find(|sample| matches!(sample.kind, SampleKind::DamageReceived { .. }))
            .expect("damage sample");
        let selected: BTreeSet<String> = [hp.id.clone(), damage_sample.id.clone()]
            .into_iter()
            .collect();
        let hp_spec = MetricSpec {
            family: MetricFamily::HpReadings,
            prefix: batch(2.0, 2),
            phase: Phase::Battle,
            window: None,
        };
        let hp_metric = metric_from_samples(&input, &selected, &hp_spec).expect("hp metric");
        assert_eq!(hp_metric.value, Some(-10.0));
        assert_eq!(hp_metric.samples, vec![hp.id.clone()]);
        assert!(!hp_metric.facts.contains(&damage_sample.facts[0]));
        let event_spec = MetricSpec {
            family: MetricFamily::IncomingEvents,
            ..hp_spec
        };
        let event_metric =
            metric_from_samples(&input, &selected, &event_spec).expect("event metric");
        assert_eq!(event_metric.value, Some(100.0));
        assert_eq!(event_metric.samples, vec![damage_sample.id.clone()]);
    }

    #[test]
    fn anchor_and_available_at_are_separate() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, "self", Some("enemy"), 100.0),
                result(&source, 3),
            ],
        );
        let set = fixture.organized(batch(3.0, 3), None, &SegmentBudget::default());
        let segment = set
            .segments()
            .iter()
            .find(|segment| {
                segment
                    .themes
                    .contains(&EvidenceTheme::RecordedDamageIncoming)
            })
            .expect("damage segment");
        assert_eq!(segment.anchor.at, batch(1.0, 1));
        assert_eq!(set.available_at(), Some(batch(3.0, 3)));
        assert_eq!(
            set.result_boundary().map(|anchor| anchor.at),
            Some(batch(3.0, 3))
        );
    }
}
