//! D28 TP16 B04：在解析进程内有界生成 `wbr.analysis/v2` 发布投影。
//!
//! 纪律（合同见 `.scratch/d28-tp16/b04/dsh-plan.md`）：
//!
//! - 只做一次 `verify → derive → RevisionLog::build → publish_v2`；不重算派生、不追加
//!   第二份日志、不跑完整 [`crate::analysis::published::validate`]（校验端重建成本由
//!   B05／B07 导入侧承担）。
//! - 任何失败都降级为 [`AnalysisV2Unavailable`] 并**原样返回 v1 payload**，不阻断
//!   `parse_replay` 与基础播放；无效 v1 也不得标成可用。
//! - 默认参数 `None`：结构去重默认、无时间合并。预算全部来自显式
//!   [`AnalysisV2Budget`]，不新增用户参数、不设墙钟超时。
//! - 错误分类按结构化枚举匹配，不匹配错误字符串；派生预算超限与派生内部不变量
//!   分开，不把全部派生错误都归为预算。
//! - [`AnalysisV2State::Complete`] 只表示**发布日志与派生均未因预算中断**，不代表
//!   输入事实完整（v1 自身仍可能是 partial）；调用方不得对外称“事实完整”。

use crate::analysis::derive::{DerivationBudget, DerivationError, VerifiedInput, derive};
use crate::analysis::publish::{PublishError, publish_v2};
use crate::analysis::revision::{RevisionBudget, RevisionLog};
use crate::analysis::segments::MergeParameters;
use crate::analysis::{AnalysisPayload, ValidationContext};
use crate::dataset::Diagnostic;

/// 生成预算；默认值取当前工程默认，测试可注入收紧值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnalysisV2Budget {
    pub derivation: DerivationBudget,
    pub revision: RevisionBudget,
}

/// v2 无法生成的原因；只作结构化分类，不携带错误文本或身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisV2Unavailable {
    /// v1 重验失败、缺少本舰或记录终点。
    InputInvalid,
    /// 事实或批次超过派生硬上限。
    DeriveBudget,
    /// 派生自身不变量失败（不是预算问题）。
    DeriveInvalid,
    /// 修订日志构建失败，或发布身份与输入／派生不一致。
    RevisionInvalid,
    /// 发布投影条目／定义／修订／槽位超过预算。
    PublishBudget,
    /// 发布投影构造或序列化失败。
    PublishBuild,
}

/// 生成结果状态；`Partial` 仍发布合法 v2，不是错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisV2State {
    /// 发布日志与派生均未因预算中断；**不代表输入事实完整**。
    Complete,
    /// 派生样本截断与修订日志中断分别记录。
    Partial {
        derivation_truncated: bool,
        revision_interrupted: bool,
    },
    /// 未生成 v2，调用方保留 v1 payload。
    Unavailable(AnalysisV2Unavailable),
}

/// 生成结果：`payload` 是 v2（成功／partial）或原 v1（不可用）。
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisV2Outcome {
    pub payload: AnalysisPayload,
    pub state: AnalysisV2State,
}

impl AnalysisV2Outcome {
    /// 供 `manifest.diagnostics` 使用的稳定诊断；`Complete` 不追加。
    ///
    /// 诊断只带固定分类文案，不含路径、账号或错误详情。
    pub fn manifest_diagnostic(&self) -> Option<Diagnostic> {
        let (code, message) = match self.state {
            AnalysisV2State::Complete => return None,
            AnalysisV2State::Partial {
                derivation_truncated,
                revision_interrupted,
            } => (
                "analysis_v2_partial",
                match (derivation_truncated, revision_interrupted) {
                    (true, true) => {
                        "分析 v2 为部分覆盖：派生样本与修订日志均因预算中断；基础播放不受影响"
                    }
                    (true, false) => {
                        "分析 v2 为部分覆盖：派生样本因预算截断，修订日志完整；基础播放不受影响"
                    }
                    (false, true) => {
                        "分析 v2 为部分覆盖：修订日志因预算中断，派生样本完整；基础播放不受影响"
                    }
                    // 不应进入：Partial 至少有一项为真；保留防御文案而不 panic。
                    (false, false) => "分析 v2 为部分覆盖：发布日志与派生均未报告截断",
                },
            ),
            AnalysisV2State::Unavailable(reason) => {
                let (code, message) = match reason {
                    AnalysisV2Unavailable::InputInvalid => (
                        "analysis_v2_input_invalid",
                        "分析 v2 未生成：输入缺少本舰或记录终点，或未通过 v1 重验；保留 v1 输入",
                    ),
                    AnalysisV2Unavailable::DeriveBudget => (
                        "analysis_v2_derive_budget",
                        "分析 v2 未生成：事实或批次超过派生预算；保留 v1 输入",
                    ),
                    AnalysisV2Unavailable::DeriveInvalid => (
                        "analysis_v2_derive_invalid",
                        "分析 v2 未生成：派生引用了不属于该输入的样本；保留 v1 输入",
                    ),
                    AnalysisV2Unavailable::RevisionInvalid => (
                        "analysis_v2_revision_invalid",
                        "分析 v2 未生成：修订日志构建失败或发布身份不一致；保留 v1 输入",
                    ),
                    AnalysisV2Unavailable::PublishBudget => (
                        "analysis_v2_publish_budget",
                        "分析 v2 未生成：发布投影超过预算；保留 v1 输入",
                    ),
                    AnalysisV2Unavailable::PublishBuild => (
                        "analysis_v2_publish_build",
                        "分析 v2 未生成：发布投影构造或序列化失败；保留 v1 输入",
                    ),
                };
                (code, message)
            }
        };
        Some(Diagnostic {
            code: code.to_string(),
            message: message.to_string(),
        })
    }
}

