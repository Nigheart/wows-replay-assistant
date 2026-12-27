//! 在旧采样过滤前保留输入通知；最终归属核对不依赖昵称或固定实体 ID。

use std::collections::{BTreeSet, HashMap, HashSet};

use wows_replays::analyzer::decoder::DecodedPacketPayload;
use wows_replays::packet2::PacketType;
use wowsunpack::game_types::DamageStatCategory;
use wowsunpack::rpc::typedefs::ArgValue;

use crate::analysis::{
    AnalysisEnvelope, AnalysisPayload, Channel, ChannelAvailability, ChannelState, Diagnostic,
    DiagnosticCode, EvidenceFact, FactKind, GenerationState, SourceRef, Stamp, StatCategory,
    StatisticState, ValidationContext, fact_id,
};
use crate::dataset::RosterEntry;

// 采集与最终发布分别有界；本期只提供本舰输入，不承诺完整事件覆盖。
const MAX_RAW_FACTS: usize = 20_000;
const MAX_PUBLISHED_FACTS: usize = 8_000;

struct RawFact {
    clock: f64,
    record: u64,
    sub: u32,
    field: String,
    object: Option<u32>,
    actor: Option<u32>,
    receiver: Option<u32>,
    kind: FactKind,
    value: Option<f64>,
    category: Option<StatCategory>,
    weapon: Option<String>,
    count: Option<i64>,
}

#[derive(Default)]
pub(super) struct AnalysisInput {
    facts: Vec<RawFact>,
    avatars: BTreeSet<u32>,
    own_ships: BTreeSet<u32>,
    avatar_ships: HashMap<u32, u32>,
    ship_owners: HashMap<u32, u32>,
    battle_logic: HashSet<u32>,
    avatar_conflicts: HashSet<u32>,
    owner_conflicts: HashSet<u32>,
    result: Option<RawFact>,
    issues: Vec<Diagnostic>,
}

impl AnalysisInput {
    fn issue(&mut self, code: DiagnosticCode) {
        let item = Diagnostic {
            code,
            channel: None,
        };
        if !self.issues.contains(&item) {
            self.issues.push(item);
        }
    }

    fn push(&mut self, fact: RawFact) {
        // 首个真实结算通知单独保留，不能被全舰输入预算吞掉。
        if fact.kind == FactKind::BattleResult {
            if self.result.is_none() && fact.clock.is_finite() {
                self.result = Some(fact);
            }
            return;
        }
        if self.facts.len() >= MAX_RAW_FACTS {
            self.issue(DiagnosticCode::BudgetExceeded);
        } else if !fact.clock.is_finite() || fact.value.is_some_and(|v| !v.is_finite() || v < 0.0) {
            self.issue(DiagnosticCode::InvalidInput);
        } else {
            self.facts.push(fact);
        }
    }

    fn properties(
        &mut self,
        record: u64,
        clock: f64,
        entity: u32,
        props: &HashMap<&str, ArgValue<'_>>,
        prefix: &str,
    ) {
        for (sub, (name, kind)) in [
            ("health", FactKind::Hp),
            ("maxHealth", FactKind::MaxHp),
            ("regeneratedHealth", FactKind::RegeneratedHealth),
            ("regenerationHealth", FactKind::RegenerationHealth),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(value) = props.get(name) {
                if let Some(value) = super::arg_f64(value) {
                    self.push(RawFact {
                        clock,
                        record,
                        sub: sub as u32,
                        field: format!("{prefix}.{name}"),
                        object: Some(entity),
                        actor: None,
                        receiver: None,
                        kind,
                        value: Some(value),
                        category: None,
                        weapon: None,
                        count: None,
                    });
                } else {
                    self.issue(DiagnosticCode::InvalidInput);
                }
            }
        }
    }

    fn avatar(&mut self, entity: u32, props: &HashMap<&str, ArgValue<'_>>) {
        self.avatars.insert(entity);
        if let Some(ship) = props.get("ownShipId").and_then(ArgValue::as_u32)
            && self
                .avatar_ships
                .insert(entity, ship)
                .is_some_and(|old| old != ship)
        {
            self.avatar_conflicts.insert(entity);
        }
    }

