//! 读取与回放 build 匹配的游戏资源；支持本机安装目录与管理员预置 Dump。

use std::borrow::Cow;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::bail;
use gettext::Catalog;
use thiserror::Error;
use wows_replays::game_constants::GameConstants;
use wowsunpack::data::{DataFileWithCallback, Version};
use wowsunpack::game_data;
use wowsunpack::game_params::provider::GameMetadataProvider;
use wowsunpack::rpc::entitydefs::{EntitySpec, parse_scripts};
use wowsunpack::vfs::VfsPath;

#[derive(Debug, Clone)]
pub enum DataSource {
    Game(PathBuf),
    Extracted(PathBuf),
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct GameLoadError {
    pub code: &'static str,
    pub message: &'static str,
}

impl GameLoadError {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

pub struct GameData {
    pub vfs: VfsPath,
    pub specs: Vec<EntitySpec>,
    pub provider: GameMetadataProvider,
    pub constants: GameConstants,
    /// 日本舰船原名目录（`ja` 优先、`zh_tw` 兜底）。
    ///
    /// 与本地化目录同一读取策略：先读对应 build 的真实文件系统
    /// （`bin/<build>/res/texts/<locale>/LC_MESSAGES/global.mo`），再回退 VFS。
    /// 只走 VFS 会在真实安装目录上拿不到日文原名。
    pub japanese_catalogs: Vec<(String, Catalog)>,
    /// 地图显示名专用目录（D23.M4），顺序即优先级：`zh_sg` → `zh_cn`。
    ///
    /// 只服务 `MapMetadata::display_name`，不改舰名等其它本地化，也不进入 `provider` 的
    /// 全局 catalog。**仅当 `load` 的 locale 属于中文族（`zh`／`zh_cn`／`zh_sg`）时加载**；
    /// 其它 locale 保持空列表，地图名继续走全局 provider。某个目录缺失时直接跳过，
    /// 全部未命中时由调用方回退全局 provider 与回放原始显示名。
    pub map_catalogs: Vec<(String, Catalog)>,
    pub build_match_verified: bool,
    pub translations_loaded: bool,
    pub translation_locale: Option<String>,
}

/// 地图显示名的 locale 优先级：先本机已核验的新加坡简中词条；`zh_cn` 只在 `zh_sg` 缺词
/// 或目录缺失时兜底，避免服务器侧 `zh_cn` 词条再次漂移。
const MAP_DISPLAY_LOCALES: &[&str] = &["zh_sg", "zh_cn"];

pub fn load(
    source: &DataSource,
    version: Version,
    locale: &str,
    constants_override: Option<&serde_json::Value>,
) -> Result<GameData, GameLoadError> {
    let replay_build = version.build_number().ok_or_else(|| {
        GameLoadError::new(
            "replay_build_missing",
            "回放客户端版本不含 build 号，无法匹配游戏数据",
        )
    })?;

    let (vfs, build_match_verified, translation_root) = match source {
        DataSource::Game(game_dir) => {
            validate_game_dir(game_dir).map_err(|_| {
                GameLoadError::new("build_data_unavailable", "游戏安装目录缺少必需资源")
            })?;
            let resources = game_data::load_game_resources(game_dir, &version).map_err(|_| {
                GameLoadError::new(
                    "build_data_unavailable",
                    "未找到与回放 build 匹配的游戏资源",
                )
            })?;
            (
                resources.vfs,
                true,
                Some(
                    game_dir
                        .join("bin")
                        .join(replay_build.to_string())
                        .join("res/texts"),
                ),
            )
        }
        DataSource::Extracted(dump_dir) => {
            let dump = wows_data_mgr::Dump::open(dump_dir);
            if !dump.has_game_files() {
                return Err(GameLoadError::new(
                    "build_data_unavailable",
                    "extracted 目录没有可读游戏文件或 VFS",
                ));
            }
            let metadata_build = dump.build();
            let Some(build) = metadata_build else {
                return Err(GameLoadError::new(
                    "data_build_unverified",
                    "extracted 资源没有可验证的 build 元数据，拒绝解析",
                ));
            };
            if build != replay_build {
                return Err(GameLoadError::new(
                    "data_build_mismatch",
                    "extracted 资源 build 与回放不匹配",
                ));
            }
            (dump.vfs(), true, None)
        }
    };

    let loader = DataFileWithCallback::new(|path: &str| {
        let mut file = vfs.join(path)?.open_file()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Cow::Owned(bytes))
    });
    let specs = parse_scripts(&loader)
        .map_err(|_| GameLoadError::new("build_data_unavailable", "读取回放实体定义失败"))?;
    let provider = GameMetadataProvider::from_vfs(&vfs).map_err(|_| {
        GameLoadError::new("build_data_unavailable", "读取对应 build 的游戏参数失败")
    })?;
    let loaded_catalog = load_catalog(&vfs, translation_root.as_deref(), replay_build, locale);
    let translation_locale = loaded_catalog
        .as_ref()
        .map(|(_, language)| language.clone());
    let translations_loaded = loaded_catalog
        .map(|(catalog, _)| {
            provider.set_translations(catalog);
            true
        })
        .unwrap_or(false);
    let constants = GameConstants::for_build(Some(&vfs), constants_override, Some(version));
    let japanese_catalogs = load_catalogs(&vfs, translation_root.as_deref(), &["ja", "zh_tw"]);
    // 地图中文词条只对中文界面生效：显式 `en`／`ja` 等其它 locale 保持原有 provider 行为。
    let map_catalogs = if crate::map_names::is_chinese_map_locale(locale) {
        load_catalogs(&vfs, translation_root.as_deref(), MAP_DISPLAY_LOCALES)
    } else {
        Vec::new()
    };
    if map_catalogs.is_empty() {
        tracing::debug!(
            locale,
            "未启用地图专用本地化目录，地图显示名回退全局 provider"
        );
    }