/// 从已验证 v1 输入生成 v2；失败时原样返回输入。
///
/// 顺序固定：v1 重验 → 派生 → 修订日志 → 发布投影。`parameters` 由调用方显式给出，
/// 解析生产路径固定为 `None`。
pub fn generate(
    input: AnalysisPayload,
    context: &ValidationContext<'_>,
    parameters: Option<&MergeParameters>,
    budget: &AnalysisV2Budget,
) -> AnalysisV2Outcome {
    // v2 身份必须能从实际 wire 独立复算。`wbr-core` 的 serde_json 启用
    // `float_roundtrip`，保证 v1 的十进制浮点在写盘／读回后 bit 级一致；本函数不再
    // 对输入做数值规范化，避免把 v1 输入改成另一个值。
    let verified = match VerifiedInput::verify(&input, context) {
        Ok(verified) => verified,
        Err(_) => return unavailable(input, AnalysisV2Unavailable::InputInvalid),
    };
    let derivation = match derive(&verified, &budget.derivation) {
        Ok(derivation) => derivation,
        // `derive` 只在事实／批次硬上限返回预算错误；样本截断是合法的
        // `truncated_at`，不会走到这里。
        Err(DerivationError::BudgetExceeded { .. }) => {
            return unavailable(input, AnalysisV2Unavailable::DeriveBudget);
        }
        // 派生内部不变量失败不能归入预算，避免把实现缺陷伪装成资源不足。
        Err(DerivationError::UnknownSample(_)) => {
            return unavailable(input, AnalysisV2Unavailable::DeriveInvalid);
        }
    };
    // 修订日志的预算中断是合法 partial（`interrupted_at`）；返回 `Err` 的只有
    // 引用、顺序、身份等语义失败，因此统一归 `RevisionInvalid`。
    let log = match RevisionLog::build(&verified, &derivation, parameters, &budget.revision) {
        Ok(log) => log,
        Err(_) => return unavailable(input, AnalysisV2Unavailable::RevisionInvalid),
    };
    let published = publish_v2(&input, context, &derivation, &log, parameters);
    match published {
        Ok(payload) => {
            // 发布日志完整性与派生覆盖分开判定：w2 的 `segments.build.complete`
            // 只描述修订日志，`derivation.truncated_at` 另外表达派生覆盖。
            let derivation_truncated = derivation.truncated_at().is_some();
            let revision_interrupted = !log.is_complete();
            let state = if derivation_truncated || revision_interrupted {
                AnalysisV2State::Partial {
                    derivation_truncated,
                    revision_interrupted,
                }
            } else {
                AnalysisV2State::Complete
            };
            AnalysisV2Outcome { payload, state }
        }
        Err(PublishError::Input(_)) => unavailable(input, AnalysisV2Unavailable::InputInvalid),
        Err(PublishError::IdentityMismatch) => {
            unavailable(input, AnalysisV2Unavailable::RevisionInvalid)
        }
        Err(PublishError::BudgetExceeded { .. }) => {
            unavailable(input, AnalysisV2Unavailable::PublishBudget)
        }
        Err(PublishError::Build(_)) => unavailable(input, AnalysisV2Unavailable::PublishBuild),
    }
}