    pub(super) fn observe(
        &mut self,
        record: u64,
        clock: f64,
        raw: &PacketType<'_, '_>,
        payload: &DecodedPacketPayload<'_, '_, '_>,
    ) {
        if let PacketType::OwnShip(own) = raw {
            self.own_ships.insert(own.entity_id.raw());
        }
        match payload {
            DecodedPacketPayload::EntityCreate(c) => {
                let entity = c.entity_id.raw();
                if c.entity_type == "BattleLogic" {
                    self.battle_logic.insert(entity);
                }
                if c.entity_type == "Vehicle" {
                    if let Some(owner) = c.props.get("owner").and_then(ArgValue::as_u32)
                        && self
                            .ship_owners
                            .insert(entity, owner)
                            .is_some_and(|old| old != owner)
                    {
                        self.owner_conflicts.insert(entity);
                    }
                    self.properties(record, clock, entity, &c.props, "entity_create");
                }
            }
            DecodedPacketPayload::BasePlayerCreate(c) => {
                if c.entity_type == "Avatar" {
                    self.avatar(c.entity_id.raw(), &c.props);
                }
                self.properties(record, clock, c.entity_id.raw(), &c.props, "base_create");
            }
            DecodedPacketPayload::CellPlayerCreate(c) => {
                if c.entity_type == "Avatar" {
                    self.avatar(c.entity_id.raw(), &c.props);
                }
                self.properties(record, clock, c.entity_id.raw(), &c.props, "cell_create");
            }
            DecodedPacketPayload::EntityProperty(p) => {
                let kind = match p.property {
                    "health" => Some(FactKind::Hp),
                    "maxHealth" => Some(FactKind::MaxHp),
                    "regeneratedHealth" => Some(FactKind::RegeneratedHealth),
                    "regenerationHealth" => Some(FactKind::RegenerationHealth),
                    _ => None,
                };
                if let Some(kind) = kind {
                    if let Some(value) = super::arg_f64(&p.value) {
                        self.push(RawFact {
                            clock,
                            record,
                            sub: 0,
                            field: p.property.into(),
                            object: Some(p.entity_id.raw()),
                            actor: None,
                            receiver: None,
                            kind,
                            value: Some(value),
                            category: None,
                            weapon: None,
                            count: None,
                        });
                    } else {
                        self.issue(DiagnosticCode::InvalidInput);
                    }
                }
                if p.property == "battleResult"
                    && self.battle_logic.contains(&p.entity_id.raw())
                    && clock > 0.0
                    && super::arg_dict(&p.value)
                        .and_then(|d| d.get("winnerTeamId"))
                        .and_then(ArgValue::as_i64)
                        .is_some_and(|winner| winner >= -1)
                {
                    self.push(RawFact {
                        clock,
                        record,
                        sub: 0,
                        field: "battle_result".into(),
                        object: None,
                        actor: None,
                        receiver: None,
                        kind: FactKind::BattleResult,
                        value: None,
                        category: None,
                        weapon: None,
                        count: None,
                    });
                }
            }
            DecodedPacketPayload::DamageReceived { victim, aggressors } => {
                for (sub, a) in aggressors.iter().enumerate() {
                    self.push(RawFact {
                        clock,
                        record,
                        sub: sub as u32,
                        field: "damage_received".into(),
                        object: Some(victim.raw()),
                        actor: Some(a.aggressor.raw()),
                        receiver: None,
                        kind: FactKind::DamageReceived,
                        value: Some(f64::from(a.damage)),
                        category: None,
                        weapon: None,
                        count: None,
                    });
                }
            }
            DecodedPacketPayload::DamageStat(entries) => {
                let receiver = match raw {
                    PacketType::EntityMethod(m) => Some(m.entity_id.raw()),
                    _ => None,
                };
                let mut selected = Vec::new();
                for e in entries {
                    let (category, key) = match e.category.known() {
                        Some(DamageStatCategory::Enemy) => (StatCategory::Enemy, "enemy"),
                        Some(DamageStatCategory::Spot) => (StatCategory::Spot, "spot"),
                        Some(DamageStatCategory::Agro) => (StatCategory::Agro, "agro"),
                        _ => continue,
                    };
                    // 协议字典的键提供身份；不依赖随机迭代顺序或未知原始文本。
                    let weapon = e
                        .weapon
                        .known()
                        .map(|weapon| format!("{weapon:?}"))
                        .or_else(|| {
                            e.weapon
                                .unknown()?
                                .parse::<u32>()
                                .ok()
                                .map(|raw| format!("unknown_{raw}"))
                        });
                    if let Some(weapon) = weapon {
                        selected.push((
                            format!("{key}.{weapon}"),
                            category,
                            weapon,
                            e.total,
                            e.count,
                        ));
                    } else {
                        self.issue(DiagnosticCode::InvalidInput);
                    }
                }
                selected.sort_by(|a, b| a.0.cmp(&b.0));
                for (sub, (key, category, weapon, value, count)) in selected.into_iter().enumerate()
                {
                    self.push(RawFact {
                        clock,
                        record,
                        sub: sub as u32,
                        field: format!("damage_stat.{key}"),
                        object: None,
                        actor: None,
                        receiver,
                        kind: FactKind::CumulativeStatistic,
                        value: Some(value),
                        category: Some(category),
                        weapon: Some(weapon),
                        count: if (0..=9_007_199_254_740_991).contains(&count) {
                            Some(count)
                        } else {
                            None
                        },
                    });
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish(
        mut self,
        source_id: String,
        base_clock: f64,
        recorded_end_s: f64,
        roster: &[RosterEntry],
        self_player: Option<(u32, u32)>,
        truncated: bool,
        verified: bool,
    ) -> AnalysisPayload {
        let object_ids = roster
            .iter()
            .map(|r| r.object_id.clone())
            .collect::<HashSet<_>>();
        let self_object = roster
            .iter()
            .find(|r| r.is_self)
            .map(|r| r.object_id.as_str());
        let mapping = self_player.filter(|(ship, avatar)| {
            !self.avatar_conflicts.contains(avatar)
                && !self.owner_conflicts.contains(ship)
                && self.avatars.contains(avatar)
                && self.own_ships.len() == 1
                && self.own_ships.contains(ship)
                && self.avatar_ships.get(avatar) == Some(ship)
                && self.ship_owners.get(ship) == Some(avatar)
        });
        if mapping.is_none() {
            self.issue(DiagnosticCode::AttributionUnverified);
        }
        if self_object.is_none() {
            self.issue(DiagnosticCode::MissingSelfObject);
        }
        if truncated {
            self.issue(DiagnosticCode::ParserTruncated);
        }
        if !verified {
            self.issue(DiagnosticCode::UnverifiedBuild);
        }
        let mut envelope = AnalysisEnvelope::input(source_id, vec![]);
        let mut last_clock = None;
        let mut cumulative: HashMap<String, f64> = HashMap::new();
        let mut categories = HashSet::new();
        if let Some(result) = self.result.take() {
            self.facts.push(result);
        }
        self.facts.sort_by_key(|fact| (fact.record, fact.sub));
        for raw in self.facts {
            let is_self = |entity: Option<u32>| {
                entity.is_some_and(|id| self_object == Some(format!("ship:{id}").as_str()))
            };
            let scalar_avatar = mapping.is_some_and(|(_, avatar)| raw.object == Some(avatar));
            let scalar_ship = self_player.map(|p| p.0);
            let object_id = |entity: Option<u32>| {
                entity
                    .map(|id| format!("ship:{id}"))
                    .filter(|id| object_ids.contains(id))
            };
            let mut object = object_id(raw.object);
            let actor = object_id(raw.actor);
            let selected = match raw.kind {
                FactKind::BattleResult => true,
                FactKind::DamageReceived => is_self(raw.object) || is_self(raw.actor),
                FactKind::CumulativeStatistic => {
                    if mapping.is_some_and(|(_, avatar)| raw.receiver == Some(avatar)) {
                        object = self_object.map(str::to_owned);
                        true
                    } else {
                        false
                    }
                }
                _ => {
                    if scalar_avatar {
                        object = scalar_ship.map(|id| format!("ship:{id}"));
                    }
                    is_self(raw.object) || scalar_avatar
                }
            };
            if !selected {
                continue;
            }
            if raw.kind != FactKind::BattleResult && envelope.facts.len() >= MAX_PUBLISHED_FACTS - 1
            {
                let diagnostic = Diagnostic {
                    code: DiagnosticCode::BudgetExceeded,
                    channel: None,
                };
                if !envelope.diagnostics.contains(&diagnostic) {
                    envelope.diagnostics.push(diagnostic);
                }
                continue;
            }
            let t_s = raw.clock - base_clock;
            if !t_s.is_finite()
                || t_s > recorded_end_s
                || last_clock.is_some_and(|last| raw.clock < last)
            {
                let diagnostic = Diagnostic {
                    code: DiagnosticCode::ClockRegression,
                    channel: None,
                };
                if !envelope.diagnostics.contains(&diagnostic) {
                    envelope.diagnostics.push(diagnostic);
                }
                continue;
            }
            last_clock = Some(raw.clock);
            let source = SourceRef::new(raw.record, raw.field, raw.sub);
            let stamp = Stamp::new(t_s, raw.record, raw.sub);
            let mut fact = EvidenceFact::new(
                fact_id(&envelope.source_id, &source),
                source,
                stamp,
                object,
                actor,
                raw.kind,
                raw.value,
            );
            fact.category = raw.category;
            fact.weapon = raw.weapon;
            fact.count = raw.count;
            if fact.kind == FactKind::CumulativeStatistic {
                let key = fact.source.field.clone();
                let category = format!("{:?}", fact.category);
                let value = fact.value.expect("raw cumulative values are present");
                fact.statistic_state = Some(match cumulative.insert(key, value) {
                    Some(previous) if value < previous => {
                        let diagnostic = Diagnostic {
                            code: DiagnosticCode::CumulativeReset,
                            channel: None,
                        };
                        if !envelope.diagnostics.contains(&diagnostic) {
                            envelope.diagnostics.push(diagnostic);
                        }
                        StatisticState::ResetObserved
                    }
                    Some(_) => StatisticState::Observed,
                    None if categories.contains(&category) => StatisticState::NewWeaponObserved,
                    None => StatisticState::FirstObserved,
                });
                categories.insert(category);
            }
            if fact.kind == FactKind::BattleResult && envelope.result_available_at.is_none() {
                envelope.result_available_at = Some(stamp);
            }
            envelope.facts.push(fact);
        }
        envelope.diagnostics.extend(self.issues);
        if envelope.result_available_at.is_none() {
            envelope.diagnostics.push(Diagnostic {
                code: DiagnosticCode::MissingBattleResult,
                channel: None,
            });
        }
        for channel in [
            Channel::DamageReceived,
            Channel::CumulativeEnemy,
            Channel::CumulativeSpot,
            Channel::CumulativeAgro,
            Channel::Hp,
            Channel::MaxHp,
            Channel::RegeneratedHealth,
            Channel::RegenerationHealth,
            Channel::BattleResult,
        ] {
            let seen = envelope.facts.iter().any(|f| match channel {
                Channel::DamageReceived => f.kind == FactKind::DamageReceived,
                Channel::CumulativeEnemy => f.category == Some(StatCategory::Enemy),
                Channel::CumulativeSpot => f.category == Some(StatCategory::Spot),
                Channel::CumulativeAgro => f.category == Some(StatCategory::Agro),
                Channel::Hp => f.kind == FactKind::Hp,
                Channel::MaxHp => f.kind == FactKind::MaxHp,
                Channel::RegeneratedHealth => f.kind == FactKind::RegeneratedHealth,
                Channel::RegenerationHealth => f.kind == FactKind::RegenerationHealth,
                Channel::BattleResult => f.kind == FactKind::BattleResult,
            });
            envelope.channels.push(ChannelAvailability {
                channel,
                availability: if seen {
                    ChannelState::Partial
                } else {
                    ChannelState::Unknown
                },
            });
        }
        let context = ValidationContext {
            object_ids: &object_ids,
            self_object_id: self_object,
            recorded_end_s: Some(recorded_end_s),
        };
        if envelope.validate(&context).is_err() {
            // 分析独立降级；保留来源及有限诊断，不破坏已经可播放的核心数据。
            envelope.facts.clear();
            envelope.result_available_at = None;
            envelope.generation_state = GenerationState::Unavailable;
            for c in &mut envelope.channels {
                c.availability = ChannelState::Unknown;
            }
            envelope.diagnostics.push(Diagnostic {
                code: DiagnosticCode::InvalidInput,
                channel: None,
            });
        }
        if envelope.facts.is_empty() {
            envelope.generation_state = GenerationState::Unavailable;
        }
        AnalysisPayload::from_envelope(&envelope).expect("analysis fields are finite and bounded")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{GenerationState, source_id};
    use crate::dataset::TeamRelation;
    use wows_replays::analyzer::decoder::{DamageReceived, DamageStatEntry};
    use wows_replays::packet2::{
        EntityCreatePacket, EntityMethodPacket, EntityPropertyPacket, Rot3, Vec3,
    };
    use wowsunpack::game_types::DamageStatWeapon;
    use wowsunpack::recognized::Recognized;

    fn roster() -> Vec<RosterEntry> {
        [(1, true), (2, false)]
            .into_iter()
            .map(|(id, is_self)| RosterEntry {
                object_id: format!("ship:{id}"),
                display_name: None,
                ship_name: None,
                ship_name_fallback: None,
                ship_name_source: "unavailable".into(),
                ship_asset_key: None,
                ship_tier: None,
                is_supership: None,
                ship_class: None,
                team_id: None,
                relation: if is_self {
                    TeamRelation::Friendly
                } else {
                    TeamRelation::Enemy
                },
                is_self,
                is_bot: false,
            })
            .collect()
    }

    fn mapped_input() -> AnalysisInput {
        let mut input = AnalysisInput::default();
        input.own_ships.insert(1);
        input.avatar(10, &HashMap::from([("ownShipId", ArgValue::Uint32(1))]));
        owner(&mut input, 1, 10);
        input
    }

    fn owner(input: &mut AnalysisInput, ship: u32, avatar: u32) {
        let create = EntityCreatePacket {
            entity_id: ship.into(),
            spec_idx: 0,
            entity_type: "Vehicle",
            space_id: 0,
            vehicle_id: None,
            position: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            rotation: Rot3 {
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
            },
            state_length: 0,
            props: HashMap::from([("owner", ArgValue::Uint32(avatar))]),
        };
        input.observe(
            0,
            0.0,
            &PacketType::InitMarker,
            &DecodedPacketPayload::EntityCreate(&create),
        );
    }

    fn hp_update(input: &mut AnalysisInput, record: u64, clock: f64, object: u32, value: f64) {
        let property = EntityPropertyPacket {
            entity_id: object.into(),
            property: "health",
            value: ArgValue::Float64(value),
        };
        input.observe(
            record,
            clock,
            &PacketType::InitMarker,
            &DecodedPacketPayload::EntityProperty(&property),
        );
    }

    fn stat_update(
        input: &mut AnalysisInput,
        record: u64,
        receiver: u32,
        entries: Vec<DamageStatEntry>,
    ) {
        let method = PacketType::EntityMethod(EntityMethodPacket {
            entity_id: receiver.into(),
            method: "receiveDamageStat",
            args: vec![],
        });
        input.observe(
            record,
            20.0,
            &method,
            &DecodedPacketPayload::DamageStat(entries),
        );
    }

    fn stat(weapon: DamageStatWeapon, category: DamageStatCategory, total: f64) -> DamageStatEntry {
        DamageStatEntry {
            weapon: Recognized::Known(weapon),
            category: Recognized::Known(category),
            count: 1,
            total,
        }
    }

    fn result_update(input: &mut AnalysisInput, record: u64, clock: f64, winner: i64) {
        input.battle_logic.insert(99);
        let property = EntityPropertyPacket {
            entity_id: 99.into(),
            property: "battleResult",
            value: ArgValue::FixedDict(HashMap::from([("winnerTeamId", ArgValue::Int64(winner))])),
        };
        input.observe(
            record,
            clock,
            &PacketType::InitMarker,
            &DecodedPacketPayload::EntityProperty(&property),
        );
    }

    fn finish(input: AnalysisInput, self_player: Option<(u32, u32)>) -> AnalysisEnvelope {
        let roster = roster();
        let objects = roster.iter().map(|r| r.object_id.clone()).collect();
        let payload = input.finish(
            source_id(b"collector test input"),
            10.0,
            100.0,
            &roster,
            self_player,
            false,
            true,
        );
        payload
            .validated(&ValidationContext {
                object_ids: &objects,
                self_object_id: Some("ship:1"),
                recorded_end_s: Some(100.0),
            })
            .unwrap()
            .envelope
    }

    fn has_issue(envelope: &AnalysisEnvelope, code: DiagnosticCode) -> bool {
        envelope.diagnostics.iter().any(|issue| issue.code == code)
    }

    #[test]
    fn missing_avatar_mapping_discards_statistics_but_preserves_direct_ship_hp() {
        let mut input = AnalysisInput::default();
        hp_update(&mut input, 1, 0.0, 1, 100.0);
        stat_update(
            &mut input,
            2,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                500.0,
            )],
        );
        let envelope = finish(input, Some((1, 10)));
        assert!(has_issue(&envelope, DiagnosticCode::AttributionUnverified));
        assert_eq!(envelope.facts.len(), 1);
        assert_eq!(envelope.facts[0].kind, FactKind::Hp);
        assert_eq!(envelope.facts[0].available_at.t_s, -10.0);
        assert_eq!(
            envelope
                .channels
                .iter()
                .find(|c| c.channel == Channel::CumulativeEnemy)
                .unwrap()
                .availability,
            ChannelState::Unknown
        );
    }

    #[test]
    fn conflicting_self_avatar_prevents_statistics_attribution() {
        let mut input = mapped_input();
        input.avatar(10, &HashMap::from([("ownShipId", ArgValue::Uint32(2))]));
        stat_update(
            &mut input,
            1,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                500.0,
            )],
        );
        let envelope = finish(input, Some((1, 10)));
        assert!(has_issue(&envelope, DiagnosticCode::AttributionUnverified));
        assert!(envelope.facts.is_empty());
        assert_eq!(envelope.generation_state, GenerationState::Unavailable);
    }

    #[test]
    fn conflicting_self_owner_prevents_statistics_attribution() {
        let mut input = mapped_input();
        owner(&mut input, 1, 20);
        stat_update(
            &mut input,
            1,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                500.0,
            )],
        );
        let envelope = finish(input, Some((1, 10)));
        assert!(has_issue(&envelope, DiagnosticCode::AttributionUnverified));
        assert!(envelope.facts.is_empty());
    }

    #[test]
    fn unrelated_owner_or_avatar_conflicts_do_not_poison_verified_self_chain() {
        let mut input = mapped_input();
        owner(&mut input, 2, 20);
        owner(&mut input, 2, 21);
        input.avatar(20, &HashMap::from([("ownShipId", ArgValue::Uint32(2))]));
        input.avatar(20, &HashMap::from([("ownShipId", ArgValue::Uint32(3))]));
        stat_update(
            &mut input,
            1,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                500.0,
            )],
        );
        let envelope = finish(input, Some((1, 10)));
        assert!(!has_issue(&envelope, DiagnosticCode::AttributionUnverified));
        assert_eq!(envelope.facts.len(), 1);
        assert_eq!(envelope.facts[0].object_id.as_deref(), Some("ship:1"));
    }

    #[test]
    fn receiver_mismatch_never_uses_the_only_avatar_as_a_guess() {
        let mut input = mapped_input();
        stat_update(
            &mut input,
            1,
            999,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                500.0,
            )],
        );
        assert!(finish(input, Some((1, 10))).facts.is_empty());
    }

    #[test]
    fn clock_zero_initial_properties_retain_negative_time_and_stable_subitem_order() {
        let mut input = mapped_input();
        // 输入 HashMap 的排列不能决定事实次序，真实零值也不能被筛掉。
        input.properties(
            1,
            0.0,
            1,
            &HashMap::from([
                ("regenerationHealth", ArgValue::Float64(0.0)),
                ("maxHealth", ArgValue::Float64(100.0)),
                ("regeneratedHealth", ArgValue::Float64(0.0)),
                ("health", ArgValue::Float64(100.0)),
            ]),
            "entity_create",
        );
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(
            envelope.facts.iter().map(|f| f.kind).collect::<Vec<_>>(),
            vec![
                FactKind::Hp,
                FactKind::MaxHp,
                FactKind::RegeneratedHealth,
                FactKind::RegenerationHealth
            ]
        );
        assert!(envelope.facts.iter().all(|f| f.available_at.t_s == -10.0));
        assert_eq!(
            envelope
                .facts
                .iter()
                .map(|f| f.source.sub_index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert_eq!(envelope.facts[2].value, Some(0.0));
        assert_eq!(envelope.facts[3].value, Some(0.0));
    }

    #[test]
    fn statistic_dictionary_order_does_not_change_identity_or_subitem_order() {
        let entries = vec![
            stat(DamageStatWeapon::Torpedo, DamageStatCategory::Spot, 50.0),
            stat(DamageStatWeapon::MainHe, DamageStatCategory::Enemy, 100.0),
            stat(DamageStatWeapon::MainAp, DamageStatCategory::Agro, 200.0),
        ];
        let mut a = mapped_input();
        let mut b = mapped_input();
        stat_update(&mut a, 1, 10, entries.clone());
        stat_update(&mut b, 1, 10, entries.into_iter().rev().collect());
        let a = finish(a, Some((1, 10)));
        let b = finish(b, Some((1, 10)));
        assert_eq!(a.facts, b.facts);
        assert_eq!(a.facts.len(), 3);
        assert_eq!(
            a.facts
                .iter()
                .map(|f| f.source.sub_index)
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(
            a.facts.iter().map(|f| f.category).collect::<Vec<_>>(),
            vec![
                Some(StatCategory::Agro),
                Some(StatCategory::Enemy),
                Some(StatCategory::Spot)
            ]
        );
    }

    #[test]
    fn cumulative_first_new_weapon_and_reset_remain_distinct_inputs() {
        let mut input = mapped_input();
        stat_update(
            &mut input,
            1,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                100.0,
            )],
        );
        stat_update(
            &mut input,
            2,
            10,
            vec![stat(
                DamageStatWeapon::Torpedo,
                DamageStatCategory::Enemy,
                50.0,
            )],
        );
        stat_update(
            &mut input,
            3,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                200.0,
            )],
        );
        stat_update(
            &mut input,
            4,
            10,
            vec![stat(
                DamageStatWeapon::MainHe,
                DamageStatCategory::Enemy,
                10.0,
            )],
        );
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(
            envelope
                .facts
                .iter()
                .map(|f| f.statistic_state)
                .collect::<Vec<_>>(),
            vec![
                Some(StatisticState::FirstObserved),
                Some(StatisticState::NewWeaponObserved),
                Some(StatisticState::Observed),
                Some(StatisticState::ResetObserved)
            ]
        );
        assert!(has_issue(&envelope, DiagnosticCode::CumulativeReset));
        assert_eq!(envelope.facts.last().unwrap().value, Some(10.0));
        assert_eq!(envelope.facts.last().unwrap().count, Some(1));
        assert!(envelope.metrics.is_empty());
    }

    #[test]
    fn unknown_numeric_weapon_retains_cumulative_total_without_exposing_raw_text() {
        let mut input = mapped_input();
        let mut unknown = stat(DamageStatWeapon::MainHe, DamageStatCategory::Enemy, 500.0);
        unknown.weapon = Recognized::Unknown("9999".into());
        stat_update(&mut input, 1, 10, vec![unknown]);
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(envelope.facts.len(), 1);
        assert_eq!(envelope.facts[0].weapon.as_deref(), Some("unknown_9999"));
        assert_eq!(envelope.facts[0].value, Some(500.0));
        assert_eq!(envelope.facts[0].category, Some(StatCategory::Enemy));
    }

    #[test]
    fn same_packet_equal_damage_subitems_keep_distinct_source_identity() {
        let mut input = mapped_input();
        input.observe(
            1,
            20.0,
            &PacketType::InitMarker,
            &DecodedPacketPayload::DamageReceived {
                victim: 1.into(),
                aggressors: vec![
                    DamageReceived {
                        aggressor: 2.into(),
                        damage: 100.0,
                    },
                    DamageReceived {
                        aggressor: 2.into(),
                        damage: 100.0,
                    },
                ],
            },
        );
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(envelope.facts.len(), 2);
        assert_ne!(envelope.facts[0].id, envelope.facts[1].id);
        assert_eq!(envelope.facts[0].value, envelope.facts[1].value);
        assert_eq!(envelope.facts[0].source.sub_index, 0);
        assert_eq!(envelope.facts[1].source.sub_index, 1);
    }

    #[test]
    fn draw_is_a_result_but_initial_minus_two_is_not() {
        let mut input = mapped_input();
        result_update(&mut input, 0, 0.0, -2);
        result_update(&mut input, 1, 11.0, -2);
        result_update(&mut input, 2, 20.0, -1);
        hp_update(&mut input, 3, 21.0, 1, 50.0);
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(envelope.result_available_at, Some(Stamp::new(10.0, 2, 0)));
        assert_eq!(
            envelope
                .facts
                .iter()
                .filter(|f| f.kind == FactKind::BattleResult)
                .count(),
            1
        );
        assert_eq!(envelope.facts.last().unwrap().kind, FactKind::Hp);
        assert!(
            envelope.facts.last().unwrap().available_at.t_s
                > envelope.result_available_at.unwrap().t_s
        );
    }

    #[test]
    fn invalid_values_and_clock_regression_are_local_diagnostics() {
        let mut input = mapped_input();
        hp_update(&mut input, 1, 0.0, 1, 100.0);
        hp_update(&mut input, 2, 20.0, 1, f64::NAN);
        hp_update(&mut input, 3, 21.0, 1, -1.0);
        hp_update(&mut input, 4, 22.0, 1, 80.0);
        hp_update(&mut input, 5, 21.0, 1, 60.0);
        hp_update(&mut input, 6, 23.0, 1, 70.0);
        let envelope = finish(input, Some((1, 10)));
        assert_eq!(
            envelope.facts.iter().map(|f| f.value).collect::<Vec<_>>(),
            vec![Some(100.0), Some(80.0), Some(70.0)]
        );
        assert!(has_issue(&envelope, DiagnosticCode::InvalidInput));
        assert!(has_issue(&envelope, DiagnosticCode::ClockRegression));
        assert_eq!(envelope.generation_state, GenerationState::Partial);
    }

    #[test]
    fn publication_budget_keeps_result_boundary_and_explicit_partial_diagnostic() {
        let mut input = mapped_input();
        for record in 1..=MAX_PUBLISHED_FACTS as u64 + 5 {
            hp_update(&mut input, record, 20.0, 1, 100.0);
        }
        let result_record = MAX_PUBLISHED_FACTS as u64 + 6;
        result_update(&mut input, result_record, 21.0, 1);
        let envelope = finish(input, Some((1, 10)));
        assert!(has_issue(&envelope, DiagnosticCode::BudgetExceeded));
        assert_eq!(envelope.generation_state, GenerationState::Partial);
        assert_eq!(
            envelope.result_available_at,
            Some(Stamp::new(11.0, result_record, 0))
        );
        assert!(envelope.facts.len() <= MAX_PUBLISHED_FACTS);
        assert!(
            envelope
                .facts
                .iter()
                .any(|f| f.kind == FactKind::BattleResult)
        );
    }

    #[test]
    fn raw_budget_does_not_hide_result_arriving_after_unrelated_ship_traffic() {
        let mut input = mapped_input();
        for record in 1..=MAX_RAW_FACTS as u64 + 2 {
            hp_update(&mut input, record, 20.0, 2, 100.0);
        }
        let result_record = MAX_RAW_FACTS as u64 + 3;
        result_update(&mut input, result_record, 21.0, -1);
        let envelope = finish(input, Some((1, 10)));
        assert!(has_issue(&envelope, DiagnosticCode::BudgetExceeded));
        assert_eq!(envelope.facts.len(), 1);
        assert_eq!(envelope.facts[0].kind, FactKind::BattleResult);
        assert_eq!(
            envelope.result_available_at,
            Some(Stamp::new(11.0, result_record, 0))
        );
    }
}
