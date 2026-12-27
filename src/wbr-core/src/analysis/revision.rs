//! D28 TP15.3：同日志修订事件、任意前缀重放与稳定事实选择。
//!
//! 纪律：
//! - 日志是输入、规则与显式参数身份的纯函数；改参或换输入即新日志，不得在同日志内
//!   用“重算后的结果”冒充 Replace／Merge。
//! - 定义身份是完整内容哈希；`segment.id` 由组织规则决定，上下文／支持／对象变化
//!   可以保持相同段 ID，因此不能按段 ID 去定义。
//! - 查询只应用日志事件；不从最终候选重建过去，也不在每次查询重跑组织器。
//! - 前缀早于首条返回空视图；只有构建确实中断且请求进入未覆盖区间才显式中断。
//! - 本模块是核心库 API，不是已冻结的 `wbr.analysis/v2` wire。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::derive::{
    BatchKey, Derivation, Phase, RULES_VERSION, SampleStatus, SupportInterval, VerifiedInput,
};
use super::segments::{
    Anchor, AssemblyParts, BuilderMeta, BuilderStep, Candidate, CandidateRelation, EvidenceTheme,
    ImportanceState, MergeParameters, Segment, SegmentBudget, SegmentBuilder, SegmentError,
    SegmentSet, assemble_parts,
};

/// 修订日志版本；不进入 wire 合同。
pub const REVISION_VERSION: &str = "wbr.analysis.revision.1";

// ---------------------------------------------------------------------------
// 身份与预算
// ---------------------------------------------------------------------------

/// 一份日志的唯一身份。参数或规则变化必须新建日志。
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionIdentity {
    source_id: String,
    input_digest: String,
    rules_version: &'static str,
    parameters: Option<MergeParameters>,
    parameters_identity: Option<String>,
}

impl RevisionIdentity {
    fn from_input(input: &VerifiedInput, parameters: Option<&MergeParameters>) -> Self {
        Self {
            source_id: input.source_id().to_owned(),
            input_digest: input.input_digest().to_owned(),
            rules_version: RULES_VERSION,
            parameters: parameters.copied(),
            parameters_identity: parameters.map(|value| value.identity()),
        }
    }

    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn input_digest(&self) -> &str {
        &self.input_digest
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

    fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(REVISION_VERSION.as_bytes());
        hasher.update((self.source_id.len() as u64).to_le_bytes());
        hasher.update(self.source_id.as_bytes());
        hasher.update((self.input_digest.len() as u64).to_le_bytes());
        hasher.update(self.input_digest.as_bytes());
        hasher.update(self.rules_version.as_bytes());
        match &self.parameters_identity {
            Some(identity) => {
                hasher.update([1u8]);
                hasher.update((identity.len() as u64).to_le_bytes());
                hasher.update(identity.as_bytes());
            }
            None => hasher.update([0u8]),
        }
        format!("sha256:{}", hex_full(&hasher.finalize()))
    }
}

/// 构建预算。默认值是工程提案，不是产品承诺。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevisionBudget {
    /// 每批组织预算，与 `organize` 使用同一语义。
    pub segment: SegmentBudget,
    pub max_entries: usize,
    pub max_candidate_defs: usize,
    pub max_segment_defs: usize,
    pub max_relation_defs: usize,
    pub max_pool_refs: usize,
    pub max_build_batches: usize,
    pub max_definition_checks: usize,
    pub max_checkpoints: usize,
    pub max_checkpoint_refs: usize,
    pub checkpoint_every_batches: usize,
}

impl Default for RevisionBudget {
    fn default() -> Self {
        Self {
            segment: SegmentBudget::default(),
            max_entries: 65_536,
            max_candidate_defs: 65_536,
            max_segment_defs: 65_536,
            max_relation_defs: 65_536,
            max_pool_refs: 2_000_000,
            max_build_batches: 65_536,
            max_definition_checks: 20_000_000,
            max_checkpoints: 16,
            max_checkpoint_refs: 1_000_000,
            checkpoint_every_batches: 32,
        }
    }
}

/// 查询预算。超限必须显式失败，不能返回较早前缀冒充结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevisionQueryBudget {
    pub max_replay_batches: usize,
    pub max_materialized_segments: usize,
    pub max_reference_slots: usize,
    pub max_work: usize,
}

