//! D23.M4 地图显示名：受控共享快照（`src/shared/map-display-names.zh_sg.json`）。
//!
//! 快照固定在一个**精确 build**（当前 13357625），只对该 build 生效；build 未知或不匹配时
//! 一律返回 `None`，由调用方回退各自既有逻辑，避免跨 build 错配译名。
//!
//! 本模块只读快照，不生成也不修改它；快照的生成与维护在共享文件侧。地图名不从舰名、
//! 实体 id 或数组顺序推断，也不在此处硬编码任何具体地图。

use std::collections::HashMap;
use std::sync::OnceLock;

/// 编译期嵌入的共享快照：与前端消费的是同一个文件。
const SNAPSHOT_JSON: &str = include_str!("../../shared/map-display-names.zh_sg.json");

struct MapNameSnapshot {
    build: u32,
    locale: String,
    maps: HashMap<String, String>,
}

/// 解析一次并常驻；文件损坏或缺字段时整体视为不可用（返回 `None`，不猜）。
fn snapshot() -> Option<&'static MapNameSnapshot> {
    static SNAPSHOT: OnceLock<Option<MapNameSnapshot>> = OnceLock::new();
    SNAPSHOT
        .get_or_init(|| {
            let value: serde_json::Value = serde_json::from_str(SNAPSHOT_JSON).ok()?;
            let source = value.get("source")?;
            let build = source.get("build")?.as_str()?.trim().parse::<u32>().ok()?;
            let locale = source.get("locale")?.as_str()?.to_string();
            let maps = value
                .get("maps")?
                .as_object()?
                .iter()
                .filter_map(|(key, entry)| {
                    entry.as_str().map(|name| (key.clone(), name.to_string()))
                })
                .collect();
            Some(MapNameSnapshot {
                build,
                locale,
                maps,
            })
        })
        .as_ref()
}

/// 快照锁定的 build；快照不可用时为 `None`。
pub fn snapshot_build() -> Option<u32> {
    snapshot().map(|snapshot| snapshot.build)
}

/// 快照的 locale 标识（当前为 `zh_sg`）。
pub fn snapshot_locale() -> Option<&'static str> {
    snapshot().map(|snapshot| snapshot.locale.as_str())
}

/// 地图机器名的最后一段：`spaces/15_NE_north` 与 `spaces\15_NE_north` 都取 `15_NE_north`。
pub fn map_basename(map_name: &str) -> Option<&str> {
    let last = map_name.trim().rsplit(['/', '\\']).next()?.trim();
    (!last.is_empty()).then_some(last)
}

/// 该 locale 是否属于中文地图显示族：`zh`／`zh_cn`／`zh_sg`（`-` 与 `_` 等价、忽略大小写）。
///
/// 地图中文词条只对中文界面生效；显式 `en`／`ja` 等其它 locale 必须保持各自 provider 行为，
/// 不能被中文地图名覆盖。
pub fn is_chinese_map_locale(locale: &str) -> bool {
    let normalized = locale.trim().replace('-', "_").to_ascii_lowercase();
    matches!(normalized.as_str(), "zh" | "zh_cn" | "zh_sg")
}

/// 按 build + 地图机器名查共享快照。
///
/// build 不匹配、快照缺该键、词条为 `null` 或输入为空一律返回 `None`（调用方保持原值）。
pub fn shared_map_display_name(build: u32, map_name: &str) -> Option<&'static str> {
    let snapshot = snapshot()?;
    if snapshot.build != build {
        return None;
    }
    let basename = map_basename(map_name)?;
    snapshot.maps.get(basename).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::{
        is_chinese_map_locale, map_basename, shared_map_display_name, snapshot_build,
        snapshot_locale,
    };

    #[test]
    fn snapshot_is_pinned_to_one_build_and_zh_sg() {
        assert_eq!(snapshot_build(), Some(13357625));
        assert_eq!(snapshot_locale(), Some("zh_sg"));
    }

    #[test]
    fn known_maps_resolve_to_the_snapshot_entry() {
        assert_eq!(
            shared_map_display_name(13357625, "spaces/15_NE_north"),
            Some("北方群岛")
        );
        assert_eq!(
            shared_map_display_name(13357625, "spaces/50_Gold_harbor"),
            Some("避风港")
        );
        assert_eq!(
            shared_map_display_name(13357625, r"spaces\28_naval_mission"),
            Some("荒漠之泪")
        );
    }

    #[test]
    fn unknown_build_missing_key_and_null_entry_are_not_overridden() {
        // 未知 build：即使地图名在快照里，也不得套用。
        assert_eq!(
            shared_map_display_name(13187581, "spaces/15_NE_north"),
            None
        );
        assert_eq!(
            shared_map_display_name(13357625, "spaces/zzz_unknown"),
            None
        );
        // 快照里显式为 null 的条目等同于缺键。
        assert_eq!(shared_map_display_name(13357625, "spaces/Dock_Kure"), None);
        assert_eq!(shared_map_display_name(13357625, ""), None);
        assert_eq!(shared_map_display_name(13357625, "spaces/"), None);
    }

    #[test]
    fn basename_handles_both_separators_and_empty_input() {
        assert_eq!(map_basename("spaces/15_NE_north"), Some("15_NE_north"));
        assert_eq!(map_basename(r"spaces\42_Neighbors"), Some("42_Neighbors"));
        assert_eq!(map_basename("50_Gold_harbor"), Some("50_Gold_harbor"));
        assert_eq!(map_basename(""), None);
        assert_eq!(map_basename("spaces/"), None);
    }

    #[test]
    fn only_chinese_locales_enable_the_chinese_map_catalogs() {
        for locale in ["zh", "ZH", "zh-CN", "zh_cn", "zh-SG", "zh_sg", " zh "] {
            assert!(
                is_chinese_map_locale(locale),
                "{locale} 应视为中文地图 locale"
            );
        }
        for locale in [
            "en", "en-US", "ja", "ja-JP", "ru", "ko", "zh_tw", "zh_hk", "", "zho",
        ] {
            assert!(
                !is_chinese_map_locale(locale),
                "{locale} 不得启用中文地图目录"
            );
        }
    }
}
