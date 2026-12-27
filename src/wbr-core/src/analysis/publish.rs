//! D28 TP16 B02：`wbr.analysis/v2` 的唯一发布构造器。
//!
//! 纪律（合同见 `.scratch/d28-tp16/dsh-contract-plan.md` §3／§8）：
//!
//! - 只从**已验证输入**、canonical 派生与修订日志构造；发布与校验共用
//!   [`PublishedV2::from_canonical`] 这一条投影路径，不按 wire 反造期望。
//! - 预算预检先于投影复制与规范结果构建；已有 `AnalysisPayload` 的首次解析内存
//!   已由调用方承担，发布侧不宣称零拷贝。
//! - 发布不改变日志身份、不重算派生、不新增用户可见的重派生任务；派生或日志
//!   与输入不一致时 fail-closed。
//! - 首版不发布状态检查点、自证摘要与 extensions；可选索引留空。

use super::derive::{Derivation, InputError, RULES_VERSION, VerifiedInput};
use super::published::{
    MAX_CHANGES, MAX_COMPARE_SLOTS, MAX_DEFINITIONS, MAX_DERIVATION_ITEMS, MAX_REVISIONS,
    PublishedBuildError, PublishedV2,
};
use super::revision::RevisionLog;
use super::segments::MergeParameters;
use super::{AnalysisPayload, ValidationContext};

/// 发布失败原因；不把内部路径或账号标识带进错误文本。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    #[error("发布输入未通过 v1 校验或上下文无效")]
    Input(#[from] InputError),
    #[error("发布身份与已验证输入／canonical 派生／修订日志不一致")]
    IdentityMismatch,
    #[error("发布投影超过预算：{stage} 需要 {needed}，允许 {allowed}")]
    BudgetExceeded {
        /// 预算阶段名；用于诊断，不参与 wire。
        stage: &'static str,
        /// 实际规模。
        needed: usize,
        /// 该阶段上限。
        allowed: usize,
    },
    #[error("发布投影构造失败")]
    Build(#[from] PublishedBuildError),
}

/// 从 canonical 对象构造 v2 发布 payload。
///
/// 顺序固定：重验 v1 输入 → 核对日志身份（输入／派生／参数）→ 预算预检 →
/// 规范投影构造 → 序列化为 `AnalysisPayload`。校验端 [`super::published::validate`]
/// 使用同一投影构造生成期望值。
pub fn publish_v2(
    input: &AnalysisPayload,
    context: &ValidationContext<'_>,
    derivation: &Derivation,
    log: &RevisionLog,
    parameters: Option<&MergeParameters>,
) -> Result<AnalysisPayload, PublishError> {
    // 1. 输入必须重新校验；不接收调用方自称的已验证状态。
    let verified = VerifiedInput::verify(input, context)?;

    // 2. 身份：日志与派生必须绑定同一输入、规则与显式参数。
    let expected_parameters = parameters.copied();
    if log.identity().parameters() != expected_parameters
        || log.identity().rules_version() != RULES_VERSION
    {
        return Err(PublishError::IdentityMismatch);
    }
    log.validate_input(&verified, derivation)
        .map_err(|_| PublishError::IdentityMismatch)?;

    // 3. 预算预检：只做计数，不复制定义、样本或规范结果。
    let derivation_items = derivation
        .samples()
        .len()
        .saturating_add(derivation.summary().len())
        .saturating_add(derivation.coverage().len())
        .saturating_add(derivation.diagnostics().len());
    if derivation_items > MAX_DERIVATION_ITEMS {
        return Err(PublishError::BudgetExceeded {
            stage: "derivation_items",
            needed: derivation_items,
            allowed: MAX_DERIVATION_ITEMS,
        });
    }
    let usage = log.usage();
    let definitions = usage
        .candidate_defs
        .saturating_add(usage.segment_defs)
        .saturating_add(usage.relation_defs);
    if definitions > MAX_DEFINITIONS {
        return Err(PublishError::BudgetExceeded {
            stage: "definitions",
            needed: definitions,
            allowed: MAX_DEFINITIONS,
        });
    }
    let revisions = log.entries().len();
    if revisions > MAX_REVISIONS {
        return Err(PublishError::BudgetExceeded {
            stage: "revisions",
            needed: revisions,
            allowed: MAX_REVISIONS,
        });
    }
    let changes: usize = log.entries().iter().map(|entry| entry.changes.len()).sum();
    if changes > MAX_CHANGES {
        return Err(PublishError::BudgetExceeded {
            stage: "changes",
            needed: changes,
            allowed: MAX_CHANGES,
        });
    }
    let compare_slots = derivation_items
        .saturating_add(definitions)
        .saturating_add(changes);
    if compare_slots > MAX_COMPARE_SLOTS {
        return Err(PublishError::BudgetExceeded {
            stage: "compare_slots",
            needed: compare_slots,
            allowed: MAX_COMPARE_SLOTS,
        });
    }

    // 4. 规范投影：定义导出、槽位扁平化与规范序列化都在预检之后发生。
    let published = PublishedV2::from_canonical(input, derivation, log, expected_parameters)?;

    // 5. 序列化为 v1 包装的同形 payload；失败不静默降级。
    serde_json::to_value(&published)
        .map(AnalysisPayload)
        .map_err(|_| PublishError::Build(PublishedBuildError::Serialize))
}