    Ok(GameData {
        vfs,
        specs,
        provider,
        constants,
        japanese_catalogs,
        map_catalogs,
        build_match_verified,
        translations_loaded,
        translation_locale,
    })
}

fn validate_game_dir(game_dir: &Path) -> anyhow::Result<()> {
    if !game_dir.is_dir() {
        bail!("game 路径不是存在的目录");
    }
    if !game_dir.join("bin").is_dir() || !game_dir.join("res_packages").is_dir() {
        bail!("game 路径必须是包含 bin/ 与 res_packages/ 的游戏安装根目录");
    }
    Ok(())
}

/// 读取单个 locale 的 gettext 目录：先读对应 build 的真实文件系统，再回退 VFS。
fn read_catalog(vfs: &VfsPath, filesystem_root: Option<&Path>, language: &str) -> Option<Catalog> {
    if let Some(root) = filesystem_root {
        let path = root.join(language).join("LC_MESSAGES/global.mo");
        if let Ok(file) = std::fs::File::open(path)
            && let Ok(catalog) = Catalog::parse(file)
        {
            return Some(catalog);
        }
    }
    let vfs_path = format!("res/texts/{language}/LC_MESSAGES/global.mo");
    let path = vfs.join(&vfs_path).ok()?;
    let file = path.open_file().ok()?;
    Catalog::parse(file).ok()
}

/// 按给定顺序读取多个 locale 目录，全部命中者都保留（不因首个命中而停止）。
fn load_catalogs(
    vfs: &VfsPath,
    filesystem_root: Option<&Path>,
    languages: &[&str],
) -> Vec<(String, Catalog)> {
    languages
        .iter()
        .filter_map(|language| {
            read_catalog(vfs, filesystem_root, language)
                .map(|catalog| ((*language).to_string(), catalog))
        })
        .collect()
}

fn load_catalog(
    vfs: &VfsPath,
    filesystem_root: Option<&Path>,
    build: u32,
    locale: &str,
) -> Option<(Catalog, String)> {
    for language in locale_directories(locale) {
        if let Some(catalog) = read_catalog(vfs, filesystem_root, &language) {
            return Some((catalog, language));
        }
    }
    tracing::warn!(build, locale, "未找到回放 build 的翻译目录，将回退为参数名");
    None
}

fn locale_directories(locale: &str) -> Vec<String> {
    let normalized = locale.replace('-', "_").to_lowercase();
    if normalized == "zh" {
        return vec!["zh_cn".to_string(), "zh".to_string(), "en".to_string()];
    }
    let primary = normalized.split('_').next().unwrap_or("en").to_owned();
    let mut out = Vec::new();
    for item in [normalized, primary, "en".to_owned()] {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod catalog_tests {
    use std::io::Write;
    use std::path::PathBuf;

    use wowsunpack::data::{ResourceLoader, Version};
    use wowsunpack::game_params::types::GameParamProvider;
    use wowsunpack::vfs::{MemoryFS, VfsPath};

    use super::{DataSource, load, load_catalog, load_catalogs, locale_directories, read_catalog};

    /// 合法的空 GNU MO：28 字节头、0 条字符串。用来证明 MemoryFS 注入路径本身可用，
    /// 避免「任何路径都读不到」的恒失败测试伪装成通过。
    const EMPTY_MO: &[u8] = &[
        0xde, 0x12, 0x04, 0x95, 0, 0, 0, 0, 0, 0, 0, 0, 28, 0, 0, 0, 28, 0, 0, 0, 0, 0, 0, 0, 28,
        0, 0, 0,
    ];

    fn memory_root() -> VfsPath {
        MemoryFS::new().into()
    }

    fn write_memory_file(root: &VfsPath, path: &str, contents: &[u8]) {
        let (parent, name) = path.rsplit_once('/').expect("测试路径必须包含目录");
        let directory = root.join(parent).expect("拼接目录");
        directory.create_dir_all().expect("创建目录");
        let mut file = directory
            .join(name)
            .expect("拼接文件")
            .create_file()
            .expect("创建文件");
        file.write_all(contents).expect("写入文件");
        file.flush().expect("刷新文件");
    }

    /// 不存在的物理翻译根目录：与真实安装目录里 `bin/<build>/res/texts` 缺失等价，
    /// 只读、不创建任何目录。
    fn missing_translation_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "wbr-n2-catalog-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ))
    }

    #[test]
    fn read_catalog_parses_valid_mo_from_memory_vfs() {
        let root = memory_root();
        write_memory_file(&root, "res/texts/en/LC_MESSAGES/global.mo", EMPTY_MO);
        let catalog = read_catalog(&root, None, "en").expect("合法 MO 应可解析");
        assert_eq!(catalog.gettext("IDS_UNKNOWN"), "IDS_UNKNOWN");
    }

    #[test]
    fn read_catalog_falls_back_to_vfs_when_filesystem_root_misses() {
        let root = memory_root();
        write_memory_file(&root, "res/texts/en/LC_MESSAGES/global.mo", EMPTY_MO);
        let catalog = read_catalog(&root, Some(&missing_translation_root()), "en")
            .expect("物理目录缺失时应回退 VFS");
        assert_eq!(catalog.gettext("IDS_UNKNOWN"), "IDS_UNKNOWN");
    }

    #[test]
    fn load_catalog_returns_none_when_every_locale_is_missing() {
        let root = memory_root();
        let missing_root = missing_translation_root();
        // zh_cn 的候选目录是 zh_cn → zh → en；物理目录与 VFS 全部缺失。
        assert!(
            load_catalog(&root, Some(&missing_root), 13_357_625, "zh_cn").is_none(),
            "所有候选目录都不存在时必须返回 None，而不是空 catalog 或伪造目录名"
        );
        assert!(load_catalog(&root, None, 13_357_625, "ja").is_none());
        assert!(
            load_catalogs(
                &root,
                Some(&missing_root),
                &["ja", "zh_tw", "zh_sg", "zh_cn"]
            )
            .is_empty(),
            "日本原名与地图专用目录全部缺失时不得返回任何 catalog"
        );
    }

    #[test]
    fn load_catalog_returns_none_when_every_locale_is_corrupt() {
        let root = memory_root();
        // 三种真实坏法：截断、坏魔数、空文件；中文三个候选目录都不可用。
        write_memory_file(&root, "res/texts/zh_cn/LC_MESSAGES/global.mo", b"not-a-mo");
        write_memory_file(&root, "res/texts/zh/LC_MESSAGES/global.mo", &[0xff; 32]);
        write_memory_file(&root, "res/texts/en/LC_MESSAGES/global.mo", b"");
        assert!(load_catalog(&root, None, 13_357_625, "zh_cn").is_none());
        assert!(load_catalogs(&root, None, &["zh_cn", "zh", "en"]).is_empty());
    }

    #[test]
    fn load_catalog_falls_back_to_english_when_chinese_locales_are_corrupt() {
        let root = memory_root();
        write_memory_file(&root, "res/texts/zh_cn/LC_MESSAGES/global.mo", b"not-a-mo");
        write_memory_file(&root, "res/texts/zh/LC_MESSAGES/global.mo", &[0xff; 32]);
        write_memory_file(&root, "res/texts/en/LC_MESSAGES/global.mo", EMPTY_MO);
        let (catalog, language) =
            load_catalog(&root, None, 13_357_625, "zh_cn").expect("应回退英文目录");
        assert_eq!(language, "en");
        assert_eq!(catalog.gettext("IDS_UNKNOWN"), "IDS_UNKNOWN");
    }

    #[test]
    fn locale_candidates_keep_documented_order_without_duplicates() {
        assert_eq!(
            locale_directories("zh")
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["zh_cn", "zh", "en"]
        );
        assert_eq!(
            locale_directories("zh-CN")
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["zh_cn", "zh", "en"]
        );
        assert_eq!(
            locale_directories("en")
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["en"]
        );
    }

    /// 真实隔离 Extracted dump（无 res/texts）下的顶层 `load()` 返回值。
    ///
    /// dump 由 `src/research/n2-catalog` 从 build 13357625 的真实安装 VFS 抽取，
    /// 只含 GameParams／entity_defs／constants／space.settings；这里直接核
    /// `translations_loaded`、`translation_locale` 与两个附加 catalog 列表。
    #[test]
    #[ignore = "需要 N2 隔离 Extracted dump（无 res/texts）；由 src/research/n2-catalog 生成"]
    fn real_extracted_dump_without_catalogs_loads_without_translations() {
        let dump = std::env::var_os("WBR_TEST_EXTRACTED_DUMP")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.scratch/closeout-local/catalog/full-parse/extracted")
            });
        assert!(
            dump.join("metadata.toml").is_file(),
            "缺少隔离 Extracted dump：{}",
            dump.display()
        );

        let version = Version::from_client_exe("15,9,0,13357625");
        let data = load(&DataSource::Extracted(dump.clone()), version, "zh", None)
            .unwrap_or_else(|error| panic!("load() 失败：{} ({})", error.message, error.code));

        assert!(data.build_match_verified);
        assert!(
            !data.translations_loaded,
            "没有翻译目录时 translations_loaded 必须为 false"
        );
        assert_eq!(data.translation_locale, None);
        assert!(data.japanese_catalogs.is_empty());
        assert!(
            data.map_catalogs.is_empty(),
            "中文地图专用目录在无 res/texts 时也必须为空"
        );
        assert!(
            !data
                .vfs
                .join("res/texts")
                .expect("join res/texts")
                .exists()
                .expect("exists res/texts"),
            "隔离 dump 的 VFS 不得包含 res/texts"
        );

        // provider 必须同样处于无翻译状态：真实日本舰拿不到显示名。
        let japanese = data
            .provider
            .params()
            .iter()
            .find(|param| param.nation() == "Japan" && param.vehicle().is_some())
            .expect("真实 GameParams 中应存在日本舰")
            .clone();
        assert_eq!(
            data.provider.localized_name_from_param(japanese.as_ref()),
            None,
            "provider 未加载 catalog 时不得返回任何本地化舰名"
        );
        let expected_key = format!("IDS_{}", japanese.index());
        assert_eq!(
            data.provider.param_localization_id(japanese.id()),
            Some(expected_key.as_str()),
            "GameParams 真实条目应带 IDS 键，证明 provider 数据来自真实 GameParams"
        );

        println!(
            "dump: {}\nbuild_match_verified={} translations_loaded={} translation_locale={:?} japanese_catalogs={} map_catalogs={}\n日本舰 index={} id={}",
            dump.display(),
            data.build_match_verified,
            data.translations_loaded,
            data.translation_locale,
            data.japanese_catalogs.len(),
            data.map_catalogs.len(),
            japanese.index(),
            japanese.id()
        );
    }
}
