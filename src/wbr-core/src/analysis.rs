//! 独立的片段分析输入合同。事实可用不代表 TP15 的指标／片段派生已经完成。
//!
//! 外层保留原始 JSON；只有显式校验后才获得可消费的类型。旧包播放不因分析
//! 版本未知或分析内容畸形而失败；包本身的安全及大小门禁仍由调用方执行。

pub mod context_input;
pub mod derive;
pub mod publish;
pub mod published;
pub mod reading;
pub mod revision;
pub mod segments;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const SCHEMA_VERSION: &str = "wbr.analysis/v1";
pub const MAX_FACTS: usize = 200_000;
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_JSON_DEPTH: usize = 16;
pub const MAX_JSON_NODES: usize = 6_000_000;
pub const MAX_DIAGNOSTICS: usize = 128;
pub const MAX_RECORD_INDEX: u64 = 9_007_199_254_740_991;

/// 内容摘要用于当前私有数据集内的逻辑身份，不含文件路径或网站回放 ID。
pub fn source_id(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

/// ID 由外层 source_id 限定身份域，跨来源不能直接合并事实集合。
/// 源字段不能含冒号，确保协议字符串无歧义，并可供浏览器同步校验。
pub fn fact_id(_source_id: &str, source: &SourceRef) -> String {
    format!(
        "fact:{}:{}:{}",
        source.record_index, source.field, source.sub_index
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct AnalysisPayload(pub Value);

impl AnalysisPayload {
    pub fn from_envelope(envelope: &AnalysisEnvelope) -> Result<Self, serde_json::Error> {
        serde_json::to_value(envelope).map(Self)
    }

    pub fn validated(
        &self,
        context: &ValidationContext<'_>,
    ) -> Result<ValidatedAnalysis, AnalysisValidationError> {
        // 先识别版本。未来版本不能强套当前结构，也不能假装支持未知派生。
        let version = self.0.get("schema_version").and_then(Value::as_str);
        match version {
            Some(SCHEMA_VERSION) => {}
            Some(_) => return Err(AnalysisValidationError::UnsupportedVersion),
            None => return Err(AnalysisValidationError::InvalidStructure),
        }
        check_json_budget(&self.0)?;
        let envelope: AnalysisEnvelope = serde_json::from_value(self.0.clone())
            .map_err(|_| AnalysisValidationError::InvalidStructure)?;
        envelope.validate_inner(context)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GenerationState {
    Available,
    Partial,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    DamageReceived,
    CumulativeEnemy,
    CumulativeSpot,
    CumulativeAgro,
    Hp,
    MaxHp,
    RegeneratedHealth,
    RegenerationHealth,
    BattleResult,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChannelState {
    Available,
    Partial,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChannelAvailability {
    pub channel: Channel,
    pub availability: ChannelState,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub record_index: u64,
    pub field: String,
    pub sub_index: u32,
}

impl SourceRef {
    pub fn new(record_index: u64, field: impl Into<String>, sub_index: u32) -> Self {
        Self {
            record_index,
            field: field.into(),
            sub_index,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub t_s: f64,
    pub record_index: u64,
    pub sub_index: u32,
}

impl Stamp {
    pub fn new(t_s: f64, record_index: u64, sub_index: u32) -> Self {
        Self {
            t_s,
            record_index,
            sub_index,
        }
    }

    fn no_later_than(self, other: Self) -> bool {
        self.t_s <= other.t_s
            && (self.record_index, self.sub_index) <= (other.record_index, other.sub_index)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    DamageReceived,
    CumulativeStatistic,
    Hp,
    MaxHp,
    RegeneratedHealth,
    RegenerationHealth,
    BattleResult,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StatCategory {
    Enemy,
    Spot,
    Agro,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StatisticState {
    FirstObserved,
    NewWeaponObserved,
    Observed,
    ResetObserved,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceFact {
    pub id: String,
    pub source: SourceRef,
    pub available_at: Stamp,
    pub object_id: Option<String>,
    pub actor_object_id: Option<String>,
    pub kind: FactKind,
    pub value: Option<f64>,
    pub category: Option<StatCategory>,
    pub weapon: Option<String>,
    /// 缺失表示旧合同没有提供更新分类，不从缺失推断首次或连续覆盖。
    pub statistic_state: Option<StatisticState>,
    /// 原通知的累计计数，尚不解释为命中次数等产品指标。
    pub count: Option<i64>,
}

impl EvidenceFact {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        source: SourceRef,
        available_at: Stamp,
        object_id: Option<String>,
        actor_object_id: Option<String>,
        kind: FactKind,
        value: Option<f64>,
    ) -> Self {
        Self {
            id,
            source,
            available_at,
            object_id,
            actor_object_id,
            kind,
            value,
            category: None,
            weapon: None,
            statistic_state: None,
            count: None,
        }
    }

    fn channel(&self) -> Result<Channel, AnalysisValidationError> {
        Ok(match self.kind {
            FactKind::DamageReceived => Channel::DamageReceived,
            FactKind::CumulativeStatistic => match self.category {
                Some(StatCategory::Enemy) => Channel::CumulativeEnemy,
                Some(StatCategory::Spot) => Channel::CumulativeSpot,
                Some(StatCategory::Agro) => Channel::CumulativeAgro,
                None => return Err(AnalysisValidationError::InvalidFact),
            },
            FactKind::Hp => Channel::Hp,
            FactKind::MaxHp => Channel::MaxHp,
            FactKind::RegeneratedHealth => Channel::RegeneratedHealth,
            FactKind::RegenerationHealth => Channel::RegenerationHealth,
            FactKind::BattleResult => Channel::BattleResult,
        })
    }
}

/// TP15 的占位合同只允许空集合；不可将输入校验成功宣称为派生可用。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub id: String,
    pub available_at: Stamp,
    pub fact_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SegmentRevision {
    pub id: String,
    pub available_at: Stamp,
    pub fact_ids: Vec<String>,
    pub metric_ids: Vec<String>,
    pub supersedes: Option<String>,
}

/// 诊断使用有限代码；不把错误堆栈、原包、路径及账号标识带入用户数据。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    ObservedInputOnly,
    ObservationLimited,
    MissingSelfObject,
    MissingChannel,
    ParserTruncated,
    BudgetExceeded,
    UnverifiedBuild,
    CumulativeReset,
    MissingBattleResult,
    AttributionUnverified,
    InvalidInput,
    ClockRegression,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub channel: Option<Channel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnalysisEnvelope {
    pub schema_version: String,
    pub source_id: String,
    pub generation_state: GenerationState,
    pub channels: Vec<ChannelAvailability>,
    pub facts: Vec<EvidenceFact>,
    pub metrics: Vec<Metric>,
    pub revisions: Vec<SegmentRevision>,
    pub diagnostics: Vec<Diagnostic>,
    /// 首次收到胜负通知的稳定通知点；不是推断的真实战斗结束时刻。
    pub result_available_at: Option<Stamp>,
}

pub type Envelope = AnalysisEnvelope;

pub struct ValidationContext<'a> {
    pub object_ids: &'a HashSet<String>,
    pub self_object_id: Option<&'a str>,
    pub recorded_end_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedAnalysis {
    pub state: GenerationState,
    pub envelope: AnalysisEnvelope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AnalysisValidationError {
    #[error("不支持的分析版本")]
    UnsupportedVersion,
    #[error("分析结构无效或含未允许字段")]
    InvalidStructure,
    #[error("分析超过资源预算")]
    BudgetExceeded,
    #[error("分析来源身份无效")]
    InvalidSource,
    #[error("事实身份与来源不匹配或重复")]
    InvalidIdentity,
    #[error("分析值或事实语义无效")]
    InvalidFact,
    #[error("分析引用未知对象或本舰归属无效")]
    InvalidObject,
    #[error("分析时间或源记录顺序无效")]
    InvalidTime,
    #[error("分析通道与生成状态不一致")]
    InvalidAvailability,
    #[error("分析引用缺失或重复")]
    InvalidReference,
    #[error("分析引用未来证据")]
    FutureReference,
    #[error("本版本尚不支持非空指标或片段派生")]
    UnsupportedDerivations,
}

impl AnalysisEnvelope {
    pub fn input(source_id: String, channels: Vec<ChannelAvailability>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION.into(),
            source_id,
            generation_state: GenerationState::Partial,
            channels,
            facts: vec![],
            metrics: vec![],
            revisions: vec![],
            diagnostics: vec![Diagnostic {
                code: DiagnosticCode::ObservedInputOnly,
                channel: None,
            }],
            result_available_at: None,
        }
    }

    pub fn validate(
        &self,
        context: &ValidationContext<'_>,
    ) -> Result<ValidatedAnalysis, AnalysisValidationError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(AnalysisValidationError::UnsupportedVersion);
        }
        let value =
            serde_json::to_value(self).map_err(|_| AnalysisValidationError::InvalidStructure)?;
        check_json_budget(&value)?;
        self.validate_inner(context)
    }

    fn validate_inner(
        &self,
        context: &ValidationContext<'_>,
    ) -> Result<ValidatedAnalysis, AnalysisValidationError> {
        use AnalysisValidationError as Error;
        if self.schema_version != SCHEMA_VERSION {
            return Err(Error::UnsupportedVersion);
        }
        if self.facts.len() > MAX_FACTS
            || self.diagnostics.len() > MAX_DIAGNOSTICS
            || self.metrics.len() > MAX_FACTS
            || self.revisions.len() > MAX_FACTS
        {
            return Err(Error::BudgetExceeded);
        }
        if !digest_id(&self.source_id, "") {
            return Err(Error::InvalidSource);
        }
        if context.recorded_end_s.is_some_and(|end| !end.is_finite()) {
            return Err(Error::InvalidTime);
        }
        let mut channels = HashMap::new();
        for item in &self.channels {
            if channels.insert(item.channel, item.availability).is_some() {
                return Err(Error::InvalidAvailability);
            }
        }
        if self.channels.len() > 9 {
            return Err(Error::InvalidAvailability);
        }
        if let Some(id) = context.self_object_id
            && !context.object_ids.contains(id)
        {
            return Err(Error::InvalidObject);
        }
        let mut facts = HashMap::new();
        let mut sources = HashSet::new();
        let mut previous: Option<Stamp> = None;
        let mut first_result = None;
        for fact in &self.facts {
            if !protocol_token(&fact.source.field) || fact.source.field.contains(':') {
                return Err(Error::InvalidSource);
            }
            if fact.id != fact_id(&self.source_id, &fact.source)
                || !sources.insert(&fact.source)
                || facts.insert(fact.id.as_str(), fact.available_at).is_some()
            {
                return Err(Error::InvalidIdentity);
            }
            let stamp = fact.available_at;
            if !stamp.t_s.is_finite()
                || stamp.record_index > MAX_RECORD_INDEX
                || context.recorded_end_s.is_some_and(|end| stamp.t_s > end)
                || stamp.record_index != fact.source.record_index
                || stamp.sub_index != fact.source.sub_index
                || previous.is_some_and(|last| {
                    !last.no_later_than(stamp)
                        || (last.record_index == stamp.record_index && last.t_s != stamp.t_s)
                })
            {
                return Err(Error::InvalidTime);
            }
            previous = Some(stamp);
            for id in [&fact.object_id, &fact.actor_object_id]
                .into_iter()
                .flatten()
            {
                if !context.object_ids.contains(id) {
                    return Err(Error::InvalidObject);
                }
            }
            if fact.kind == FactKind::BattleResult {
                if fact.value.is_some()
                    || fact.category.is_some()
                    || fact.weapon.is_some()
                    || fact.statistic_state.is_some()
                    || fact.count.is_some()
                    || fact.object_id.is_some()
                    || fact.actor_object_id.is_some()
                {
                    return Err(Error::InvalidFact);
                }
                first_result.get_or_insert(stamp);
            } else {
                let value = fact.value.ok_or(Error::InvalidFact)?;
                if !value.is_finite() || value < 0.0 {
                    return Err(Error::InvalidFact);
                }
                let self_id = context.self_object_id.ok_or(Error::InvalidObject)?;
                if fact.kind == FactKind::DamageReceived {
                    if fact.object_id.as_deref() != Some(self_id)
                        && fact.actor_object_id.as_deref() != Some(self_id)
                    {
                        return Err(Error::InvalidObject);
                    }
                } else if fact.object_id.as_deref() != Some(self_id)
                    || fact.actor_object_id.is_some()
                {
                    return Err(Error::InvalidObject);
                }
                if fact.kind == FactKind::CumulativeStatistic {
                    if fact.category.is_none()
                        || !fact.weapon.as_deref().is_some_and(protocol_token)
                        || fact
                            .count
                            .is_some_and(|count| count < 0 || count > MAX_RECORD_INDEX as i64)
                    {
                        return Err(Error::InvalidFact);
                    }
                } else if fact.category.is_some()
                    || fact.statistic_state.is_some()
                    || fact.count.is_some()
                    || (fact.kind != FactKind::DamageReceived && fact.weapon.is_some())
                    || fact.weapon.as_deref().is_some_and(|w| !protocol_token(w))
                {
                    return Err(Error::InvalidFact);
                }
            }
            if !matches!(
                channels.get(&fact.channel()?),
                Some(ChannelState::Available | ChannelState::Partial)
            ) {
                return Err(Error::InvalidAvailability);
            }
        }
        if first_result != self.result_available_at {
            return Err(Error::InvalidTime);
        }
        if self.generation_state == GenerationState::Unavailable && !self.facts.is_empty() {
            return Err(Error::InvalidAvailability);
        }
        // 本期只提供事实输入；不可用 Available 声称完整的片段生成完成。
        if self.generation_state == GenerationState::Available {
            return Err(Error::UnsupportedDerivations);
        }
        let mut metrics = HashMap::new();
        for metric in &self.metrics {
            if !protocol_token(&metric.id)
                || metrics
                    .insert(metric.id.as_str(), metric.available_at)
                    .is_some()
            {
                return Err(Error::InvalidReference);
            }
            validate_references(&metric.fact_ids, metric.available_at, &facts)?;
        }
        let mut revisions = HashMap::new();
        for revision in &self.revisions {
            if !protocol_token(&revision.id) || revisions.contains_key(revision.id.as_str()) {
                return Err(Error::InvalidReference);
            }
            validate_references(&revision.fact_ids, revision.available_at, &facts)?;
            validate_references(&revision.metric_ids, revision.available_at, &metrics)?;
            if let Some(id) = &revision.supersedes {
                validate_references(std::slice::from_ref(id), revision.available_at, &revisions)?;
            }
            revisions.insert(revision.id.as_str(), revision.available_at);
        }
        if !self.metrics.is_empty() || !self.revisions.is_empty() {
            return Err(Error::UnsupportedDerivations);
        }
        Ok(ValidatedAnalysis {
            state: self.generation_state,
            envelope: self.clone(),
        })
    }
}

fn validate_references(
    ids: &[String],
    at: Stamp,
    known: &HashMap<&str, Stamp>,
) -> Result<(), AnalysisValidationError> {
    if !at.t_s.is_finite() || at.record_index > MAX_RECORD_INDEX {
        return Err(AnalysisValidationError::InvalidTime);
    }
    let mut unique = HashSet::new();
    for id in ids {
        if !unique.insert(id) {
            return Err(AnalysisValidationError::InvalidReference);
        }
        let fact_at = known
            .get(id.as_str())
            .ok_or(AnalysisValidationError::InvalidReference)?;
        if !fact_at.no_later_than(at) {
            return Err(AnalysisValidationError::FutureReference);
        }
    }
    Ok(())
}

fn digest_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn protocol_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b':'))
        && !value.contains("..")
}

fn check_json_budget(value: &Value) -> Result<(), AnalysisValidationError> {
    let mut pending = vec![(value, 0usize)];
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while let Some((item, depth)) = pending.pop() {
        nodes += 1;
        if nodes > MAX_JSON_NODES || depth > MAX_JSON_DEPTH {
            return Err(AnalysisValidationError::BudgetExceeded);
        }
        bytes = bytes.saturating_add(2);
        match item {
            Value::Object(map) => {
                for (key, child) in map {
                    bytes = bytes.saturating_add(key.len().saturating_mul(6).saturating_add(4));
                    pending.push((child, depth + 1));
                }
            }
            Value::Array(items) => {
                if items.len() > MAX_FACTS {
                    return Err(AnalysisValidationError::BudgetExceeded);
                }
                pending.extend(items.iter().map(|child| (child, depth + 1)));
            }
            Value::String(text) => bytes = bytes.saturating_add(text.len().saturating_mul(6)),
            Value::Number(_) => bytes = bytes.saturating_add(32),
            Value::Bool(_) | Value::Null => bytes = bytes.saturating_add(5),
        }
        if bytes > MAX_PAYLOAD_BYTES {
            return Err(AnalysisValidationError::BudgetExceeded);
        }
    }
    Ok(())
}

/// 已验证输入的事实内容摘要；派生、修订日志与 v2 发布身份使用同一值。
///
/// 该值覆盖完整 envelope（含通道状态、诊断与结果边界）与校验上下文，只能由
/// [`derive::VerifiedInput::verify`] 重验后复算，不从 wire 自称或缓存行反造。
pub fn input_digest(input: &derive::VerifiedInput) -> &str {
    input.input_digest()
}

/// 合并参数身份规范串；`None` 表示只做结构去重，不使用隐含默认阈值。
pub fn parameters_identity(parameters: Option<&segments::MergeParameters>) -> Option<String> {
    parameters.map(|value| value.identity())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn objects() -> HashSet<String> {
        ["self".into(), "enemy".into()].into_iter().collect()
    }

    fn context(objects: &HashSet<String>) -> ValidationContext<'_> {
        ValidationContext {
            object_ids: objects,
            self_object_id: Some("self"),
            recorded_end_s: Some(100.0),
        }
    }

    fn input() -> AnalysisEnvelope {
        AnalysisEnvelope::input(
            source_id(b"private replay bytes"),
            vec![
                ChannelAvailability {
                    channel: Channel::Hp,
                    availability: ChannelState::Partial,
                },
                ChannelAvailability {
                    channel: Channel::CumulativeEnemy,
                    availability: ChannelState::Partial,
                },
                ChannelAvailability {
                    channel: Channel::DamageReceived,
                    availability: ChannelState::Partial,
                },
                ChannelAvailability {
                    channel: Channel::BattleResult,
                    availability: ChannelState::Partial,
                },
            ],
        )
    }

    fn hp(
        envelope: &AnalysisEnvelope,
        t_s: f64,
        record: u64,
        sub: u32,
        value: f64,
    ) -> EvidenceFact {
        let source = SourceRef::new(record, "health", sub);
        EvidenceFact::new(
            fact_id(&envelope.source_id, &source),
            source,
            Stamp::new(t_s, record, sub),
            Some("self".into()),
            None,
            FactKind::Hp,
            Some(value),
        )
    }

    #[test]
    fn content_identity_is_sha256_without_path() {
        assert_eq!(
            source_id(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(source_id(b"abc"), source_id(b"abcd"));
    }

    #[test]
    fn same_values_different_records_or_subitems_remain_distinct() {
        let mut envelope = input();
        envelope.facts = vec![
            hp(&envelope, -1.0, 0, 0, 0.0),
            hp(&envelope, -1.0, 0, 1, 0.0),
            hp(&envelope, 0.0, 1, 0, 0.0),
        ];
        assert_eq!(
            envelope.validate(&context(&objects())).unwrap().state,
            GenerationState::Partial
        );
        assert_ne!(envelope.facts[0].id, envelope.facts[1].id);
        assert_ne!(envelope.facts[1].id, envelope.facts[2].id);
    }

    #[test]
    fn repeated_source_and_spoofed_identity_are_rejected() {
        let mut envelope = input();
        let fact = hp(&envelope, 1.0, 1, 0, 20.0);
        envelope.facts = vec![fact.clone(), fact];
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidIdentity)
        );
        envelope.facts.truncate(1);
        envelope.facts[0].id.push('x');
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidIdentity)
        );
    }

    #[test]
    fn zero_is_known_but_absent_value_is_invalid() {
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, 0.0, 1, 0, 0.0));
        assert!(envelope.validate(&context(&objects())).is_ok());
        envelope.facts[0].value = None;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidFact)
        );
    }

    #[test]
    fn cumulative_reset_is_preserved_without_derived_negative_damage() {
        let mut envelope = input();
        for (record, value) in [(1, 100.0), (2, 50.0)] {
            let source = SourceRef::new(record, "DamageStat.enemy.HE", 0);
            let mut fact = EvidenceFact::new(
                fact_id(&envelope.source_id, &source),
                source,
                Stamp::new(record as f64, record, 0),
                Some("self".into()),
                None,
                FactKind::CumulativeStatistic,
                Some(value),
            );
            fact.category = Some(StatCategory::Enemy);
            fact.weapon = Some("HE".into());
            envelope.facts.push(fact);
        }
        let validated = envelope.validate(&context(&objects())).unwrap();
        assert_eq!(validated.envelope.facts[1].value, Some(50.0));
        assert!(validated.envelope.metrics.is_empty());
    }

    #[test]
    fn cumulative_markers_and_counts_are_optional_bounded_and_kind_specific() {
        let mut envelope = input();
        let source = SourceRef::new(1, "DamageStat.enemy.MainHe", 0);
        let mut fact = EvidenceFact::new(
            fact_id(&envelope.source_id, &source),
            source,
            Stamp::new(1.0, 1, 0),
            Some("self".into()),
            None,
            FactKind::CumulativeStatistic,
            Some(100.0),
        );
        fact.category = Some(StatCategory::Enemy);
        fact.weapon = Some("MainHe".into());
        envelope.facts.push(fact);
        assert!(envelope.validate(&context(&objects())).is_ok());
        for marker in [
            StatisticState::FirstObserved,
            StatisticState::NewWeaponObserved,
            StatisticState::Observed,
            StatisticState::ResetObserved,
        ] {
            envelope.facts[0].statistic_state = Some(marker);
            envelope.facts[0].count = Some(0);
            assert!(envelope.validate(&context(&objects())).is_ok());
        }
        for count in [-1, MAX_RECORD_INDEX as i64 + 1] {
            envelope.facts[0].count = Some(count);
            assert_eq!(
                envelope.validate(&context(&objects())),
                Err(AnalysisValidationError::InvalidFact)
            );
        }
        envelope.facts[0].count = Some(MAX_RECORD_INDEX as i64);
        assert!(envelope.validate(&context(&objects())).is_ok());
        let mut old = serde_json::to_value(&envelope).unwrap();
        old["facts"][0]
            .as_object_mut()
            .unwrap()
            .remove("statistic_state");
        old["facts"][0].as_object_mut().unwrap().remove("count");
        assert!(AnalysisPayload(old).validated(&context(&objects())).is_ok());
        envelope.facts[0] = hp(&envelope, 1.0, 1, 0, 100.0);
        envelope.facts[0].statistic_state = Some(StatisticState::Observed);
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidFact)
        );
        envelope.facts[0].statistic_state = None;
        envelope.facts[0].count = Some(0);
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidFact)
        );
    }

    #[test]
    fn damage_unknown_actor_is_not_a_fake_zero_or_object() {
        let mut envelope = input();
        let source = SourceRef::new(1, "OnDamageReceived", 0);
        envelope.facts.push(EvidenceFact::new(
            fact_id(&envelope.source_id, &source),
            source,
            Stamp::new(1.0, 1, 0),
            Some("self".into()),
            None,
            FactKind::DamageReceived,
            Some(0.0),
        ));
        assert!(envelope.validate(&context(&objects())).is_ok());
        envelope.facts[0].actor_object_id = Some("unknown-player-id".into());
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidObject)
        );
        envelope.facts[0].actor_object_id = None;
        envelope.facts[0].object_id = None;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidObject)
        );
    }

    #[test]
    fn negative_initial_clock_is_valid_but_nonfinite_time_and_values_are_not() {
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, -30.0, 0, 0, 100.0));
        assert!(envelope.validate(&context(&objects())).is_ok());
        for time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 101.0] {
            envelope.facts[0].available_at.t_s = time;
            assert_eq!(
                envelope.validate(&context(&objects())),
                Err(AnalysisValidationError::InvalidTime)
            );
        }
        envelope.facts[0].available_at.t_s = -30.0;
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            envelope.facts[0].value = Some(value);
            assert_eq!(
                envelope.validate(&context(&objects())),
                Err(AnalysisValidationError::InvalidFact)
            );
        }
    }

    #[test]
    fn source_order_and_available_at_must_match() {
        let mut envelope = input();
        envelope.facts = vec![
            hp(&envelope, 2.0, 2, 0, 100.0),
            hp(&envelope, 1.0, 3, 0, 50.0),
        ];
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidTime)
        );
        envelope.facts.truncate(1);
        envelope.facts[0].available_at.sub_index = 1;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidTime)
        );
        envelope.facts = vec![
            hp(&envelope, 1.0, 1, 0, 100.0),
            hp(&envelope, 2.0, 1, 1, 50.0),
        ];
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidTime)
        );
    }

    #[test]
    fn nonself_or_dangling_object_is_rejected() {
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, 0.0, 0, 0, 0.0));
        for id in ["enemy", "missing"] {
            envelope.facts[0].object_id = Some(id.into());
            assert_eq!(
                envelope.validate(&context(&objects())),
                Err(AnalysisValidationError::InvalidObject)
            );
        }
    }

    #[test]
    fn result_boundary_is_not_reconstructed_from_record_end() {
        let mut envelope = input();
        let source = SourceRef::new(1, "battle_result", 0);
        let result = Stamp::new(50.0, 1, 0);
        envelope.facts.push(EvidenceFact::new(
            fact_id(&envelope.source_id, &source),
            source,
            result,
            None,
            None,
            FactKind::BattleResult,
            None,
        ));
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidTime)
        );
        envelope.result_available_at = Some(result);
        envelope.facts.push(hp(&envelope, 60.0, 2, 0, 50.0));
        assert!(envelope.validate(&context(&objects())).is_ok());
        assert_eq!(envelope.result_available_at, Some(result));
    }

    #[test]
    fn raw_payload_does_not_break_base_deserialization_or_roundtrip() {
        #[derive(Debug, Serialize, Deserialize)]
        struct Base {
            existing: u32,
            analysis: Option<AnalysisPayload>,
        }
        for bad in [
            json!(false),
            json!([1, 2]),
            json!({"schema_version":"future", "arbitrary":{"a":1}}),
        ] {
            let value = json!({"existing":5,"analysis":bad});
            let base: Base = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&base).unwrap(), value);
            assert!(
                base.analysis
                    .unwrap()
                    .validated(&context(&objects()))
                    .is_err()
            );
        }
    }

    #[test]
    fn unknown_version_is_unsupported_before_current_schema_validation() {
        let payload =
            AnalysisPayload(json!({"schema_version":"wbr.analysis/v200","db_id":42,"facts":false}));
        assert_eq!(
            payload.validated(&context(&objects())),
            Err(AnalysisValidationError::UnsupportedVersion)
        );
    }

    #[test]
    fn arbitrary_fields_and_sensitive_nested_fields_fail_closed() {
        let envelope = input();
        let mut value = serde_json::to_value(&envelope).unwrap();
        value["source_path"] = json!("D:/private.wowsreplay");
        assert_eq!(
            AnalysisPayload(value).validated(&context(&objects())),
            Err(AnalysisValidationError::InvalidStructure)
        );
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, 0.0, 0, 0, 0.0));
        let mut value = serde_json::to_value(&envelope).unwrap();
        value["facts"][0]["source"]["db_id"] = json!(1234);
        assert_eq!(
            AnalysisPayload(value).validated(&context(&objects())),
            Err(AnalysisValidationError::InvalidStructure)
        );
    }

    #[test]
    fn dangling_duplicate_and_future_references_are_rejected_before_unsupported() {
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, 2.0, 2, 0, 0.0));
        envelope.metrics.push(Metric {
            id: "metric-1".into(),
            available_at: Stamp::new(3.0, 3, 0),
            fact_ids: vec!["missing".into()],
        });
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidReference)
        );
        envelope.metrics[0].fact_ids = vec![envelope.facts[0].id.clone(); 2];
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidReference)
        );
        envelope.metrics[0].fact_ids.truncate(1);
        envelope.metrics[0].available_at = Stamp::new(1.0, 1, 0);
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::FutureReference)
        );
        envelope.metrics[0].available_at = Stamp::new(3.0, 3, 0);
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::UnsupportedDerivations)
        );
    }

    #[test]
    fn revision_cannot_reference_missing_metric_or_future_revision() {
        let mut envelope = input();
        envelope.revisions.push(SegmentRevision {
            id: "revision-1".into(),
            available_at: Stamp::new(3.0, 3, 0),
            fact_ids: vec![],
            metric_ids: vec!["missing".into()],
            supersedes: None,
        });
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidReference)
        );
        envelope.revisions[0].metric_ids.clear();
        envelope.revisions[0].supersedes = Some("revision-2".into());
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidReference)
        );
        envelope.revisions[0].supersedes = None;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::UnsupportedDerivations)
        );
    }

    #[test]
    fn channel_state_cannot_claim_missing_facts_are_known() {
        let mut envelope = input();
        envelope.facts.push(hp(&envelope, 0.0, 0, 0, 0.0));
        envelope.channels[0].availability = ChannelState::Unknown;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::InvalidAvailability)
        );
        envelope.channels[0].availability = ChannelState::Partial;
        envelope.generation_state = GenerationState::Available;
        assert_eq!(
            envelope.validate(&context(&objects())),
            Err(AnalysisValidationError::UnsupportedDerivations)
        );
    }

    #[test]
    fn size_depth_and_fact_budgets_are_bounded() {
        let mut deep = Value::Null;
        for _ in 0..MAX_JSON_DEPTH + 1 {
            deep = json!([deep]);
        }
        let payload = AnalysisPayload(json!({"schema_version": SCHEMA_VERSION, "nested":deep}));
        assert_eq!(
            payload.validated(&context(&objects())),
            Err(AnalysisValidationError::BudgetExceeded)
        );
        let huge = AnalysisPayload(
            json!({"schema_version":SCHEMA_VERSION,"blob":"x".repeat(MAX_PAYLOAD_BYTES / 6 + 1)}),
        );
        assert_eq!(
            huge.validated(&context(&objects())),
            Err(AnalysisValidationError::BudgetExceeded)
        );
        let envelope = input();
        let mut value = serde_json::to_value(envelope).unwrap();
        value["facts"] = Value::Array(vec![Value::Null; MAX_FACTS + 1]);
        assert_eq!(
            AnalysisPayload(value).validated(&context(&objects())),
            Err(AnalysisValidationError::BudgetExceeded)
        );
    }
}