impl Default for RevisionQueryBudget {
    fn default() -> Self {
        Self {
            max_replay_batches: 65_536,
            max_materialized_segments: 65_536,
            max_reference_slots: 2_000_000,
            max_work: 20_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeReason {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum RevisionChange {
    CandidateAdd {
        def: u32,
    },
    CandidateReplace {
        previous: u32,
        current: u32,
        reason: ChangeReason,
    },
    CandidateRemove {
        def: u32,
        reason: ChangeReason,
    },
    SegmentAdd {
        def: u32,
    },
    SegmentReplace {
        previous: u32,
        current: u32,
        reason: ChangeReason,
    },
    SegmentMerge {
        from: Vec<u32>,
        into: u32,
        reason: ChangeReason,
    },
    SegmentRemove {
        def: u32,
        reason: ChangeReason,
    },
    RelationAdd {
        def: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct StateMeta {
    pub examined_samples: usize,
    pub batches: usize,
    pub build_checks: usize,
    pub context_checks: usize,
    pub relation_checks: usize,
    pub span_exceeded: u64,
}

impl From<BuilderMeta> for StateMeta {
    fn from(meta: BuilderMeta) -> Self {
        Self {
            examined_samples: meta.examined_samples,
            batches: meta.batches,
            build_checks: meta.build_checks,
            context_checks: meta.context_checks,
            relation_checks: meta.relation_checks,
            span_exceeded: meta.span_exceeded,
        }
    }
}

/// 一条按通知批次提交的修订记录；只引用池内不可变定义。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisionEntry {
    pub at: BatchKey,
    pub changes: Vec<RevisionChange>,
    pub meta: StateMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionDiagnosticCode {
    LogBudgetTruncated,
    SegmentBudgetTruncated,
    DefinitionBudgetTruncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RevisionDiagnostic {
    pub code: RevisionDiagnosticCode,
    pub count: u64,
}

/// 构建预算使用量；均为已提交／实际保留计数，不是失败尝试总工作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct RevisionUsage {
    pub entries: usize,
    pub committed_batches: usize,
    pub candidate_defs: usize,
    pub segment_defs: usize,
    pub relation_defs: usize,
    pub pool_refs: usize,
    pub definition_checks: usize,
    pub checkpoints: usize,
    pub checkpoint_refs: usize,
}

/// 定义预算探测：构建期间真实发生的尝试计数，不是已提交／保留计数。
///
/// 只用于诊断「预算是批次内早停还是整批构造后事后拒绝」，不进入日志身份、
/// 查询预算或 wire 合同；合法预算下拒绝计数恒为 0，且不改变构建结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RevisionBudgetProbe {
    /// 候选定义解析尝试：复用或新建候选定义的次数。
    pub candidate_definition_attempts: usize,
    /// 段定义解析尝试：复用或新建段定义的次数。
    pub segment_definition_attempts: usize,
    /// 关系定义解析尝试：复用或新建关系定义的次数。
    pub relation_definition_attempts: usize,
    /// 未命中既有定义、进入新建路径的次数（含最终被容量拒绝的那一次）。
    pub definition_inserts_attempted: usize,
    /// 因定义数或池引用超限而被拒绝的新建尝试数；合法预算下为 0。
    pub definition_insert_rejections: usize,
    /// 定义检查尝试数（含被拒绝的那一次）。
    pub definition_check_attempts: usize,
    /// 因检查预算耗尽而被拒绝的检查尝试数；合法预算下为 0。
    pub definition_check_rejections: usize,
}

impl RevisionBudgetProbe {
    fn accumulate(&mut self, other: Self) {
        self.candidate_definition_attempts += other.candidate_definition_attempts;
        self.segment_definition_attempts += other.segment_definition_attempts;
        self.relation_definition_attempts += other.relation_definition_attempts;
        self.definition_inserts_attempted += other.definition_inserts_attempted;
        self.definition_insert_rejections += other.definition_insert_rejections;
        self.definition_check_attempts += other.definition_check_attempts;
        self.definition_check_rejections += other.definition_check_rejections;
    }
}

/// 一次查询的重放与物化计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct QueryUsage {
    pub replayed_batches: usize,
    pub materialized_segments: usize,
    pub reference_slots: usize,
    pub work: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Interrupted {
        covered: Option<BatchKey>,
        at: BatchKey,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotVisibleReason {
    FutureFact,
    NotYetOrganized,
}

/// 稳定选择锚点：来源域＋不可变事实，不使用段 ID 或列表序号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionAnchor {
    pub source_id: String,
    pub fact_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "resolution", rename_all = "snake_case")]
pub enum SelectionResolution {
    Found {
        segment: String,
    },
    Replaced {
        previous_segment: String,
        previous_definition: String,
        segment: String,
    },
    Ambiguous {
        segments: Vec<String>,
    },
    NotVisible {
        reason: NotVisibleReason,
    },
    NotFound,
}

#[derive(Debug, thiserror::Error)]
pub enum RevisionError {
    #[error(transparent)]
    Segment(#[from] SegmentError),
    #[error("修订日志身份不一致")]
    IdentityMismatch,
    #[error("定义引用无效：{0}")]
    BadReference(u32),
    #[error("日志条目乱序或重复")]
    EntryOutOfOrder,
    #[error("检查点校验失败")]
    CheckpointRejected,
    #[error("查询预算超限：{0}")]
    QueryBudgetExceeded(&'static str),
    #[error("输入批次键无效")]
    InvalidBatch,
    #[error("定义池损坏")]
    CorruptPool,
}

// ---------------------------------------------------------------------------
// 定义内容与池
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
struct CandidateContent {
    id: String,
    themes: Vec<EvidenceTheme>,
    phase: Phase,
    subject: String,
    anchor: Anchor,
    core_samples: Vec<String>,
    core_facts: Vec<String>,
    support_facts: Vec<String>,
    recompute_facts: Vec<String>,
    context_samples: Vec<String>,
    context_facts: Vec<String>,
    support: Vec<SupportInterval>,
    targets: Vec<String>,
    sources: Vec<String>,
    status: SampleStatus,
}

impl CandidateContent {
    fn from_candidate(candidate: &Candidate) -> Self {
        Self {
            id: candidate.id.clone(),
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
        }
    }

    fn matches(&self, candidate: &Candidate) -> bool {
        self.id == candidate.id
            && self.themes == candidate.themes
            && self.phase == candidate.phase
            && self.subject == candidate.subject
            && self.anchor == candidate.anchor
            && self.core_samples == candidate.core_samples
            && self.core_facts == candidate.core_facts
            && self.support_facts == candidate.support_facts
            && self.recompute_facts == candidate.recompute_facts
            && self.context_samples == candidate.context_samples
            && self.context_facts == candidate.context_facts
            && self.support == candidate.support
            && self.targets == candidate.targets
            && self.sources == candidate.sources
            && self.status == candidate.status
    }

    fn to_candidate(&self) -> Candidate {
        Candidate {
            id: self.id.clone(),
            themes: self.themes.clone(),
            phase: self.phase,
            subject: self.subject.clone(),
            anchor: self.anchor.clone(),
            core_samples: self.core_samples.clone(),
            core_facts: self.core_facts.clone(),
            support_facts: self.support_facts.clone(),
            recompute_facts: self.recompute_facts.clone(),
            context_samples: self.context_samples.clone(),
            context_facts: self.context_facts.clone(),
            support: self.support.clone(),
            targets: self.targets.clone(),
            sources: self.sources.clone(),
            status: self.status,
            limitations: Vec::new(),
        }
    }

    fn reference_slots(&self) -> usize {
        self.core_samples.len()
            + self.core_facts.len()
            + self.support_facts.len()
            + self.recompute_facts.len()
            + self.context_samples.len()
            + self.context_facts.len()
            + self.targets.len()
            + self.sources.len()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct SegmentContent {
    id: String,
    themes: Vec<EvidenceTheme>,
    phase: Phase,
    subject: String,
    anchor: Anchor,
    core_samples: Vec<String>,
    core_facts: Vec<String>,
    support_facts: Vec<String>,
    recompute_facts: Vec<String>,
    context_samples: Vec<String>,
    context_facts: Vec<String>,
    support: Vec<SupportInterval>,
    targets: Vec<String>,
    sources: Vec<String>,
    status: SampleStatus,
    merged_from: Vec<String>,
}

impl SegmentContent {
    fn from_segment(segment: &Segment) -> Self {
        Self {
            id: segment.id.clone(),
            themes: segment.themes.clone(),
            phase: segment.phase,
            subject: segment.subject.clone(),
            anchor: segment.anchor.clone(),
            core_samples: segment.core_samples.clone(),
            core_facts: segment.core_facts.clone(),
            support_facts: segment.support_facts.clone(),
            recompute_facts: segment.recompute_facts.clone(),
            context_samples: segment.context_samples.clone(),
            context_facts: segment.context_facts.clone(),
            support: segment.support.clone(),
            targets: segment.targets.clone(),
            sources: segment.sources.clone(),
            status: segment.status,
            merged_from: segment.merged_from.clone(),
        }
    }

    fn matches(&self, segment: &Segment) -> bool {
        self.id == segment.id
            && self.themes == segment.themes
            && self.phase == segment.phase
            && self.subject == segment.subject
            && self.anchor == segment.anchor
            && self.core_samples == segment.core_samples
            && self.core_facts == segment.core_facts
            && self.support_facts == segment.support_facts
            && self.recompute_facts == segment.recompute_facts
            && self.context_samples == segment.context_samples
            && self.context_facts == segment.context_facts
            && self.support == segment.support
            && self.targets == segment.targets
            && self.sources == segment.sources
            && self.status == segment.status
            && self.merged_from == segment.merged_from
    }

    fn to_segment(&self) -> Segment {
        Segment {
            id: self.id.clone(),
            themes: self.themes.clone(),
            phase: self.phase,
            subject: self.subject.clone(),
            anchor: self.anchor.clone(),
            core_samples: self.core_samples.clone(),
            core_facts: self.core_facts.clone(),
            support_facts: self.support_facts.clone(),
            recompute_facts: self.recompute_facts.clone(),
            context_samples: self.context_samples.clone(),
            context_facts: self.context_facts.clone(),
            support: self.support.clone(),
            targets: self.targets.clone(),
            sources: self.sources.clone(),
            status: self.status,
            limitations: Vec::new(),
            importance: ImportanceState::Unevaluated,
            merged_from: self.merged_from.clone(),
        }
    }

    fn reference_slots(&self) -> usize {
        self.core_samples.len()
            + self.core_facts.len()
            + self.support_facts.len()
            + self.recompute_facts.len()
            + self.context_samples.len()
            + self.context_facts.len()
            + self.targets.len()
            + self.sources.len()
            + self.merged_from.len()
    }
}

#[derive(Debug, Clone)]
struct CandidateDef {
    content: CandidateContent,
}

impl CandidateDef {
    fn reference_slots(&self) -> usize {
        self.content.reference_slots()
    }
}

#[derive(Debug, Clone)]
struct SegmentDef {
    def_id: String,
    content: SegmentContent,
    first_visible: BatchKey,
}

impl SegmentDef {
    fn reference_slots(&self) -> usize {
        self.content.reference_slots()
    }
}

#[derive(Debug, Clone)]
struct RelationDef {
    relation: CandidateRelation,
}

impl RelationDef {
    fn reference_slots(&self) -> usize {
        self.relation.shared_samples.len() + self.relation.shared_facts.len() + 2
    }
}

#[derive(Debug, Default)]
struct DefinitionPool {
    candidates: Vec<CandidateDef>,
    candidate_index: HashMap<String, u32>,
    segments: Vec<SegmentDef>,
    segment_index: HashMap<String, u32>,
    relations: Vec<RelationDef>,
    relation_index: HashMap<String, u32>,
    refs: usize,
}

impl DefinitionPool {
    fn push_candidate(&mut self, content: CandidateContent, def_id: String) -> u32 {
        let index = self.candidates.len() as u32;
        // 定义内容引用 + 索引槽；索引槽也计入池预算，避免只统计内容引用。
        self.refs = self
            .refs
            .saturating_add(content.reference_slots())
            .saturating_add(1);
        self.candidate_index.insert(def_id, index);
        self.candidates.push(CandidateDef { content });
        index
    }

    fn push_segment(&mut self, content: SegmentContent, def_id: String, at: BatchKey) -> u32 {
        let index = self.segments.len() as u32;
        self.refs = self
            .refs
            .saturating_add(content.reference_slots())
            .saturating_add(1);
        self.segment_index.insert(def_id.clone(), index);
        self.segments.push(SegmentDef {
            def_id,
            content,
            first_visible: at,
        });
        index
    }

    fn push_relation(&mut self, relation: CandidateRelation, def_id: String) -> u32 {
        let index = self.relations.len() as u32;
        self.refs = self
            .refs
            .saturating_add(relation.shared_samples.len() + relation.shared_facts.len() + 3);
        self.relation_index.insert(def_id, index);
        self.relations.push(RelationDef { relation });
        index
    }
}

fn definition_id(prefix: &str, value: &impl Serialize) -> Result<String, RevisionError> {
    let bytes = serde_json::to_vec(value).map_err(|_| RevisionError::CorruptPool)?;
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
    Ok(format!("sha256:{}", hex_full(&hasher.finalize())))
}

fn hex_full(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// ---------------------------------------------------------------------------
// 差异计划
// ---------------------------------------------------------------------------

struct PendingCandidate {
    content: CandidateContent,
    def_id: String,
    planned: u32,
}

struct PendingSegment {
    content: SegmentContent,
    def_id: String,
    planned: u32,
}

struct PendingRelation {
    relation: CandidateRelation,
    def_id: String,
    planned: u32,
}

struct DiffPlan {
    at: BatchKey,
    changes: Vec<RevisionChange>,
    candidates: BTreeMap<String, u32>,
    segments: BTreeMap<String, u32>,
    relations_len: usize,
    pending_candidates: Vec<PendingCandidate>,
    pending_segments: Vec<PendingSegment>,
    pending_relations: Vec<PendingRelation>,
    checks: usize,
    candidate_successors: Vec<(u32, Option<u32>)>,
    segment_successors: Vec<(u32, Option<u32>)>,
}

enum DiffOutcome {
    Plan(Box<DiffPlan>, RevisionBudgetProbe),
    BudgetExceeded(RevisionBudgetProbe),
}

/// 批次计划中止：预算早停（整批回滚，不提交）或真正的错误。
#[derive(Debug)]
enum DiffAbort {
    Budget,
    Revision(RevisionError),
}

impl From<RevisionError> for DiffAbort {
    fn from(error: RevisionError) -> Self {
        Self::Revision(error)
    }
}

struct DiffBuilder<'a> {
    pool: &'a DefinitionPool,
    budget: &'a RevisionBudget,
    existing_checks: usize,
    pending_candidates: Vec<PendingCandidate>,
    pending_segments: Vec<PendingSegment>,
    pending_relations: Vec<PendingRelation>,
    new_candidate_index: HashMap<String, u32>,
    new_segment_index: HashMap<String, u32>,
    new_relation_index: HashMap<String, u32>,
    pending_refs: usize,
    checks: usize,
    probe: RevisionBudgetProbe,
}

impl<'a> DiffBuilder<'a> {
    fn new(pool: &'a DefinitionPool, budget: &'a RevisionBudget, existing_checks: usize) -> Self {
        Self {
            pool,
            budget,
            existing_checks,
            pending_candidates: Vec::new(),
            pending_segments: Vec::new(),
            pending_relations: Vec::new(),
            new_candidate_index: HashMap::new(),
            new_segment_index: HashMap::new(),
            new_relation_index: HashMap::new(),
            pending_refs: 0,
            checks: 0,
            probe: RevisionBudgetProbe::default(),
        }
    }

    /// 消耗一次定义检查预算；与批次末尾判定同一条件，但超限时立即停。
    fn charge_check(&mut self) -> Result<(), DiffAbort> {
        self.probe.definition_check_attempts += 1;
        if self.existing_checks.saturating_add(self.checks) >= self.budget.max_definition_checks {
            self.probe.definition_check_rejections += 1;
            return Err(DiffAbort::Budget);
        }
        self.checks += 1;
        Ok(())
    }

    /// 新建定义前的容量与引用槽核验；`planned` 是插入前的池内定义数。
    ///
    /// 只有内容身份核验未命中既有定义时才调用，因此预算已满时复用／幂等不会被误拒。
    fn reserve_definition(
        &mut self,
        planned: usize,
        limit: usize,
        slots: usize,
    ) -> Result<(), DiffAbort> {
        self.probe.definition_inserts_attempted += 1;
        let refs_after = self
            .pool
            .refs
            .saturating_add(self.pending_refs)
            .saturating_add(slots);
        if planned >= limit || refs_after > self.budget.max_pool_refs {
            self.probe.definition_insert_rejections += 1;
            return Err(DiffAbort::Budget);
        }
        self.pending_refs = self.pending_refs.saturating_add(slots);
        Ok(())
    }

    fn candidate_definition(&mut self, candidate: &Candidate) -> Result<u32, DiffAbort> {
        self.probe.candidate_definition_attempts += 1;
        let content = CandidateContent::from_candidate(candidate);
        let def_id = definition_id("wbr.analysis.revision.candidate.1|", &content)?;
        if let Some(index) = self.pool.candidate_index.get(&def_id) {
            return Ok(*index);
        }
        if let Some(index) = self.new_candidate_index.get(&def_id) {
            return Ok(*index);
        }
        let planned = self.pool.candidates.len() + self.pending_candidates.len();
        self.reserve_definition(
            planned,
            self.budget.max_candidate_defs,
            content.reference_slots().saturating_add(1),
        )?;
        let planned = planned as u32;
        self.new_candidate_index.insert(def_id.clone(), planned);
        self.pending_candidates.push(PendingCandidate {
            content,
            def_id,
            planned,
        });
        Ok(planned)
    }

    fn segment_definition(&mut self, segment: &Segment) -> Result<u32, DiffAbort> {
        self.probe.segment_definition_attempts += 1;
        let content = SegmentContent::from_segment(segment);
        let def_id = definition_id("wbr.analysis.revision.segment.1|", &content)?;
        if let Some(index) = self.pool.segment_index.get(&def_id) {
            return Ok(*index);
        }
        if let Some(index) = self.new_segment_index.get(&def_id) {
            return Ok(*index);
        }
        let planned = self.pool.segments.len() + self.pending_segments.len();
        self.reserve_definition(
            planned,
            self.budget.max_segment_defs,
            content.reference_slots().saturating_add(1),
        )?;
        let planned = planned as u32;
        self.new_segment_index.insert(def_id.clone(), planned);
        self.pending_segments.push(PendingSegment {
            content,
            def_id,
            planned,
        });
        Ok(planned)
    }

    fn relation_definition(&mut self, relation: &CandidateRelation) -> Result<u32, DiffAbort> {
        self.probe.relation_definition_attempts += 1;
        let def_id = definition_id("wbr.analysis.revision.relation.1|", relation)?;
        if let Some(index) = self.pool.relation_index.get(&def_id) {
            return Ok(*index);
        }
        if let Some(index) = self.new_relation_index.get(&def_id) {
            return Ok(*index);
        }
        let planned = self.pool.relations.len() + self.pending_relations.len();
        self.reserve_definition(
            planned,
            self.budget.max_relation_defs,
            relation
                .shared_samples
                .len()
                .saturating_add(relation.shared_facts.len())
                .saturating_add(3),
        )?;
        let planned = planned as u32;
        self.new_relation_index.insert(def_id.clone(), planned);
        self.pending_relations.push(PendingRelation {
            relation: relation.clone(),
            def_id,
            planned,
        });
        Ok(planned)
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_diff(
    pool: &DefinitionPool,
    previous_candidates: &BTreeMap<String, u32>,
    previous_segments: &BTreeMap<String, u32>,
    previous_relations_len: usize,
    current_candidates: &[Candidate],
    current_segments: &[Segment],
    current_relations: &[CandidateRelation],
    at: BatchKey,
    budget: &RevisionBudget,
    existing_checks: usize,
) -> Result<DiffOutcome, RevisionError> {
    if current_relations.len() < previous_relations_len {
        return Err(RevisionError::CorruptPool);
    }
    let mut builder = DiffBuilder::new(pool, budget, existing_checks);
    let result = plan_diff_inner(
        &mut builder,
        previous_candidates,
        previous_segments,
        previous_relations_len,
        current_candidates,
        current_segments,
        current_relations,
        at,
    );
    let probe = builder.probe;
    match result {
        Ok(plan) => Ok(DiffOutcome::Plan(Box::new(plan), probe)),
        Err(DiffAbort::Budget) => Ok(DiffOutcome::BudgetExceeded(probe)),
        Err(DiffAbort::Revision(error)) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_diff_inner(
    builder: &mut DiffBuilder<'_>,
    previous_candidates: &BTreeMap<String, u32>,
    previous_segments: &BTreeMap<String, u32>,
    previous_relations_len: usize,
    current_candidates: &[Candidate],
    current_segments: &[Segment],
    current_relations: &[CandidateRelation],
    at: BatchKey,
) -> Result<DiffPlan, DiffAbort> {
    let pool = builder.pool;
    let mut changes: Vec<RevisionChange> = Vec::new();
    let mut candidate_successors: Vec<(u32, Option<u32>)> = Vec::new();
    let mut segment_successors: Vec<(u32, Option<u32>)> = Vec::new();

    let mut next_candidates: BTreeMap<String, u32> = BTreeMap::new();
    let mut claimed_candidates: BTreeSet<u32> = BTreeSet::new();
    for candidate in current_candidates {
        builder.charge_check()?;
        if let Some(&previous) = previous_candidates.get(&candidate.id) {
            claimed_candidates.insert(previous);
            let def = pool
                .candidates
                .get(previous as usize)
                .ok_or(RevisionError::CorruptPool)?;
            if def.content.matches(candidate) {
                next_candidates.insert(candidate.id.clone(), previous);
            } else {
                let current = builder.candidate_definition(candidate)?;
                changes.push(RevisionChange::CandidateReplace {
                    previous,
                    current,
                    reason: candidate_reason(&def.content, candidate),
                });
                candidate_successors.push((previous, Some(current)));
                next_candidates.insert(candidate.id.clone(), current);
            }
        } else {
            let def = builder.candidate_definition(candidate)?;
            changes.push(RevisionChange::CandidateAdd { def });
            next_candidates.insert(candidate.id.clone(), def);
        }
    }
    for (id, previous) in previous_candidates {
        if !claimed_candidates.contains(previous) && !next_candidates.contains_key(id) {
            changes.push(RevisionChange::CandidateRemove {
                def: *previous,
                reason: ChangeReason::Retired,
            });
            candidate_successors.push((*previous, None));
        }
    }

    let current_ids: BTreeSet<&str> = current_segments
        .iter()
        .map(|segment| segment.id.as_str())
        .collect();
    let mut next_segments: BTreeMap<String, u32> = BTreeMap::new();
    let mut claimed_segments: BTreeSet<u32> = BTreeSet::new();
    for segment in current_segments {
        builder.charge_check()?;
        if let Some(&previous) = previous_segments.get(&segment.id) {
            claimed_segments.insert(previous);
            let def = pool
                .segments
                .get(previous as usize)
                .ok_or(RevisionError::CorruptPool)?;
            if def.content.matches(segment) {
                next_segments.insert(segment.id.clone(), previous);
            } else {
                let current = builder.segment_definition(segment)?;
                changes.push(RevisionChange::SegmentReplace {
                    previous,
                    current,
                    reason: segment_reason(&def.content, segment),
                });
                segment_successors.push((previous, Some(current)));
                next_segments.insert(segment.id.clone(), current);
            }
        } else {
            let mut receiving: Vec<u32> = Vec::new();
            for (id, index) in previous_segments {
                builder.charge_check()?;
                if !current_ids.contains(id.as_str())
                    && !claimed_segments.contains(index)
                    && !next_segments.contains_key(id.as_str())
                    && pool
                        .segments
                        .get(*index as usize)
                        .is_some_and(|def| segment_receives(&def.content, segment))
                {
                    receiving.push(*index);
                }
            }
            let current = builder.segment_definition(segment)?;
            if receiving.is_empty() {
                changes.push(RevisionChange::SegmentAdd { def: current });
            } else if receiving.len() == 1 {
                changes.push(RevisionChange::SegmentReplace {
                    previous: receiving[0],
                    current,
                    reason: ChangeReason::SupportExtended,
                });
                segment_successors.push((receiving[0], Some(current)));
            } else {
                let mut from = receiving.clone();
                from.sort_unstable();
                for _ in 0..from.len() {
                    builder.charge_check()?;
                }
                changes.push(RevisionChange::SegmentMerge {
                    from: from.clone(),
                    into: current,
                    reason: ChangeReason::ClusterMerged,
                });
                for previous in from {
                    segment_successors.push((previous, Some(current)));
                }
            }
            claimed_segments.extend(receiving);
            next_segments.insert(segment.id.clone(), current);
        }
    }
    for (id, previous) in previous_segments {
        if !claimed_segments.contains(previous) && !next_segments.contains_key(id) {
            changes.push(RevisionChange::SegmentRemove {
                def: *previous,
                reason: ChangeReason::Retired,
            });
            segment_successors.push((*previous, None));
        }
    }

    for relation in &current_relations[previous_relations_len..] {
        builder.charge_check()?;
        let def = builder.relation_definition(relation)?;
        changes.push(RevisionChange::RelationAdd { def });
    }

    // 防御性兜底：所有预算都已在消耗点前置核验；正常路径不会到这里。
    let over = builder.pool.candidates.len() + builder.pending_candidates.len()
        > builder.budget.max_candidate_defs
        || builder.pool.segments.len() + builder.pending_segments.len()
            > builder.budget.max_segment_defs
        || builder.pool.relations.len() + builder.pending_relations.len()
            > builder.budget.max_relation_defs
        || builder.pool.refs.saturating_add(builder.pending_refs) > builder.budget.max_pool_refs
        || builder.existing_checks.saturating_add(builder.checks)
            > builder.budget.max_definition_checks;
    if over {
        return Err(DiffAbort::Budget);
    }

    Ok(DiffPlan {
        at,
        changes,
        candidates: next_candidates,
        segments: next_segments,
        relations_len: current_relations.len(),
        pending_candidates: std::mem::take(&mut builder.pending_candidates),
        pending_segments: std::mem::take(&mut builder.pending_segments),
        pending_relations: std::mem::take(&mut builder.pending_relations),
        checks: builder.checks,
        candidate_successors,
        segment_successors,
    })
}

fn candidate_reason(old: &CandidateContent, new: &Candidate) -> ChangeReason {
    if old.themes != new.themes {
        ChangeReason::ThemeUnion
    } else if old.anchor != new.anchor {
        ChangeReason::AnchorAdvanced
    } else if old.core_samples != new.core_samples
        || old.core_facts != new.core_facts
        || old.support != new.support
        || old.support_facts != new.support_facts
        || old.recompute_facts != new.recompute_facts
    {
        ChangeReason::SupportExtended
    } else if old.context_samples != new.context_samples || old.context_facts != new.context_facts {
        ChangeReason::ContextAttached
    } else if old.targets != new.targets || old.sources != new.sources {
        ChangeReason::ObjectsChanged
    } else if old.status != new.status {
        ChangeReason::StatusChanged
    } else {
        ChangeReason::SupportExtended
    }
}

fn segment_reason(old: &SegmentContent, new: &Segment) -> ChangeReason {
    if old.themes != new.themes {
        ChangeReason::ThemeUnion
    } else if old.anchor != new.anchor {
        ChangeReason::AnchorAdvanced
    } else if old.core_samples != new.core_samples
        || old.core_facts != new.core_facts
        || old.support != new.support
        || old.support_facts != new.support_facts
        || old.recompute_facts != new.recompute_facts
        || old.merged_from != new.merged_from
    {
        ChangeReason::SupportExtended
    } else if old.context_samples != new.context_samples || old.context_facts != new.context_facts {
        ChangeReason::ContextAttached
    } else if old.targets != new.targets || old.sources != new.sources {
        ChangeReason::ObjectsChanged
    } else if old.status != new.status {
        ChangeReason::StatusChanged
    } else {
        ChangeReason::SupportExtended
    }
}

/// 旧段的核心集合被新段包含，且主体、阶段、主题兼容。
fn segment_receives(old: &SegmentContent, new: &Segment) -> bool {
    old.subject == new.subject
        && old.phase == new.phase
        && old
            .themes
            .iter()
            .any(|theme| new.themes.iter().any(|candidate| candidate == theme))
        && contains_all(&new.core_samples, &old.core_samples)
        && contains_all(&new.core_facts, &old.core_facts)
}

fn contains_all(haystack: &[String], needles: &[String]) -> bool {
    needles.iter().all(|needle| haystack.contains(needle))
}

type CommittedPlan = (
    Vec<RevisionChange>,
    BTreeMap<String, u32>,
    BTreeMap<String, u32>,
    usize,
);

fn commit_plan(log: &mut RevisionLog, plan: DiffPlan) -> Result<CommittedPlan, RevisionError> {
    let DiffPlan {
        at,
        changes,
        candidates,
        segments,
        relations_len,
        pending_candidates,
        pending_segments,
        pending_relations,
        checks,
        candidate_successors,
        segment_successors,
    } = plan;
    for pending in pending_candidates {
        let index = log.pool.candidates.len() as u32;
        if index != pending.planned {
            return Err(RevisionError::CorruptPool);
        }
        log.pool.push_candidate(pending.content, pending.def_id);
    }
    for pending in pending_segments {
        let index = log.pool.segments.len() as u32;
        if index != pending.planned {
            return Err(RevisionError::CorruptPool);
        }
        let index = log.pool.push_segment(pending.content, pending.def_id, at);
        let facts = log.pool.segments[index as usize].content.core_facts.clone();
        for fact in facts {
            log.fact_segments.entry(fact).or_default().push(index);
        }
    }
    for pending in pending_relations {
        let index = log.pool.relations.len() as u32;
        if index != pending.planned {
            return Err(RevisionError::CorruptPool);
        }
        log.pool.push_relation(pending.relation, pending.def_id);
    }
    for (from, to) in candidate_successors {
        log.candidate_successors.insert(from, to);
    }
    for (from, to) in segment_successors {
        log.segment_successors.insert(from, to);
    }
    log.usage.definition_checks = log.usage.definition_checks.saturating_add(checks);
    Ok((changes, candidates, segments, relations_len))
}

// ---------------------------------------------------------------------------
// 重放状态
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct ReplayState {
    candidates: BTreeMap<String, u32>,
    segments: BTreeMap<String, u32>,
    relations: BTreeSet<u32>,
    meta: Option<StateMeta>,
    committed: Option<BatchKey>,
    entry_index: usize,
    work: usize,
}

impl ReplayState {
    fn apply(
        &mut self,
        pool: &DefinitionPool,
        entry: &RevisionEntry,
        budget: &RevisionQueryBudget,
    ) -> Result<(), RevisionError> {
        if let Some(committed) = self.committed
            && entry.at <= committed
        {
            return Err(RevisionError::EntryOutOfOrder);
        }
        for change in &entry.changes {
            self.work = self.work.saturating_add(1);
            if self.work > budget.max_work {
                return Err(RevisionError::QueryBudgetExceeded("work"));
            }
            match change {
                RevisionChange::CandidateAdd { def } => {
                    let candidate = pool
                        .candidates
                        .get(*def as usize)
                        .ok_or(RevisionError::BadReference(*def))?;
                    if self.candidates.contains_key(&candidate.content.id) {
                        return Err(RevisionError::BadReference(*def));
                    }
                    self.candidates.insert(candidate.content.id.clone(), *def);
                }
                RevisionChange::CandidateReplace {
                    previous, current, ..
                } => {
                    let previous_def = pool
                        .candidates
                        .get(*previous as usize)
                        .ok_or(RevisionError::BadReference(*previous))?;
                    let current_def = pool
                        .candidates
                        .get(*current as usize)
                        .ok_or(RevisionError::BadReference(*current))?;
                    if previous_def.content.id != current_def.content.id {
                        return Err(RevisionError::BadReference(*current));
                    }
                    if self.candidates.get(&previous_def.content.id) != Some(previous) {
                        return Err(RevisionError::BadReference(*previous));
                    }
                    self.candidates
                        .insert(previous_def.content.id.clone(), *current);
                }
                RevisionChange::CandidateRemove { def, .. } => {
                    let candidate = pool
                        .candidates
                        .get(*def as usize)
                        .ok_or(RevisionError::BadReference(*def))?;
                    if self.candidates.remove(&candidate.content.id) != Some(*def) {
                        return Err(RevisionError::BadReference(*def));
                    }
                }
                RevisionChange::SegmentAdd { def } => {
                    let segment = pool
                        .segments
                        .get(*def as usize)
                        .ok_or(RevisionError::BadReference(*def))?;
                    if self.segments.contains_key(&segment.content.id) {
                        return Err(RevisionError::BadReference(*def));
                    }
                    self.segments.insert(segment.content.id.clone(), *def);
                }
                RevisionChange::SegmentReplace {
                    previous, current, ..
                } => {
                    let previous_def = pool
                        .segments
                        .get(*previous as usize)
                        .ok_or(RevisionError::BadReference(*previous))?;
                    let current_def = pool
                        .segments
                        .get(*current as usize)
                        .ok_or(RevisionError::BadReference(*current))?;
                    if previous_def.content.id == current_def.content.id {
                        if self.segments.get(&previous_def.content.id) != Some(previous) {
                            return Err(RevisionError::BadReference(*previous));
                        }
                        self.segments
                            .insert(previous_def.content.id.clone(), *current);
                    } else {
                        if self.segments.remove(&previous_def.content.id) != Some(*previous) {
                            return Err(RevisionError::BadReference(*previous));
                        }
                        if !contains_all(
                            &current_def.content.core_samples,
                            &previous_def.content.core_samples,
                        ) || !contains_all(
                            &current_def.content.core_facts,
                            &previous_def.content.core_facts,
                        ) {
                            return Err(RevisionError::BadReference(*current));
                        }
                        if self.segments.contains_key(&current_def.content.id) {
                            return Err(RevisionError::BadReference(*current));
                        }
                        self.segments
                            .insert(current_def.content.id.clone(), *current);
                    }
                }
                RevisionChange::SegmentMerge { from, into, .. } => {
                    let into_def = pool
                        .segments
                        .get(*into as usize)
                        .ok_or(RevisionError::BadReference(*into))?;
                    if from.is_empty() {
                        return Err(RevisionError::BadReference(*into));
                    }
                    for previous in from {
                        let def = pool
                            .segments
                            .get(*previous as usize)
                            .ok_or(RevisionError::BadReference(*previous))?;
                        if self.segments.remove(&def.content.id) != Some(*previous) {
                            return Err(RevisionError::BadReference(*previous));
                        }
                    }
                    if self.segments.contains_key(&into_def.content.id) {
                        return Err(RevisionError::BadReference(*into));
                    }
                    self.segments.insert(into_def.content.id.clone(), *into);
                }
                RevisionChange::SegmentRemove { def, .. } => {
                    let segment = pool
                        .segments
                        .get(*def as usize)
                        .ok_or(RevisionError::BadReference(*def))?;
                    if self.segments.remove(&segment.content.id) != Some(*def) {
                        return Err(RevisionError::BadReference(*def));
                    }
                }
                RevisionChange::RelationAdd { def } => {
                    if pool.relations.get(*def as usize).is_none() {
                        return Err(RevisionError::BadReference(*def));
                    }
                    self.relations.insert(*def);
                }
            }
        }
        self.meta = Some(entry.meta);
        self.committed = Some(entry.at);
        self.entry_index += 1;
        Ok(())
    }

    fn reference_slots(&self, pool: &DefinitionPool) -> usize {
        let mut slots = 0usize;
        for index in self.candidates.values() {
            if let Some(def) = pool.candidates.get(*index as usize) {
                slots = slots.saturating_add(def.reference_slots());
            }
        }
        for index in self.segments.values() {
            if let Some(def) = pool.segments.get(*index as usize) {
                slots = slots.saturating_add(def.reference_slots());
            }
        }
        for index in &self.relations {
            if let Some(def) = pool.relations.get(*index as usize) {
                slots = slots.saturating_add(def.reference_slots());
            }
        }
        slots
    }

    fn checkpoint_refs(&self) -> usize {
        self.candidates.len() + self.segments.len() + self.relations.len() + 1
    }
}

#[derive(Debug, Clone)]
struct Checkpoint {
    entry_index: usize,
    prefix: BatchKey,
    refs: usize,
    state: ReplayState,
    state_digest: String,
}

fn replay_state_digest(state: &ReplayState) -> String {
    let mut hasher = Sha256::new();
    for (id, index) in &state.candidates {
        hasher.update((id.len() as u64).to_le_bytes());
        hasher.update(id.as_bytes());
        hasher.update(index.to_le_bytes());
    }
    hasher.update([0xff]);
    for (id, index) in &state.segments {
        hasher.update((id.len() as u64).to_le_bytes());
        hasher.update(id.as_bytes());
        hasher.update(index.to_le_bytes());
    }
    hasher.update([0xfe]);
    for index in &state.relations {
        hasher.update(index.to_le_bytes());
    }
    if let Some(meta) = state.meta {
        for value in [
            meta.examined_samples,
            meta.batches,
            meta.build_checks,
            meta.context_checks,
            meta.relation_checks,
        ] {
            hasher.update((value as u64).to_le_bytes());
        }
        hasher.update(meta.span_exceeded.to_le_bytes());
    }
    if let Some(at) = state.committed {
        hasher.update(at.t_s().to_bits().to_le_bytes());
        hasher.update(at.record_index().to_le_bytes());
    }
    hasher.update((state.entry_index as u64).to_le_bytes());
    format!("sha256:{}", hex_full(&hasher.finalize()))
}

fn compute_content_id(
    identity: &RevisionIdentity,
    budget: &RevisionBudget,
    entries: &[RevisionEntry],
    pool: &DefinitionPool,
) -> Result<String, RevisionError> {
    let mut hasher = Sha256::new();
    hasher.update(REVISION_VERSION.as_bytes());
    hasher.update(identity.fingerprint().as_bytes());
    hasher.update(format!("{budget:?}").as_bytes());
    let bytes = serde_json::to_vec(entries).map_err(|_| RevisionError::CorruptPool)?;
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
    for def in &pool.candidates {
        hasher.update(def.content.id.as_bytes());
    }
    for def in &pool.segments {
        hasher.update(def.def_id.as_bytes());
        hasher.update(def.content.id.as_bytes());
    }
    for def in &pool.relations {
        hasher.update(def.relation.left.as_bytes());
        hasher.update(def.relation.right.as_bytes());
        for sample in &def.relation.shared_samples {
            hasher.update(sample.as_bytes());
        }
        for fact in &def.relation.shared_facts {
            hasher.update(fact.as_bytes());
        }
    }
    Ok(format!("sha256:{}", hex_full(&hasher.finalize())))
}

// ---------------------------------------------------------------------------
// 日志
// ---------------------------------------------------------------------------

pub struct RevisionLog {
    identity: RevisionIdentity,
    budget: RevisionBudget,
    entries: Arc<[RevisionEntry]>,
    pool: DefinitionPool,
    candidate_successors: HashMap<u32, Option<u32>>,
    segment_successors: HashMap<u32, Option<u32>>,
    fact_batches: HashMap<String, BatchKey>,
    fact_segments: HashMap<String, Vec<u32>>,
    checkpoints: Vec<Checkpoint>,
    covered: Option<BatchKey>,
    interrupted_at: Option<BatchKey>,
    complete: bool,
    diagnostics: Vec<RevisionDiagnostic>,
    usage: RevisionUsage,
    probe: RevisionBudgetProbe,
    fingerprint: String,
    content_id: String,
}

impl RevisionLog {
    fn empty(identity: RevisionIdentity, budget: RevisionBudget) -> Self {
        let fingerprint = identity.fingerprint();
        Self {
            identity,
            budget,
            entries: Arc::from(Vec::<RevisionEntry>::new()),
            pool: DefinitionPool::default(),
            candidate_successors: HashMap::new(),
            segment_successors: HashMap::new(),
            fact_batches: HashMap::new(),
            fact_segments: HashMap::new(),
            checkpoints: Vec::new(),
            covered: None,
            interrupted_at: None,
            complete: true,
            diagnostics: Vec::new(),
            usage: RevisionUsage::default(),
            probe: RevisionBudgetProbe::default(),
            fingerprint,
            content_id: String::new(),
        }
    }

    /// 按通知批次构建整份日志；构建中断是合法状态，错误引用等一律 fail-closed。
    pub fn build(
        input: &VerifiedInput,
        derivation: &Derivation,
        parameters: Option<&MergeParameters>,
        budget: &RevisionBudget,
    ) -> Result<Self, RevisionError> {
        let identity = RevisionIdentity::from_input(input, parameters);
        let mut log = RevisionLog::empty(identity, *budget);
        log.fact_batches = build_fact_batches(input)?;
        let max_prefix = last_prefix(input)?;
        let mut builder =
            SegmentBuilder::new(input, derivation, max_prefix, parameters, &budget.segment)?;
        let mut previous_candidates: BTreeMap<String, u32> = BTreeMap::new();
        let mut previous_segments: BTreeMap<String, u32> = BTreeMap::new();
        let mut previous_relations_len = 0usize;
        let mut state = ReplayState::default();
        let mut entries: Vec<RevisionEntry> = Vec::new();
        loop {
            if entries.len() >= budget.max_entries || entries.len() >= budget.max_build_batches {
                log.interrupted_at = builder.next_batch();
                log.diagnostics.push(RevisionDiagnostic {
                    code: RevisionDiagnosticCode::LogBudgetTruncated,
                    count: 1,
                });
                break;
            }
            match builder.step()? {
                BuilderStep::Finished => break,
                BuilderStep::Truncated(batch) => {
                    log.interrupted_at = Some(batch);
                    log.diagnostics.push(RevisionDiagnostic {
                        code: RevisionDiagnosticCode::SegmentBudgetTruncated,
                        count: 1,
                    });
                    break;
                }
                BuilderStep::Committed(batch) => {
                    let outcome = plan_diff(
                        &log.pool,
                        &previous_candidates,
                        &previous_segments,
                        previous_relations_len,
                        builder.candidates(),
                        builder.segments(),
                        builder.relations(),
                        batch,
                        budget,
                        log.usage.definition_checks,
                    )?;
                    let plan = match outcome {
                        DiffOutcome::BudgetExceeded(probe) => {
                            log.probe.accumulate(probe);
                            log.interrupted_at = Some(batch);
                            log.diagnostics.push(RevisionDiagnostic {
                                code: RevisionDiagnosticCode::DefinitionBudgetTruncated,
                                count: 1,
                            });
                            break;
                        }
                        DiffOutcome::Plan(plan, probe) => {
                            log.probe.accumulate(probe);
                            *plan
                        }
                    };
                    let (changes, next_candidates, next_segments, next_relations_len) =
                        commit_plan(&mut log, plan)?;
                    previous_candidates = next_candidates;
                    previous_segments = next_segments;
                    previous_relations_len = next_relations_len;
                    let entry = RevisionEntry {
                        at: batch,
                        changes,
                        meta: builder.meta().into(),
                    };
                    state.apply(&log.pool, &entry, &RevisionQueryBudget::default())?;
                    entries.push(entry);
                    if budget.checkpoint_every_batches > 0
                        && budget.max_checkpoints > 0
                        && entries
                            .len()
                            .is_multiple_of(budget.checkpoint_every_batches)
                    {
                        let refs = state.checkpoint_refs();
                        let mut total: usize = log.checkpoints.iter().map(|item| item.refs).sum();
                        while !log.checkpoints.is_empty()
                            && total.saturating_add(refs) > budget.max_checkpoint_refs
                        {
                            let removed = log.checkpoints.remove(0);
                            total = total.saturating_sub(removed.refs);
                        }
                        if log.checkpoints.len() < budget.max_checkpoints
                            && total.saturating_add(refs) <= budget.max_checkpoint_refs
                            && let Some(prefix) = state.committed
                        {
                            log.checkpoints.push(Checkpoint {
                                entry_index: state.entry_index,
                                prefix,
                                refs,
                                state: state.clone(),
                                state_digest: replay_state_digest(&state),
                            });
                        }
                    }
                }
            }
        }
        log.covered = state.committed;
        log.complete = log.interrupted_at.is_none();
        log.usage.entries = entries.len();
        log.usage.committed_batches = entries.len();
        log.usage.candidate_defs = log.pool.candidates.len();
        log.usage.segment_defs = log.pool.segments.len();
        log.usage.relation_defs = log.pool.relations.len();
        log.usage.pool_refs = log.pool.refs;
        log.usage.checkpoints = log.checkpoints.len();
        log.usage.checkpoint_refs = log.checkpoints.iter().map(|item| item.refs).sum();
        log.entries = Arc::from(entries);
        log.content_id = compute_content_id(&log.identity, &log.budget, &log.entries, &log.pool)?;
        Ok(log)
    }

    pub fn identity(&self) -> &RevisionIdentity {
        &self.identity
    }

    pub fn entries(&self) -> &[RevisionEntry] {
        &self.entries
    }

    pub fn covered_through(&self) -> Option<BatchKey> {
        self.covered
    }

    pub fn interrupted_at(&self) -> Option<BatchKey> {
        self.interrupted_at
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    pub fn diagnostics(&self) -> &[RevisionDiagnostic] {
        &self.diagnostics
    }

    pub fn usage(&self) -> RevisionUsage {
        self.usage
    }

    /// 构建期间真实发生的定义尝试计数；诊断用，不进入身份与 wire。
    pub fn budget_probe(&self) -> RevisionBudgetProbe {
        self.probe
    }

    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// 构建内容身份：身份＋预算＋条目与定义池摘要；同内容同预算重构建可复用视图。
    pub fn content_id(&self) -> &str {
        &self.content_id
    }

    /// 校验输入／派生与日志身份一致；查询不得跨日志或跨来源。
    pub fn validate_input(
        &self,
        input: &VerifiedInput,
        derivation: &Derivation,
    ) -> Result<(), RevisionError> {
        if input.source_id() != self.identity.source_id
            || input.input_digest() != self.identity.input_digest
            || input.source_id() != derivation.source_id()
            || input.input_digest() != derivation.input_digest()
            || input.self_object_id() != derivation.self_object_id()
            || input.recorded_end_s().to_bits() != derivation.recorded_end_s().to_bits()
            || input.result_available_at() != derivation.result_available_at()
        {
            return Err(RevisionError::IdentityMismatch);
        }
        Ok(())
    }

    /// 应用日志事件并按前缀物化；P 可在任意两个通知批次之间。
    pub fn view_at(
        &self,
        input: &VerifiedInput,
        derivation: &Derivation,
        prefix: BatchKey,
        budget: &RevisionQueryBudget,
    ) -> Result<RevisionView, RevisionError> {
        self.validate_input(input, derivation)?;
        let interrupted = self.interrupted_at.filter(|at| prefix >= *at);
        let target = if interrupted.is_some() {
            self.entries.len()
        } else {
            self.entry_target(prefix)
        };
        let checkpoint = self.checkpoint_before(target)?;
        let start_index = checkpoint.map_or(0, |item| item.entry_index);
        if target.saturating_sub(start_index) > budget.max_replay_batches {
            return Err(RevisionError::QueryBudgetExceeded("replay_batches"));
        }
        let mut state = checkpoint.map_or_else(ReplayState::default, |item| item.state.clone());
        // 查询开销只计本次重放，不把检查点里累计的历史计数混入。
        state.work = 0;
        for entry in &self.entries[start_index..target] {
            state.apply(&self.pool, entry, budget)?;
        }
        let materialized = state.segments.len();
        if materialized > budget.max_materialized_segments {
            return Err(RevisionError::QueryBudgetExceeded("materialized_segments"));
        }
        let reference_slots = state.reference_slots(&self.pool);
        if reference_slots > budget.max_reference_slots {
            return Err(RevisionError::QueryBudgetExceeded("reference_slots"));
        }
        let work = state
            .work
            .saturating_add(state.candidates.len())
            .saturating_add(materialized)
            .saturating_add(state.relations.len());
        if work > budget.max_work {
            return Err(RevisionError::QueryBudgetExceeded("work"));
        }
        let mut candidates = Vec::with_capacity(state.candidates.len());
        for index in state.candidates.values() {
            candidates.push(
                self.pool
                    .candidates
                    .get(*index as usize)
                    .ok_or(RevisionError::CorruptPool)?
                    .content
                    .to_candidate(),
            );
        }
        let mut segments = Vec::with_capacity(materialized);
        for index in state.segments.values() {
            segments.push(
                self.pool
                    .segments
                    .get(*index as usize)
                    .ok_or(RevisionError::CorruptPool)?
                    .content
                    .to_segment(),
            );
        }
        let mut relations = Vec::with_capacity(state.relations.len());
        for index in &state.relations {
            relations.push(
                self.pool
                    .relations
                    .get(*index as usize)
                    .ok_or(RevisionError::CorruptPool)?
                    .relation
                    .clone(),
            );
        }
        let meta = state.meta.unwrap_or_default();
        let set = assemble_parts(
            input,
            derivation,
            prefix,
            self.identity.parameters,
            &self.budget.segment,
            state.committed,
            // 日志构建中断由 `Completeness` 表达；不向组诊断写入“该前缀预算截断”，
            // 否则会与截至已覆盖前缀的独立组织结果不一致。
            None,
            derivation.truncated_at(),
            AssemblyParts {
                candidates,
                segments,
                relations,
                examined_samples: meta.examined_samples,
                batches: meta.batches,
                build_checks: meta.build_checks,
                context_checks: meta.context_checks,
                relation_checks: meta.relation_checks,
                span_exceeded: meta.span_exceeded,
            },
        )?;
        let completeness = match interrupted {
            Some(at) => Completeness::Interrupted {
                covered: self.covered,
                at,
            },
            None => Completeness::Complete,
        };
        Ok(RevisionView {
            set: Arc::new(set),
            prefix,
            committed: state.committed,
            completeness,
            active_segments: state.segments,
            entries: Arc::clone(&self.entries),
            range: 0..state.entry_index,
            fingerprint: self.fingerprint.clone(),
            content_id: self.content_id.clone(),
            usage: QueryUsage {
                replayed_batches: target.saturating_sub(start_index),
                materialized_segments: materialized,
                reference_slots,
                work,
            },
        })
    }

    fn entry_target(&self, prefix: BatchKey) -> usize {
        let mut low = 0usize;
        let mut high = self.entries.len();
        while low < high {
            let middle = (low + high) / 2;
            if self.entries[middle].at <= prefix {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    fn checkpoint_before(&self, target: usize) -> Result<Option<&Checkpoint>, RevisionError> {
        let mut best: Option<&Checkpoint> = None;
        for checkpoint in &self.checkpoints {
            if checkpoint.entry_index <= target
                && best.is_none_or(|item| checkpoint.entry_index > item.entry_index)
            {
                best = Some(checkpoint);
            }
        }
        let Some(checkpoint) = best else {
            return Ok(None);
        };
        if checkpoint.entry_index > self.entries.len()
            || checkpoint.entry_index != checkpoint.state.entry_index
            || checkpoint.refs != checkpoint.state.checkpoint_refs()
            || checkpoint.state.committed != Some(checkpoint.prefix)
            || checkpoint.state_digest != replay_state_digest(&checkpoint.state)
            || checkpoint.entry_index > 0
                && self.entries[checkpoint.entry_index - 1].at != checkpoint.prefix
        {
            return Err(RevisionError::CheckpointRejected);
        }
        Ok(Some(checkpoint))
    }

    /// 用稳定事实锚点定位当前段；前次定义必须来自本日志退役链。
    pub fn resolve(
        &self,
        view: &RevisionView,
        anchor: &SelectionAnchor,
        budget: &RevisionQueryBudget,
    ) -> Result<SelectionResolution, RevisionError> {
        if view.fingerprint != self.fingerprint
            || view.fingerprint != self.identity.fingerprint()
            || view.content_id != self.content_id
        {
            return Err(RevisionError::IdentityMismatch);
        }
        if anchor.source_id != self.identity.source_id {
            return Err(RevisionError::IdentityMismatch);
        }
        let mut work = 0usize;
        let Some(fact_at) = self.fact_batches.get(&anchor.fact_id) else {
            return Ok(SelectionResolution::NotFound);
        };
        if *fact_at > view.prefix {
            return Ok(SelectionResolution::NotVisible {
                reason: NotVisibleReason::FutureFact,
            });
        }
        let mut current: Vec<(String, u32)> = Vec::new();
        for segment in view.set.segments() {
            work = work.saturating_add(1);
            if work > budget.max_work {
                return Err(RevisionError::QueryBudgetExceeded("work"));
            }
            if segment
                .core_facts
                .iter()
                .any(|fact| fact == &anchor.fact_id)
                && let Some(index) = view.active_segments.get(&segment.id)
            {
                current.push((segment.id.clone(), *index));
            }
        }
        if current.len() > 1 {
            return Ok(SelectionResolution::Ambiguous {
                segments: current.into_iter().map(|(id, _)| id).collect(),
            });
        }
        if let Some((segment_id, index)) = current.into_iter().next() {
            let previous =
                self.previous_definition(&anchor.fact_id, index, view.prefix, &mut work, budget)?;
            return Ok(match previous {
                Some((previous_segment, previous_definition)) => SelectionResolution::Replaced {
                    previous_segment,
                    previous_definition,
                    segment: segment_id,
                },
                None => SelectionResolution::Found {
                    segment: segment_id,
                },
            });
        }
        Ok(SelectionResolution::NotVisible {
            reason: NotVisibleReason::NotYetOrganized,
        })
    }

    fn previous_definition(
        &self,
        fact_id: &str,
        current: u32,
        prefix: BatchKey,
        work: &mut usize,
        budget: &RevisionQueryBudget,
    ) -> Result<Option<(String, String)>, RevisionError> {
        let Some(indexes) = self.fact_segments.get(fact_id) else {
            return Ok(None);
        };
        let mut best: Option<(BatchKey, String, String)> = None;
        for index in indexes {
            *work = work.saturating_add(1);
            if *work > budget.max_work {
                return Err(RevisionError::QueryBudgetExceeded("work"));
            }
            if *index == current {
                continue;
            }
            let Some(def) = self.pool.segments.get(*index as usize) else {
                continue;
            };
            if def.first_visible > prefix {
                continue;
            }
            if !self.reaches(*index, current, work, budget)? {
                continue;
            }
            let candidate = (
                def.first_visible,
                def.def_id.clone(),
                def.content.id.clone(),
            );
            if best.as_ref().is_none_or(|item| candidate.0 > item.0) {
                best = Some(candidate);
            }
        }
        Ok(best.map(|(_, definition, segment)| (segment, definition)))
    }

    fn reaches(
        &self,
        from: u32,
        target: u32,
        work: &mut usize,
        budget: &RevisionQueryBudget,
    ) -> Result<bool, RevisionError> {
        let mut cursor = Some(from);
        let mut steps = 0usize;
        while let Some(current) = cursor {
            if current == target {
                return Ok(true);
            }
            *work = work.saturating_add(1);
            if *work > budget.max_work {
                return Err(RevisionError::QueryBudgetExceeded("work"));
            }
            match self.segment_successors.get(&current) {
                Some(Some(next)) => cursor = Some(*next),
                Some(None) | None => return Ok(false),
            }
            steps += 1;
            if steps > self.pool.segments.len() + 1 {
                return Err(RevisionError::CorruptPool);
            }
        }
        Ok(false)
    }

    /// 重放全部条目并与检查点核对；供测试与导入前的完整性检查使用。
    pub fn validate(&self) -> Result<(), RevisionError> {
        let mut state = ReplayState::default();
        for entry in self.entries.iter() {
            state.apply(&self.pool, entry, &RevisionQueryBudget::default())?;
        }
        for checkpoint in &self.checkpoints {
            if checkpoint.entry_index > self.entries.len()
                || checkpoint.entry_index != checkpoint.state.entry_index
                || checkpoint.refs != checkpoint.state.checkpoint_refs()
                || checkpoint.state.committed != Some(checkpoint.prefix)
                || checkpoint.state_digest != replay_state_digest(&checkpoint.state)
            {
                return Err(RevisionError::CheckpointRejected);
            }
            if checkpoint.entry_index > 0
                && self.entries[checkpoint.entry_index - 1].at != checkpoint.prefix
            {
                return Err(RevisionError::CheckpointRejected);
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// wire 发布层只读导出
// ---------------------------------------------------------------------------

/// 池内一条定义的只读规范视图。
///
/// `content` 是内部 canonical 序列化形态（`serde_json::to_value`），不是 Debug
/// 字符串、不含池槽位；发布层据此构造 `wbr.analysis/v2` 投影，并可用同一构造
/// 生成期望值做对照。
pub(crate) struct DefinitionRecord {
    pub(crate) def_id: String,
    pub(crate) content: serde_json::Value,
}

/// 一次性导出的定义清单。
///
/// - `candidates`／`segments`／`relations` 按 def_id 字节序排列，供 wire 规范输出；
/// - `*_ids` 按池槽位序给出 def_id，供修订事件从 `u32` 槽位扁平化为 def_id 引用。
pub(crate) struct DefinitionDump {
    pub(crate) candidates: Vec<DefinitionRecord>,
    pub(crate) segments: Vec<DefinitionRecord>,
    pub(crate) relations: Vec<DefinitionRecord>,
    pub(crate) candidate_ids: Vec<String>,
    pub(crate) segment_ids: Vec<String>,
    pub(crate) relation_ids: Vec<String>,
}

impl RevisionLog {
    /// 导出全部定义与槽位映射；只读，不改变日志、身份或预算计数。
    ///
    /// 候选与关系池只把 def_id 存在索引表里，这里按索引重建槽位序；缺槽、重复槽
    /// 或序列化失败一律 fail-closed（`CorruptPool`），不跳过、不补空。
    pub(crate) fn definition_dump(&self) -> Result<DefinitionDump, RevisionError> {
        let candidate_ids = slot_ids(&self.pool.candidate_index, self.pool.candidates.len())?;
        let relation_ids = slot_ids(&self.pool.relation_index, self.pool.relations.len())?;
        let segment_ids: Vec<String> = self
            .pool
            .segments
            .iter()
            .map(|def| def.def_id.clone())
            .collect();
        let mut candidates = Vec::with_capacity(self.pool.candidates.len());
        for (index, def) in self.pool.candidates.iter().enumerate() {
            let def_id = candidate_ids
                .get(index)
                .ok_or(RevisionError::CorruptPool)?
                .clone();
            let content =
                serde_json::to_value(&def.content).map_err(|_| RevisionError::CorruptPool)?;
            candidates.push(DefinitionRecord { def_id, content });
        }
        sort_records(&mut candidates);
        let mut segments = Vec::with_capacity(self.pool.segments.len());
        for def in &self.pool.segments {
            let content =
                serde_json::to_value(&def.content).map_err(|_| RevisionError::CorruptPool)?;
            segments.push(DefinitionRecord {
                def_id: def.def_id.clone(),
                content,
            });
        }
        sort_records(&mut segments);
        let mut relations = Vec::with_capacity(self.pool.relations.len());
        for (index, def) in self.pool.relations.iter().enumerate() {
            let def_id = relation_ids
                .get(index)
                .ok_or(RevisionError::CorruptPool)?
                .clone();
            let content =
                serde_json::to_value(&def.relation).map_err(|_| RevisionError::CorruptPool)?;
            relations.push(DefinitionRecord { def_id, content });
        }
        sort_records(&mut relations);
        Ok(DefinitionDump {
            candidates,
            segments,
            relations,
            candidate_ids,
            segment_ids,
            relation_ids,
        })
    }
}

fn sort_records(records: &mut [DefinitionRecord]) {
    records.sort_by(|a, b| a.def_id.cmp(&b.def_id));
}

/// 把 `def_id -> 槽位` 索引重建为槽位序列表；缺槽或重复槽一律 fail-closed。
fn slot_ids(index: &HashMap<String, u32>, len: usize) -> Result<Vec<String>, RevisionError> {
    let mut ids = vec![String::new(); len];
    for (def_id, slot) in index {
        let slot = *slot as usize;
        let target = ids.get_mut(slot).ok_or(RevisionError::CorruptPool)?;
        if !target.is_empty() || def_id.is_empty() {
            return Err(RevisionError::CorruptPool);
        }
        *target = def_id.clone();
    }
    if ids.iter().any(|id| id.is_empty()) {
        return Err(RevisionError::CorruptPool);
    }
    Ok(ids)
}

fn build_fact_batches(input: &VerifiedInput) -> Result<HashMap<String, BatchKey>, RevisionError> {
    let mut batches = HashMap::new();
    for fact in input.facts() {
        let at = BatchKey::new(fact.available_at.t_s, fact.available_at.record_index)
            .map_err(|_| RevisionError::InvalidBatch)?;
        if batches.insert(fact.id.clone(), at).is_some() {
            return Err(RevisionError::CorruptPool);
        }
    }
    Ok(batches)
}

fn last_prefix(input: &VerifiedInput) -> Result<BatchKey, RevisionError> {
    match input.facts().last() {
        Some(fact) => BatchKey::new(fact.available_at.t_s, fact.available_at.record_index)
            .map_err(|_| RevisionError::InvalidBatch),
        None => BatchKey::new(0.0, 0).map_err(|_| RevisionError::InvalidBatch),
    }
}

// ---------------------------------------------------------------------------
// 视图
// ---------------------------------------------------------------------------

/// 只读前缀视图。字段私有，不能由外部构造或改写。
#[derive(Debug)]
pub struct RevisionView {
    set: Arc<SegmentSet>,
    prefix: BatchKey,
    committed: Option<BatchKey>,
    completeness: Completeness,
    active_segments: BTreeMap<String, u32>,
    entries: Arc<[RevisionEntry]>,
    range: Range<usize>,
    fingerprint: String,
    content_id: String,
    usage: QueryUsage,
}

impl RevisionView {
    pub fn set(&self) -> &SegmentSet {
        &self.set
    }

    pub fn requested_prefix(&self) -> BatchKey {
        self.prefix
    }

    pub fn committed_prefix(&self) -> Option<BatchKey> {
        self.committed
    }

    pub fn completeness(&self) -> Completeness {
        self.completeness
    }

    pub fn active_segment_ids(&self) -> Vec<String> {
        self.set
            .segments()
            .iter()
            .map(|segment| segment.id.clone())
            .collect()
    }

    /// 该前缀已发生的修订记录；不复制段成员列表。
    pub fn revisions(&self) -> &[RevisionEntry] {
        &self.entries[self.range.clone()]
    }

    pub fn usage(&self) -> QueryUsage {
        self.usage
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::Arc;

    use crate::analysis::derive::{
        BatchKey, Derivation, DerivationBudget, Phase, RULES_VERSION, SampleStatus,
        SupportInterval, SupportKind, VerifiedInput, derive,
    };
    use crate::analysis::segments::{
        Anchor, AssemblyParts, Candidate, CandidateRelation, EvidenceTheme, MergeParameters,
        Segment, SegmentSet, assemble_parts, organize,
    };
    use crate::analysis::{
        AnalysisEnvelope, AnalysisPayload, Channel, ChannelAvailability, ChannelState,
        EvidenceFact, FactKind, GenerationState, SCHEMA_VERSION, SourceRef, Stamp, StatCategory,
        ValidationContext, fact_id, source_id,
    };

    use super::{
        ChangeReason, Completeness, DiffBuilder, DiffOutcome, NotVisibleReason, QueryUsage,
        ReplayState, RevisionBudget, RevisionChange, RevisionEntry, RevisionError,
        RevisionIdentity, RevisionLog, RevisionQueryBudget, RevisionView, SegmentContent,
        SelectionAnchor, SelectionResolution, StateMeta, plan_diff,
    };

    fn object_set() -> HashSet<String> {
        ["self", "enemy"].into_iter().map(String::from).collect()
    }

    fn unit_source() -> String {
        source_id(b"tp15-3-unit")
    }

    fn batch(t_s: f64, record: u64) -> BatchKey {
        BatchKey::new(t_s, record).expect("valid batch")
    }

    fn damage(source: &str, record: u64, value: f64) -> EvidenceFact {
        damage_at(source, record as f64, record, value)
    }

    fn damage_at(source: &str, t_s: f64, record: u64, value: f64) -> EvidenceFact {
        let source_ref = SourceRef::new(record, "damage_received", 0);
        EvidenceFact::new(
            fact_id(source, &source_ref),
            source_ref,
            Stamp::new(t_s, record, 0),
            Some("self".into()),
            Some("enemy".into()),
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
                facts,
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
            let context = ValidationContext {
                object_ids: &self.objects,
                self_object_id: Some("self"),
                recorded_end_s: Some(1000.0),
            };
            VerifiedInput::verify(&self.payload, &context).expect("fixture verified")
        }

        fn derivation(&self) -> Derivation {
            derive(&self.verified(), &DerivationBudget::default()).expect("derive")
        }
    }

    fn assert_sets_equal(actual: &SegmentSet, expected: &SegmentSet) {
        assert_eq!(actual.source_id(), expected.source_id());
        assert_eq!(actual.rules_version(), expected.rules_version());
        assert_eq!(actual.parameters(), expected.parameters());
        assert_eq!(actual.parameters_identity(), expected.parameters_identity());
        assert_eq!(actual.requested_prefix(), expected.requested_prefix());
        assert_eq!(actual.effective_prefix(), expected.effective_prefix());
        assert_eq!(actual.available_at(), expected.available_at());
        assert_eq!(actual.result_boundary(), expected.result_boundary());
        assert_eq!(actual.candidates(), expected.candidates());
        assert_eq!(actual.segments(), expected.segments());
        assert_eq!(actual.relations(), expected.relations());
        assert_eq!(actual.diagnostics(), expected.diagnostics());
        assert_eq!(actual.budget(), expected.budget());
        assert_eq!(actual.truncated_at(), expected.truncated_at());
    }

    fn has_change(log: &RevisionLog, mut predicate: impl FnMut(&RevisionChange) -> bool) -> bool {
        log.entries()
            .iter()
            .any(|entry| entry.changes.iter().any(&mut predicate))
    }

    fn fake_segment(id: &str, facts: &[&str]) -> SegmentContent {
        SegmentContent {
            id: id.to_owned(),
            themes: vec![EvidenceTheme::RecordedDamageIncoming],
            phase: Phase::Battle,
            subject: "self".into(),
            anchor: Anchor {
                at: batch(1.0, 1),
                fact: facts[0].to_owned(),
            },
            core_samples: vec![format!("sample:{id}")],
            core_facts: facts.iter().map(|item| (*item).to_owned()).collect(),
            support_facts: Vec::new(),
            recompute_facts: Vec::new(),
            context_samples: Vec::new(),
            context_facts: Vec::new(),
            support: vec![SupportInterval {
                start: Some(batch(1.0, 1)),
                end: Some(batch(1.0, 1)),
                kind: SupportKind::Point,
            }],
            targets: Vec::new(),
            sources: Vec::new(),
            status: SampleStatus::Known,
            merged_from: vec![format!("candidate:{id}")],
        }
    }

    #[test]
    fn empty_input_builds_empty_log() {
        let source = unit_source();
        let fixture = Fixture::new(&source, vec![]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert!(log.entries().is_empty());
        assert!(log.is_complete());
        assert_eq!(log.covered_through(), None);
        let view = log
            .view_at(
                &input,
                &derivation,
                batch(0.0, 0),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        assert!(view.set().segments().is_empty());
        assert!(matches!(view.completeness(), Completeness::Complete));
        let resolution = log
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: "fact:missing".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        assert!(matches!(resolution, SelectionResolution::NotFound));
    }

    #[test]
    fn replay_matches_organize_for_every_entry_and_gaps() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.entries().len(), 3);
        for entry in log.entries() {
            let view = log
                .view_at(
                    &input,
                    &derivation,
                    entry.at,
                    &RevisionQueryBudget::default(),
                )
                .expect("view");
            let expected =
                organize(&input, &derivation, entry.at, None, &budget.segment).expect("organize");
            assert_sets_equal(view.set(), &expected);
        }
        let between = batch(1.5, 1);
        let view = log
            .view_at(
                &input,
                &derivation,
                between,
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let expected =
            organize(&input, &derivation, between, None, &budget.segment).expect("organize");
        assert_sets_equal(view.set(), &expected);
        let terminal = batch(99.0, 99);
        let view = log
            .view_at(
                &input,
                &derivation,
                terminal,
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let expected =
            organize(&input, &derivation, terminal, None, &budget.segment).expect("organize");
        assert_sets_equal(view.set(), &expected);
        assert!(matches!(view.completeness(), Completeness::Complete));
    }

    #[test]
    fn same_clock_batches_stay_distinct() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage_at(&source, 5.0, 10, 100.0),
                damage_at(&source, 5.0, 11, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.entries().len(), 2);
        assert_eq!(log.entries()[0].at, batch(5.0, 10));
        assert_eq!(log.entries()[1].at, batch(5.0, 11));
        let view = log
            .view_at(
                &input,
                &derivation,
                batch(5.0, 10),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        assert_eq!(view.set().segments().len(), 1);
        let expected =
            organize(&input, &derivation, batch(5.0, 10), None, &budget.segment).expect("organize");
        assert_sets_equal(view.set(), &expected);
    }

    #[test]
    fn early_prefix_is_empty_and_does_not_leak_future() {
        let source = unit_source();
        let fixture = Fixture::new(&source, vec![damage(&source, 2, 100.0)]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let view = log
            .view_at(
                &input,
                &derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        assert!(view.set().segments().is_empty());
        assert_eq!(view.set().available_at(), None);
        assert_eq!(view.set().result_boundary(), None);
        assert!(matches!(view.completeness(), Completeness::Complete));
        let expected =
            organize(&input, &derivation, batch(1.0, 1), None, &budget.segment).expect("organize");
        assert_sets_equal(view.set(), &expected);
    }

    #[test]
    fn interrupted_log_distinguishes_covered_and_uncovered() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget {
            max_entries: 1,
            ..RevisionBudget::default()
        };
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.entries().len(), 1);
        assert_eq!(log.covered_through(), Some(batch(1.0, 1)));
        assert_eq!(log.interrupted_at(), Some(batch(2.0, 2)));
        assert!(!log.is_complete());
        let covered = log
            .view_at(
                &input,
                &derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("view covered");
        assert!(matches!(covered.completeness(), Completeness::Complete));
        let uncovered = log
            .view_at(
                &input,
                &derivation,
                batch(2.0, 2),
                &RevisionQueryBudget::default(),
            )
            .expect("view uncovered");
        assert!(matches!(
            uncovered.completeness(),
            Completeness::Interrupted { .. }
        ));
        let expected =
            organize(&input, &derivation, batch(1.0, 1), None, &budget.segment).expect("organize");
        assert_eq!(uncovered.set().requested_prefix(), batch(2.0, 2));
        assert_eq!(
            uncovered.set().effective_prefix(),
            expected.effective_prefix()
        );
        assert_eq!(uncovered.set().available_at(), expected.available_at());
        assert_eq!(
            uncovered.set().result_boundary(),
            expected.result_boundary()
        );
        assert_eq!(uncovered.set().candidates(), expected.candidates());
        assert_eq!(uncovered.set().segments(), expected.segments());
        assert_eq!(uncovered.set().relations(), expected.relations());
        assert_eq!(uncovered.set().diagnostics(), expected.diagnostics());
        assert_eq!(uncovered.set().budget(), expected.budget());
        assert_eq!(uncovered.set().truncated_at(), expected.truncated_at());
        let later = log
            .view_at(
                &input,
                &derivation,
                batch(3.0, 3),
                &RevisionQueryBudget::default(),
            )
            .expect("view later");
        assert!(matches!(
            later.completeness(),
            Completeness::Interrupted { .. }
        ));
    }

    #[test]
    fn context_only_replace_keeps_segment_id() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                scalar(&source, 1, FactKind::Hp, 100.0, "hp"),
                damage(&source, 2, 100.0),
                scalar(&source, 3, FactKind::Hp, 90.0, "hp"),
                scalar(&source, 4, FactKind::Hp, 80.0, "hp"),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let mut replaced: Option<(u32, u32)> = None;
        for entry in log.entries() {
            for change in &entry.changes {
                if let RevisionChange::SegmentReplace {
                    previous, current, ..
                } = change
                {
                    replaced = Some((*previous, *current));
                }
            }
        }
        let (previous, current) = replaced.expect("context replace event");
        let old = &log.pool.segments[previous as usize].content;
        let new = &log.pool.segments[current as usize].content;
        assert_eq!(old.id, new.id, "segment id stays stable");
        assert_ne!(
            log.pool.segments[previous as usize].def_id,
            log.pool.segments[current as usize].def_id
        );
        assert!(new.context_samples.len() > old.context_samples.len());
    }

    #[test]
    fn appended_candidate_produces_replace_and_succession() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 1, 100.0), damage(&source, 9, 100.0)],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let params = MergeParameters::new(10.0, 20.0).expect("params");
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, Some(&params), &budget).expect("build");
        assert_eq!(log.entries().len(), 2);
        assert!(has_change(&log, |change| matches!(
            change,
            RevisionChange::SegmentReplace { .. }
        )));
        assert!(log.candidate_successors.is_empty());
        assert_eq!(log.segment_successors.len(), 1);
        let view = log
            .view_at(
                &input,
                &derivation,
                batch(9.0, 9),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        assert_eq!(view.set().segments().len(), 1);
        let fact = "fact:1:damage_received:0".to_owned();
        let resolution = log
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source.clone(),
                    fact_id: fact,
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        match resolution {
            SelectionResolution::Replaced {
                previous_segment,
                previous_definition,
                segment,
            } => {
                assert_ne!(previous_segment, segment);
                assert!(!previous_definition.is_empty());
            }
            other => panic!("expected replaced, got {other:?}"),
        }
    }

    #[test]
    fn merge_branch_construction_is_not_reachable() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                cumulative(&source, 1, StatCategory::Enemy, "weapon-a", 100.0),
                cumulative(&source, 2, StatCategory::Enemy, "weapon-a", 200.0),
                cumulative(&source, 3, StatCategory::Enemy, "weapon-c", 100.0),
                cumulative(&source, 13, StatCategory::Enemy, "weapon-b", 100.0),
                cumulative(&source, 14, StatCategory::Enemy, "weapon-b", 200.0),
                cumulative(&source, 15, StatCategory::Enemy, "weapon-c", 200.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let params = MergeParameters::new(10.0, 15.0).expect("params");
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, Some(&params), &budget).expect("build");
        assert!(!has_change(&log, |change| matches!(
            change,
            RevisionChange::SegmentMerge { .. }
        )));
        let last = log.entries().last().expect("entries").at;
        let view = log
            .view_at(&input, &derivation, last, &RevisionQueryBudget::default())
            .expect("view");
        assert_eq!(view.set().segments().len(), 2);
    }

    #[test]
    fn replayer_applies_merge_and_remove() {
        let identity = RevisionIdentity {
            source_id: "source".into(),
            input_digest: "digest".into(),
            rules_version: RULES_VERSION,
            parameters: None,
            parameters_identity: None,
        };
        let mut log = RevisionLog::empty(identity, RevisionBudget::default());
        let left = log.pool.push_segment(
            fake_segment("seg-left", &["fact:left"]),
            "def-left".into(),
            batch(1.0, 1),
        );
        let right = log.pool.push_segment(
            fake_segment("seg-right", &["fact:right"]),
            "def-right".into(),
            batch(1.0, 1),
        );
        let merged = log.pool.push_segment(
            fake_segment("seg-merged", &["fact:left", "fact:right"]),
            "def-merged".into(),
            batch(2.0, 2),
        );
        let mut state = ReplayState::default();
        state
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(1.0, 1),
                    changes: vec![
                        RevisionChange::SegmentAdd { def: left },
                        RevisionChange::SegmentAdd { def: right },
                    ],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("add");
        state
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(2.0, 2),
                    changes: vec![RevisionChange::SegmentMerge {
                        from: vec![left, right],
                        into: merged,
                        reason: ChangeReason::ClusterMerged,
                    }],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("merge");
        assert_eq!(state.segments.len(), 1);
        assert!(state.segments.contains_key("seg-merged"));

        let mut removing = ReplayState::default();
        removing
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(1.0, 1),
                    changes: vec![RevisionChange::SegmentRemove {
                        def: left,
                        reason: ChangeReason::Retired,
                    }],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect_err("remove requires prior add");

        let mut sequence = ReplayState::default();
        sequence
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(1.0, 1),
                    changes: vec![RevisionChange::SegmentAdd { def: left }],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("add left");
        sequence
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(2.0, 2),
                    changes: vec![RevisionChange::SegmentRemove {
                        def: left,
                        reason: ChangeReason::Retired,
                    }],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("remove left");
        assert!(sequence.segments.is_empty());
    }

    #[test]
    fn bad_reference_and_out_of_order_are_rejected() {
        let identity = RevisionIdentity {
            source_id: "source".into(),
            input_digest: "digest".into(),
            rules_version: RULES_VERSION,
            parameters: None,
            parameters_identity: None,
        };
        let log = RevisionLog::empty(identity, RevisionBudget::default());
        let mut state = ReplayState::default();
        let error = state
            .apply(
                &log.pool,
                &RevisionEntry {
                    at: batch(1.0, 1),
                    changes: vec![RevisionChange::SegmentAdd { def: 7 }],
                    meta: StateMeta::default(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect_err("bad reference");
        assert!(matches!(error, RevisionError::BadReference(7)));

        let duplicate = RevisionEntry {
            at: batch(1.0, 1),
            changes: vec![],
            meta: StateMeta::default(),
        };
        state
            .apply(&log.pool, &duplicate, &RevisionQueryBudget::default())
            .expect("first entry");
        let error = state
            .apply(&log.pool, &duplicate, &RevisionQueryBudget::default())
            .expect_err("duplicate");
        assert!(matches!(error, RevisionError::EntryOutOfOrder));
    }

    #[test]
    fn checkpoint_validation_rejects_tampering() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget {
            checkpoint_every_batches: 1,
            max_checkpoints: 1,
            ..RevisionBudget::default()
        };
        let mut log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.checkpoint_count(), 1);
        let last = log.entries().last().expect("entries").at;
        log.checkpoints[0].refs += 1;
        let error = log
            .view_at(&input, &derivation, last, &RevisionQueryBudget::default())
            .expect_err("tampered checkpoint");
        assert!(matches!(error, RevisionError::CheckpointRejected));
    }

    #[test]
    fn checkpoint_every_is_optional_and_replays_match() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let without = RevisionBudget {
            checkpoint_every_batches: 0,
            ..RevisionBudget::default()
        };
        let plain = RevisionLog::build(&input, &derivation, None, &without).expect("build");
        assert_eq!(plain.checkpoint_count(), 0);
        let with = RevisionBudget {
            checkpoint_every_batches: 1,
            ..RevisionBudget::default()
        };
        let cached = RevisionLog::build(&input, &derivation, None, &with).expect("build");
        assert!(cached.checkpoint_count() >= 2);
        for entry in plain.entries() {
            let left = plain
                .view_at(
                    &input,
                    &derivation,
                    entry.at,
                    &RevisionQueryBudget::default(),
                )
                .expect("plain");
            let right = cached
                .view_at(
                    &input,
                    &derivation,
                    entry.at,
                    &RevisionQueryBudget::default(),
                )
                .expect("cached");
            assert_sets_equal(left.set(), right.set());
        }
        plain.validate().expect("validate");
        cached.validate().expect("validate");
    }

    #[test]
    fn query_budget_fails_loudly() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget {
            checkpoint_every_batches: 0,
            ..RevisionBudget::default()
        };
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let last = log.entries().last().expect("entries").at;
        let error = log
            .view_at(
                &input,
                &derivation,
                last,
                &RevisionQueryBudget {
                    max_replay_batches: 1,
                    ..RevisionQueryBudget::default()
                },
            )
            .expect_err("replay budget");
        assert!(matches!(
            error,
            RevisionError::QueryBudgetExceeded("replay_batches")
        ));
        let error = log
            .view_at(
                &input,
                &derivation,
                last,
                &RevisionQueryBudget {
                    max_materialized_segments: 0,
                    ..RevisionQueryBudget::default()
                },
            )
            .expect_err("materialize budget");
        assert!(matches!(
            error,
            RevisionError::QueryBudgetExceeded("materialized_segments")
        ));
        let error = log
            .view_at(
                &input,
                &derivation,
                last,
                &RevisionQueryBudget {
                    max_work: 1,
                    ..RevisionQueryBudget::default()
                },
            )
            .expect_err("work budget");
        assert!(matches!(error, RevisionError::QueryBudgetExceeded("work")));
    }

    #[test]
    fn selection_reports_found_not_visible_and_not_found() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
                scalar(&source, 4, FactKind::Hp, 100.0, "hp"),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let first = log
            .view_at(
                &input,
                &derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let found = log
            .resolve(
                &first,
                &SelectionAnchor {
                    source_id: source.clone(),
                    fact_id: "fact:1:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        assert!(matches!(found, SelectionResolution::Found { .. }));
        let future = log
            .resolve(
                &first,
                &SelectionAnchor {
                    source_id: source.clone(),
                    fact_id: "fact:2:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        assert!(matches!(
            future,
            SelectionResolution::NotVisible {
                reason: NotVisibleReason::FutureFact
            }
        ));
        let not_found = log
            .resolve(
                &first,
                &SelectionAnchor {
                    source_id: source.clone(),
                    fact_id: "fact:999:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        assert!(matches!(not_found, SelectionResolution::NotFound));
        let full = log
            .view_at(
                &input,
                &derivation,
                batch(4.0, 4),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let hp = log
            .resolve(
                &full,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: "fact:4:hp:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        assert!(matches!(
            hp,
            SelectionResolution::NotVisible {
                reason: NotVisibleReason::NotYetOrganized
            }
        ));
    }

    #[test]
    fn view_rejects_different_input_and_cross_log_resolution() {
        let source = unit_source();
        let first = Fixture::new(&source, vec![damage(&source, 1, 100.0)]);
        let input = first.verified();
        let derivation = first.derivation();
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let _view = log
            .view_at(
                &input,
                &derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let other = Fixture::new(&source, vec![damage(&source, 1, 200.0)]);
        let other_input = other.verified();
        let other_derivation = other.derivation();
        let error = log
            .view_at(
                &other_input,
                &other_derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect_err("different input");
        assert!(matches!(error, RevisionError::IdentityMismatch));
        let other_log = RevisionLog::build(&other_input, &other_derivation, None, &budget)
            .expect("other build");
        let other_view = other_log
            .view_at(
                &other_input,
                &other_derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("other view");
        let error = log
            .resolve(
                &other_view,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: "fact:1:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect_err("cross log");
        assert!(matches!(error, RevisionError::IdentityMismatch));
    }

    #[test]
    fn ambiguous_selection_lists_only_visible_segments() {
        let source = unit_source();
        let fixture = Fixture::new(&source, vec![damage(&source, 1, 100.0)]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget::default();
        let mut log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        let fact = "fact:1:damage_received:0";
        let mut left = fake_segment("seg-left", &[fact]);
        left.core_samples = vec!["sample:left".into()];
        let mut right = fake_segment("seg-right", &[fact]);
        right.core_samples = vec!["sample:right".into()];
        let left_def = log
            .pool
            .push_segment(left.clone(), "def-left".into(), batch(1.0, 1));
        let right_def = log
            .pool
            .push_segment(right.clone(), "def-right".into(), batch(1.0, 1));
        let set = assemble_parts(
            &input,
            &derivation,
            batch(1.0, 1),
            None,
            &budget.segment,
            None,
            None,
            None,
            AssemblyParts {
                candidates: Vec::new(),
                segments: vec![left.to_segment(), right.to_segment()],
                relations: Vec::new(),
                examined_samples: 0,
                batches: 0,
                build_checks: 0,
                context_checks: 0,
                relation_checks: 0,
                span_exceeded: 0,
            },
        )
        .expect("assemble");
        let active_segments = BTreeMap::from([
            ("seg-left".to_owned(), left_def),
            ("seg-right".to_owned(), right_def),
        ]);
        let view = RevisionView {
            set: Arc::new(set),
            prefix: batch(1.0, 1),
            committed: None,
            completeness: Completeness::Complete,
            active_segments,
            entries: Arc::clone(&log.entries),
            range: 0..0,
            fingerprint: log.fingerprint.clone(),
            content_id: log.content_id.clone(),
            usage: QueryUsage::default(),
        };
        let resolution = log
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: fact.into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("resolve");
        match resolution {
            SelectionResolution::Ambiguous { segments } => {
                assert_eq!(segments.len(), 2);
                assert!(segments.iter().all(|id| id.starts_with("seg-")));
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn definition_identity_is_independent_of_segment_id() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 1, 100.0), damage(&source, 9, 100.0)],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let params = MergeParameters::new(10.0, 20.0).expect("params");
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, Some(&params), &budget).expect("build");
        let mut id_changed = false;
        for entry in log.entries() {
            for change in &entry.changes {
                if let RevisionChange::SegmentReplace {
                    previous, current, ..
                } = change
                {
                    let old = &log.pool.segments[*previous as usize];
                    let new = &log.pool.segments[*current as usize];
                    if old.content.id != new.content.id {
                        id_changed = true;
                    }
                }
            }
        }
        assert!(
            id_changed,
            "appended segment changes id but keeps succession"
        );
        let mut ids: HashSet<&str> = HashSet::new();
        for def in &log.pool.segments {
            assert!(
                ids.insert(def.def_id.as_str()),
                "definition ids must be unique"
            );
        }
    }

    #[test]
    fn log_validate_replays_all_entries() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                scalar(&source, 2, FactKind::Hp, 100.0, "hp"),
                result(&source, 3),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let log = RevisionLog::build(&input, &derivation, None, &RevisionBudget::default())
            .expect("build");
        log.validate().expect("validate");
        assert!(log.usage().entries >= 1);
        assert!(log.usage().segment_defs >= 1);
    }

    #[test]
    fn replacements_are_not_confused_with_merge() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 1, 100.0), damage(&source, 9, 100.0)],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let params = MergeParameters::new(10.0, 20.0).expect("params");
        let budget = RevisionBudget::default();
        let log = RevisionLog::build(&input, &derivation, Some(&params), &budget).expect("build");
        let mut replace = 0usize;
        let mut merge = 0usize;
        for entry in log.entries() {
            for change in &entry.changes {
                match change {
                    RevisionChange::SegmentReplace { .. } => replace += 1,
                    RevisionChange::SegmentMerge { .. } => merge += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(replace, 1);
        assert_eq!(merge, 0);
    }

    #[test]
    fn checkpoint_mapping_tampering_is_rejected() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 1, 100.0), damage(&source, 2, 100.0)],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget {
            checkpoint_every_batches: 1,
            max_checkpoints: 1,
            ..RevisionBudget::default()
        };
        let mut log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.checkpoint_count(), 1);
        log.checkpoints[0]
            .state
            .segments
            .insert("forged-segment".into(), 0);
        let last = log.entries().last().expect("entries").at;
        let error = log
            .view_at(&input, &derivation, last, &RevisionQueryBudget::default())
            .expect_err("tampered mapping");
        assert!(matches!(error, RevisionError::CheckpointRejected));
    }

    #[test]
    fn cross_log_view_requires_same_build() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![damage(&source, 1, 100.0), damage(&source, 2, 100.0)],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let plain = RevisionLog::build(&input, &derivation, None, &RevisionBudget::default())
            .expect("plain");
        let truncated_budget = RevisionBudget {
            max_entries: 1,
            ..RevisionBudget::default()
        };
        let truncated =
            RevisionLog::build(&input, &derivation, None, &truncated_budget).expect("truncated");
        let view = plain
            .view_at(
                &input,
                &derivation,
                batch(1.0, 1),
                &RevisionQueryBudget::default(),
            )
            .expect("view");
        let error = truncated
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source.clone(),
                    fact_id: "fact:1:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect_err("cross build");
        assert!(matches!(error, RevisionError::IdentityMismatch));
        let rebuilt = RevisionLog::build(&input, &derivation, None, &RevisionBudget::default())
            .expect("rebuilt");
        assert_eq!(rebuilt.content_id(), plain.content_id());
        let resolution = rebuilt
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: "fact:1:damage_received:0".into(),
                },
                &RevisionQueryBudget::default(),
            )
            .expect("same build");
        assert!(matches!(resolution, SelectionResolution::Found { .. }));
    }

    #[test]
    fn checkpoint_refs_are_aggregate() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                damage(&source, 2, 100.0),
                damage(&source, 3, 100.0),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let budget = RevisionBudget {
            checkpoint_every_batches: 1,
            max_checkpoints: 8,
            max_checkpoint_refs: 2,
            ..RevisionBudget::default()
        };
        let log = RevisionLog::build(&input, &derivation, None, &budget).expect("build");
        assert_eq!(log.checkpoint_count(), 0);
        let last = log.entries().last().expect("entries").at;
        let view = log
            .view_at(&input, &derivation, last, &RevisionQueryBudget::default())
            .expect("view");
        assert!(matches!(view.completeness(), Completeness::Complete));
    }

    #[test]
    fn successor_chain_consumes_query_work_budget() {
        let source = unit_source();
        let facts = (1..=9)
            .map(|record| damage(&source, record, 100.0))
            .collect();
        let fixture = Fixture::new(&source, facts);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let params = MergeParameters::new(10.0, 100.0).expect("params");
        let log = RevisionLog::build(
            &input,
            &derivation,
            Some(&params),
            &RevisionBudget::default(),
        )
        .expect("build");
        let last = log.entries().last().expect("entries").at;
        let view = log
            .view_at(&input, &derivation, last, &RevisionQueryBudget::default())
            .expect("view");
        let error = log
            .resolve(
                &view,
                &SelectionAnchor {
                    source_id: source,
                    fact_id: "fact:1:damage_received:0".into(),
                },
                &RevisionQueryBudget {
                    max_work: 1,
                    ..RevisionQueryBudget::default()
                },
            )
            .expect_err("work budget");
        assert!(matches!(error, RevisionError::QueryBudgetExceeded("work")));
    }

    /// 预算已满时，内容未变的复用／幂等批次不得被误判为超限。
    ///
    /// 容量判定只在内容身份核验未命中后执行；这里把批次预算压到“恰好等于池内
    /// 已有定义数”，若复用路径消耗了容量就会被拒绝。
    #[test]
    fn capacity_full_reuse_is_not_rejected() {
        let source = unit_source();
        let fixture = Fixture::new(
            &source,
            vec![
                damage(&source, 1, 100.0),
                scalar(&source, 2, FactKind::Hp, 100.0, "hp"),
                scalar(&source, 3, FactKind::MaxHp, 1000.0, "max_hp"),
            ],
        );
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let log = RevisionLog::build(&input, &derivation, None, &RevisionBudget::default())
            .expect("build");
        assert!(!log.entries().is_empty());

        // 活跃定义＝每个 id 在池内的最后一次定义；历史替换定义仍占容量。
        let mut latest_candidates: BTreeMap<String, u32> = BTreeMap::new();
        for (index, def) in log.pool.candidates.iter().enumerate() {
            latest_candidates.insert(def.content.id.clone(), index as u32);
        }
        let mut latest_segments: BTreeMap<String, u32> = BTreeMap::new();
        for (index, def) in log.pool.segments.iter().enumerate() {
            latest_segments.insert(def.content.id.clone(), index as u32);
        }
        let current_candidates: Vec<Candidate> = latest_candidates
            .values()
            .map(|index| log.pool.candidates[*index as usize].content.to_candidate())
            .collect();
        let current_segments: Vec<Segment> = latest_segments
            .values()
            .map(|index| log.pool.segments[*index as usize].content.to_segment())
            .collect();
        let current_relations: Vec<CandidateRelation> = log
            .pool
            .relations
            .iter()
            .map(|def| def.relation.clone())
            .collect();

        // 预算恰好等于池内已有量：任何新建定义或引用槽增长都会被拒。
        let budget = RevisionBudget {
            max_candidate_defs: log.pool.candidates.len(),
            max_segment_defs: log.pool.segments.len(),
            max_relation_defs: log.pool.relations.len(),
            max_pool_refs: log.pool.refs,
            ..RevisionBudget::default()
        };
        let at = log.entries().last().expect("entries").at;
        let outcome = plan_diff(
            &log.pool,
            &latest_candidates,
            &latest_segments,
            current_relations.len(),
            &current_candidates,
            &current_segments,
            &current_relations,
            at,
            &budget,
            log.usage.definition_checks,
        )
        .expect("plan");
        match outcome {
            DiffOutcome::Plan(plan, probe) => {
                assert!(plan.changes.is_empty(), "幂等批次不应产生变更");
                assert!(plan.pending_candidates.is_empty());
                assert!(plan.pending_segments.is_empty());
                assert!(plan.pending_relations.is_empty());
                assert_eq!(probe.definition_inserts_attempted, 0);
                assert_eq!(probe.definition_insert_rejections, 0);
                // 内容完全匹配走批次间幂等快路径，不进入定义解析。
                assert_eq!(probe.candidate_definition_attempts, 0);
                assert_eq!(probe.segment_definition_attempts, 0);
            }
            DiffOutcome::BudgetExceeded(probe) => {
                panic!("容量已满时的复用被误拒：{probe:?}");
            }
        }
    }

    /// 定义解析路径本身也必须在容量核验前复用池内同内容定义。
    #[test]
    fn definition_lookup_reuses_pool_entry_when_capacity_full() {
        let source = unit_source();
        let fixture = Fixture::new(&source, vec![damage(&source, 1, 100.0)]);
        let input = fixture.verified();
        let derivation = fixture.derivation();
        let log = RevisionLog::build(&input, &derivation, None, &RevisionBudget::default())
            .expect("build");
        assert!(!log.pool.candidates.is_empty());
        assert!(!log.pool.segments.is_empty());
        let budget = RevisionBudget {
            max_candidate_defs: 0,
            max_segment_defs: 0,
            max_pool_refs: 0,
            ..RevisionBudget::default()
        };
        let mut builder = DiffBuilder::new(&log.pool, &budget, 0);
        let candidate = log.pool.candidates[0].content.to_candidate();
        let candidate_index = builder
            .candidate_definition(&candidate)
            .expect("同内容候选应复用而不触发容量拒绝");
        assert_eq!(candidate_index, 0);
        let segment = log.pool.segments[0].content.to_segment();
        let segment_index = builder
            .segment_definition(&segment)
            .expect("同内容段应复用而不触发容量拒绝");
        assert_eq!(segment_index, 0);
        assert_eq!(builder.probe.candidate_definition_attempts, 1);
        assert_eq!(builder.probe.segment_definition_attempts, 1);
        assert_eq!(builder.probe.definition_inserts_attempted, 0);
        assert_eq!(builder.probe.definition_insert_rejections, 0);
    }
}