fn unavailable(input: AnalysisPayload, reason: AnalysisV2Unavailable) -> AnalysisV2Outcome {
    AnalysisV2Outcome {
        payload: input,
        state: AnalysisV2State::Unavailable(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::derive::RULES_VERSION;
    use crate::analysis::published::{PublishedState, VerificationBudget, validate};
    use serde_json::json;
    use std::collections::HashSet;

    fn minimal_input() -> (AnalysisPayload, HashSet<String>, f64) {
        let source = crate::analysis::source_id(b"wbr-tp16-b04-unit");
        // 三个事实批次：足以区分“默认完整”“entries=2 截断”和“facts 硬上限”。
        let mut facts = Vec::new();
        for record in 1..=3_u64 {
            let source_ref = crate::analysis::SourceRef::new(record, "health", 0);
            let stamp = crate::analysis::Stamp::new(record as f64, record, 0);
            let mut fact = crate::analysis::EvidenceFact::new(
                crate::analysis::fact_id(&source, &source_ref),
                source_ref,
                stamp,
                Some("ship:self".to_string()),
                None,
                crate::analysis::FactKind::Hp,
                Some(100.0),
            );
            fact.category = None;
            facts.push(fact);
        }
        let payload = crate::analysis::AnalysisEnvelope {
            schema_version: crate::analysis::SCHEMA_VERSION.to_string(),
            source_id: source,
            generation_state: crate::analysis::GenerationState::Partial,
            channels: vec![crate::analysis::ChannelAvailability {
                channel: crate::analysis::Channel::Hp,
                availability: crate::analysis::ChannelState::Partial,
            }],
            facts,
            metrics: vec![],
            revisions: vec![],
            diagnostics: vec![],
            result_available_at: None,
        };
        let payload = AnalysisPayload::from_envelope(&payload).expect("v1 输入");
        let mut objects = HashSet::new();
        objects.insert("ship:self".to_string());
        (payload, objects, 10.0)
    }

    fn context<'a>(objects: &'a HashSet<String>) -> ValidationContext<'a> {
        ValidationContext {
            object_ids: objects,
            self_object_id: Some("ship:self"),
            recorded_end_s: Some(10.0),
        }
    }

    #[test]
    fn default_budget_publishes_complete_v2_without_validation_side_effect() {
        let (payload, objects, _) = minimal_input();
        let context = context(&objects);
        let outcome = generate(
            payload.clone(),
            &context,
            None,
            &AnalysisV2Budget::default(),
        );
        assert_eq!(outcome.state, AnalysisV2State::Complete);
        assert_eq!(
            outcome
                .payload
                .0
                .get("schema_version")
                .and_then(|v| v.as_str()),
            Some("wbr.analysis/v2")
        );
        assert!(outcome.manifest_diagnostic().is_none());
        assert_eq!(
            outcome.payload.0["identity"]["rules_version"],
            json!(RULES_VERSION)
        );
        assert_eq!(
            outcome.payload.0["identity"]["merge_parameters"],
            json!(null)
        );
        // 生成结果可被独立校验：同一 v1 输入与默认预算。
        let validated = validate(&outcome.payload, &context, &VerificationBudget::default())
            .expect("发布投影通过独立校验");
        assert_eq!(validated.state(), PublishedState::Verified);
        // 三个事实批次全部发布：覆盖点就是最后一批，不是 None。
        assert_eq!(
            validated.published_covered(),
            Some(crate::analysis::derive::BatchKey::new(3.0, 3).unwrap())
        );
    }

    #[test]
    fn fact_budget_hard_limit_returns_v1_and_reports_derive_budget() {
        let (payload, objects, _) = minimal_input();
        let context = context(&objects);
        let budget = AnalysisV2Budget {
            derivation: DerivationBudget {
                max_facts: 1,
                ..DerivationBudget::default()
            },
            ..AnalysisV2Budget::default()
        };
        let outcome = generate(payload.clone(), &context, None, &budget);
        assert_eq!(
            outcome.state,
            AnalysisV2State::Unavailable(AnalysisV2Unavailable::DeriveBudget)
        );
        assert_eq!(outcome.payload, payload);
        let diagnostic = outcome.manifest_diagnostic().expect("不可用诊断");
        assert_eq!(diagnostic.code, "analysis_v2_derive_budget");
    }

    #[test]
    fn invalid_self_object_is_input_invalid_and_keeps_v1() {
        let (payload, objects, _) = minimal_input();
        let context = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("ship:missing"),
            recorded_end_s: Some(10.0),
        };
        let outcome = generate(
            payload.clone(),
            &context,
            None,
            &AnalysisV2Budget::default(),
        );
        assert_eq!(
            outcome.state,
            AnalysisV2State::Unavailable(AnalysisV2Unavailable::InputInvalid)
        );
        assert_eq!(outcome.payload, payload);
        assert_eq!(
            outcome.manifest_diagnostic().unwrap().code,
            "analysis_v2_input_invalid"
        );
    }

    #[test]
    fn missing_recorded_end_is_input_invalid() {
        let (payload, objects, _) = minimal_input();
        let context = ValidationContext {
            object_ids: &objects,
            self_object_id: Some("ship:self"),
            recorded_end_s: None,
        };
        let outcome = generate(
            payload.clone(),
            &context,
            None,
            &AnalysisV2Budget::default(),
        );
        assert_eq!(
            outcome.state,
            AnalysisV2State::Unavailable(AnalysisV2Unavailable::InputInvalid)
        );
        assert_eq!(outcome.payload, payload);
    }
}
