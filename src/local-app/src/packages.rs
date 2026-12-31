//! 独立的版本缓存，每个版本包含自己的 common 与 dump。不改动游戏目录。
use crate::{App, Shared, db, library};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
};
#[derive(Default)]
pub struct Packs {
    pub gate: Mutex<()>,
    pub(crate) running: AtomicBool,
    listed: Mutex<Option<Vec<u64>>>,
    message: Mutex<String>,
    progress: Mutex<Value>,
    latest: Mutex<Option<u64>>,
    cancel: AtomicBool,
}
const HOST: &str = "https://raw.githubusercontent.com/landaire/wows-replay-data/main";
pub fn folder(root: &Path, build: u64) -> PathBuf {
    root.join("game-data").join(build.to_string()).join("dump")
}
#[derive(Deserialize)]
struct Builds {
    builds: Vec<Build>,
}
#[derive(Deserialize)]
struct Build {
    version: String,
    build: u64,
    dir: String,
}
#[derive(Serialize, Deserialize)]
struct Metadata {
    version: String,
    build: u64,
    files: BTreeMap<String, String>,
    #[serde(default, skip_serializing)]
    derived: BTreeMap<String, String>,
}
// 2026-12-20 逐构建核对上游目录，metadata 可读但 constants.json 返回 404。
const MISSING_CONSTANTS: &[u64] = &[
    6775398, 6831266, 6887869, 6965290, 7062104, 7163377, 7266701, 7377166, 7499736, 7609128,
    7708495, 7814610, 7919265, 7961111, 8026723, 8151735, 8260685, 8385097, 8517795, 8592466,
    8663598, 8693769, 8777660, 8893005, 9005609,
];
fn fetch(app: &App, path: &str) -> Result<Vec<u8>> {
    ensure!(std::env::var_os("WBR_OFFLINE").is_none(), "离线模式");
    let exe = PathBuf::from(std::env::var_os("SystemRoot").context("缺少 Windows 目录")?)
        .join("System32/curl.exe");
    for attempt in 0..3 {
        ensure!(
            !app.jobs.stop.load(SeqCst) && !app.packs.cancel.load(SeqCst),
            "任务已取消"
        );
        let result = Command::new(&exe)
            .creation_flags(0x08000000)
            .args([
                "-q",
                "-fsS",
                "--proto",
                "=https",
                "--max-time",
                "120",
                "--connect-timeout",
                "15",
                "--max-filesize",
                "100000000",
                &format!("{HOST}/{path}"),
            ])
            .output()?;
        if result.status.success() {
            return Ok(result.stdout);
        }
        if attempt == 2 {
            bail!(match result.status.code() {
                Some(28) => "连接或传输超时，请检查与 GitHub 数据源的连接后重试",
                Some(6 | 7) => "无法连接 GitHub 数据源，请检查网络或代理设置",
                Some(22) => "数据源未提供所需文件，请稍后重试",
                _ => "资源下载中断，请检查网络后重试",
            })
        }
        thread::sleep(std::time::Duration::from_secs(1))
    }
    bail!("下载未完成")
}
fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(toml::from_str(std::str::from_utf8(bytes)?)?)
}
fn selected(key: &str) -> bool {
    !key.contains("..")
        && !key.contains(['\\', ':'])
        && (key == "content/GameParams.data"
            || key == "scripts/entities.xml"
            || key.starts_with("scripts/entity_defs/")
            || key.starts_with("gui/data/constants/")
            || ((key.starts_with("spaces/") || key.starts_with("content/gameplay/"))
                && key.ends_with("/space.settings"))
            || ["zh", "zh_sg", "zh_tw", "ja", "en"]
                .iter()
                .any(|l| key == format!("res/texts/{l}/LC_MESSAGES/global.mo")))
}
fn object(base: &Path, id: &str) -> PathBuf {
    base.join("common").join(&id[..2]).join(&id[2..])
}
fn verify(bytes: &[u8], id: &str) -> bool {
    &format!("{:x}", Sha256::digest(bytes))[..20] == id
}
fn inspect(base: &Path, expected: u64) -> Result<u64> {
    let m: Metadata = parse(&fs::read(base.join("dump/metadata.toml"))?)?;
    ensure!(
        m.build == expected
            && m.files.contains_key("scripts/entities.xml")
            && m.files.contains_key("content/GameParams.data"),
        "版本元数据不完整"
    );
    let mut size = 0;
    for id in m.files.values().collect::<BTreeSet<_>>() {
        ensure!(
            id.len() == 20 && id.bytes().all(|x| x.is_ascii_hexdigit()),
            "摘要异常"
        );
        let path = object(base, id);
        let v = fs::read(path)?;
        ensure!(verify(&v, id), "资源校验失败");
        size += v.len() as u64;
    }
    let constants: Value = serde_json::from_slice(&fs::read(base.join("dump/constants.json"))?)?;
    ensure!(constants["VERSION"]["BUILD"] == expected, "字段表版本不符");
    Ok(size)
}
fn update(app: &App, wanted: u64, import: Option<&Path>) -> Result<String> {
    let root = app.root.join("game-data");
    fs::create_dir_all(&root)?;
    ensure!(library::normal(&root)? == root, "数据目录已重定向");
    let mut entry = String::new();
    let mut meta: Metadata = if let Some(local) = import {
        parse(&fs::read(local.join("metadata.toml"))?)?
    } else {
        let list: Builds = parse(&fetch(app, "builds.toml")?)?;
        *app.packs.listed.lock().unwrap() = Some(list.builds.iter().map(|b| b.build).collect());
        let item = list
            .builds
            .iter()
            .filter(|x| wanted == 0 || x.build == wanted)
            .max_by_key(|x| x.build)
            .context("上游无此版本")?;
        if wanted == 0 {
            *app.packs.latest.lock().unwrap() = Some(item.build)
        }
        ensure!(
            item.version
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
                && item.dir == format!("{}_{}", item.version, item.build),
            "上游版本标识异常"
        );
        app.packs.progress.lock().unwrap()["version"] = json!(item.version);
        *app.packs.message.lock().unwrap() = format!("正在读取 {} 资源清单", item.version);
        entry = item.dir.clone();
        if wanted == 0
            && folder(&app.root, item.build)
                .join("constants.json")
                .is_file()
            && folder(&app.root, item.build)
                .join("metadata.toml")
                .is_file()
        {
            return Ok(format!("最新版本 {} 已安装", item.version));
        }
        let m: Metadata = parse(&fetch(app, &format!("{entry}/metadata.toml"))?)?;
        ensure!(
            m.build == item.build && m.version == item.version,
            "下载数据版本不符"
        );
        m
    };
    let id = meta.build;
    let dest = root.join(id.to_string());
    let stage = root.join(format!("partial-{id}"));
    fs::create_dir_all(&stage)?;
    ensure!(library::normal(&stage)? == stage, "暂存区异常");
    let constants = if let Some(local) = import {
        fs::read(local.join("constants.json"))?
    } else {
        fetch(app, &format!("{entry}/constants.json"))?
    };
    ensure!(
        serde_json::from_slice::<Value>(&constants)?["VERSION"]["BUILD"] == id,
        "版本字段表与游戏包不匹配"
    );
    meta.files.retain(|k, _| selected(k));
    for l in ["zh", "zh_sg", "zh_tw", "ja", "en"] {
        let name = format!("{l}/LC_MESSAGES/global.mo");
        if let Some(d) = meta.derived.get(&format!("translations/{name}")) {
            meta.files
                .entry(format!("res/texts/{name}"))
                .or_insert(d.clone());
        }
    }
    let ids = meta
        .files
        .values()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    ensure!(!ids.is_empty() && ids.len() < 50000, "包大小异常");
    {
        let mut task = app.packs.progress.lock().unwrap();
        task["version"] = json!(meta.version);
        task["total"] = json!(ids.len());
        task["done"] = json!(0);
    }
    *app.packs.message.lock().unwrap() = format!(
        "正在{} {} 的资源",
        if import.is_some() { "导入" } else { "下载" },
        meta.version
    );
    let next = AtomicUsize::new(0);

    let fail = AtomicBool::new(false);
    thread::scope(|scope| -> Result<()> {
        let mut workers = vec![];
        for _ in 0..5 {
            workers.push(scope.spawn(|| -> Result<()> {
                while !fail.load(SeqCst) {
                    ensure!(
                        !app.jobs.stop.load(SeqCst) && !app.packs.cancel.load(SeqCst),
                        "任务已取消"
                    );
                    let Some(d) = ids.get(next.fetch_add(1, SeqCst)) else {
                        break;
                    };
                    ensure!(
                        d.len() == 20 && d.bytes().all(|x| x.is_ascii_hexdigit()),
                        "无效资源摘要"
                    );
                    let p = object(&stage, d);
                    if !fs::read(&p).is_ok_and(|v| verify(&v, d)) {
                        let v = if let Some(local) = import {
                            fs::read(object(local.parent().context("无 common 目录")?, d))?
                        } else {
                            match fetch(app, &format!("common/{}/{}", &d[..2], &d[2..])) {
                                Ok(v) => v,
                                Err(e) => {
                                    fail.store(true, SeqCst);
                                    return Err(e);
                                }
                            }
                        };
                        ensure!(verify(&v, d), "数据校验未通过");
                        fs::create_dir_all(p.parent().unwrap())?;
                        ensure!(
                            library::normal(p.parent().unwrap())? == p.parent().unwrap(),
                            "资源目录越界"
                        );
                        if p.try_exists()? {
                            bail!("暂存对象损坏，需清理暂存区")
                        }
                        fs::write(&p, v)?;
                    }
                    let mut task = app.packs.progress.lock().unwrap();
                    task["done"] = json!(task["done"].as_u64().unwrap_or(0) + 1);
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().map_err(|_| anyhow::anyhow!("下载异常"))??
        }
        Ok(())
    })?;
    let dump = stage.join("dump");
    fs::create_dir_all(&dump)?;
    ensure!(library::normal(&dump)? == dump, "包目录越界");
    fs::write(dump.join("metadata.toml"), toml::to_string(&meta)?)?;
    fs::write(dump.join("constants.json"), constants)?;
    *app.packs.message.lock().unwrap() = "正在校验并安装".into();
    let bytes = inspect(&stage, id)?;
    ensure!(!app.packs.cancel.load(SeqCst), "任务已取消");
    fs::write(stage.join("version"), &meta.version)?;
    fs::write(stage.join("size"), bytes.to_string())?;
    let _lock = app.packs.gate.lock().unwrap();
    if dest.exists() {
        ensure!(library::normal(&dest)? == dest, "包路径异常");
        let old = root.join(format!("replaced-{}", uuid::Uuid::new_v4()));
        fs::rename(&dest, &old)?;
        if let Err(e) = fs::rename(&stage, &dest) {
            fs::rename(&old, &dest)?;
            return Err(e.into());
        }
    } else {
        fs::rename(&stage, &dest)?;
    }
    Ok(format!("{} 数据包校验通过", meta.version))
}

pub fn status(app: &App) -> Value {
    let mut installed = vec![];
    if let Ok(items) = fs::read_dir(app.root.join("game-data")) {
        for entry in items.flatten() {
            if let Ok(id) = entry.file_name().to_string_lossy().parse::<u64>()
                && entry.path().join("dump/metadata.toml").is_file()
                && entry.path().join("dump/constants.json").is_file()
            {
                let size = fs::read_to_string(entry.path().join("size"))
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok());
                let version = fs::read_to_string(entry.path().join("version"))
                    .ok()
                    .or_else(|| {
                        let text =
                            fs::read_to_string(entry.path().join("dump/metadata.toml")).ok()?;
                        text.lines().take(10).find_map(|line| {
                            let (key, value) = line.split_once('=')?;
                            (key.trim() == "version")
                                .then(|| value.trim().trim_matches('"').to_string())
                        })
                    });
                installed.push(json!({"build":id,"size":size,"version":version}));
            }
        }
    }
    let mut game = vec![];
    if let Some(src) = crate::read_settings(&app.root)
        .ok()
        .flatten()
        .and_then(|s| s.source)
        && let Some(parent) = src.parent()
        && let Ok(entries) = fs::read_dir(parent.join("bin"))
    {
        for item in entries.flatten() {
            if let Ok(id) = item.file_name().to_string_lossy().parse::<u64>()
                && item.path().join("idx").is_dir()
                && std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|p| p.join(format!("constants/{id}.json"))))
                    .is_some_and(|p| p.is_file())
            {
                game.push(id);
            }
        }
    }
    let progress = app.packs.progress.lock().unwrap().clone();
    json!({"playbackBuild":crate::playback::installed(&app.root).map(|g| g.build),"missing":MISSING_CONSTANTS,"listed":*app.packs.listed.lock().unwrap(),"game":game,"progress":progress,"installed":installed,"latest":*app.packs.latest.lock().unwrap(),"busy":app.packs.running.load(SeqCst),"message":*app.packs.message.lock().unwrap(),"offline":std::env::var_os("WBR_OFFLINE").is_some()})
}
pub fn start(app: Shared, build: u64, kind: &str) -> Result<()> {
    ensure!(!app.packs.running.swap(true, SeqCst), "已有版本任务在运行");
    *app.packs.progress.lock().unwrap() = json!({"build":build,"kind":kind});
    *app.packs.message.lock().unwrap() = match kind {
        "import" => "请选择游戏数据目录",
        "verify" => "正在校验已安装文件",
        _ => "正在连接数据源并读取版本列表",
    }
    .into();
    app.packs.cancel.store(false, SeqCst);
    let kind = kind.to_string();
    thread::spawn(move || {
        let run = || -> Result<String> {
            if kind == "verify" {
                inspect(folder(&app.root, build).parent().unwrap(), build)?;
                return Ok("数据校验通过".into());
            }
            if kind == "import" {
                let Some(p) = crate::desktop::select_dir("选择游戏数据包文件夹")? else {
                    return Ok("已取消导入".into());
                };
                return update(&app, build, Some(&p));
            }
            update(&app, build, None)
        };
        let result = run();
        let cancelled = app.packs.cancel.load(SeqCst) && result.is_err();
        if kind == "download" && build != 0 && !app.jobs.stop.load(SeqCst) {
            let status = match &result {
                Ok(_) => "排队中",
                Err(_) if cancelled => "已取消",
                Err(_)
                    if app
                        .packs
                        .listed
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|ids| !ids.contains(&build)) =>
                {
                    "上游无此版本"
                }
                Err(_) => "数据包下载失败，请在数据管理中查看原因",
            };
            if let Ok(c) = crate::db(&app.root) {
                let _ = crate::reports::resume(&c, build, status);
            }
        }
        app.packs.progress.lock().unwrap()["failed"] = json!(result.is_err() && !cancelled);
        *app.packs.message.lock().unwrap() = if cancelled {
            "任务已取消，已校验的资源可在重试时复用".into()
        } else {
            result.unwrap_or_else(|e| e.to_string())
        };
        app.packs.running.store(false, SeqCst);
    });
    Ok(())
}
pub fn action(app: &Shared, body: &Value) -> Result<Value> {
    let build = body["build"].as_u64().unwrap_or_default();
    match body["kind"].as_str() {
        Some("cancel") => {
            if app.packs.running.load(SeqCst) {
                app.packs.cancel.store(true, SeqCst);
                app.packs.progress.lock().unwrap()["cancelling"] = json!(true);
            }
        }
        Some("remove") => {
            ensure!(!app.packs.running.load(SeqCst), "版本任务占用中");
            let _guard = app
                .packs
                .gate
                .try_lock()
                .map_err(|_| anyhow::anyhow!("完整解析占用中"))?;
            let root = app.root.join("game-data").join(build.to_string());
            ensure!(
                build > 0 && root.join("size").is_file() && library::normal(&root)? == root,
                "只允许移除应用管理的独立版本"
            );
            ensure!(
                db(&app.root)?.query_row(
                    "SELECT COUNT(*) FROM analysis WHERE status='排队中' OR status LIKE '解析中%'",
                    [],
                    |r| r.get::<_, i64>(0)
                )? == 0,
                "仍有任务在排队"
            );
            let m: Metadata = parse(&fs::read(root.join("dump/metadata.toml"))?)?;
            ensure!(m.build == build, "包标识异常");
            for id in m.files.values().collect::<BTreeSet<_>>() {
                ensure!(
                    id.len() == 20 && id.bytes().all(|b| b.is_ascii_hexdigit()),
                    "摘要错误"
                );
                let path = object(&root, id);
                if path.is_file() {
                    ensure!(
                        library::normal(path.parent().unwrap())? == path.parent().unwrap(),
                        "数据路径异常"
                    );
                    fs::remove_file(&path)?;
                }
            }
            for name in [
                "dump/constants.json",
                "dump/metadata.toml",
                "size",
                "version",
            ] {
                let p = root.join(name);
                ensure!(
                    library::normal(p.parent().unwrap())? == p.parent().unwrap(),
                    "路径异常"
                );
                if p.is_file() {
                    fs::remove_file(p)?;
                }
            }
            *app.packs.progress.lock().unwrap() = Value::Null;
            *app.packs.message.lock().unwrap() = "已移除游戏包，已有回放和结果保留".into();
        }
        Some(kind @ ("verify" | "import" | "download")) => start(app.clone(), build, kind)?,
        _ => bail!("未知数据操作"),
    }
    Ok(json!(true))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn version_isolation_and_repair() -> Result<()> {
        let tmp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&tmp)?;
        let root = library::normal(&tmp)?;
        let app = Arc::new(App {
            root: root.clone(),
            host: String::new(),
            token: String::new(),
            monitor: Default::default(),
            jobs: Default::default(),
            packs: Default::default(),
            sources: Default::default(),
            targets: Default::default(),
            picker: Default::default(),
            saving: Default::default(),
        });
        crate::vault::init(&root)?;
        crate::reports::init(&root)?;
        let local = root.join("test/dump");
        fs::create_dir_all(&local)?;
        let file_id = format!("{:x}", Sha256::digest(b"sample"))[..20].to_owned();
        let file = object(local.parent().unwrap(), &file_id);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&file, b"sample")?;
        for id in [1, 2] {
            let files = ["content/GameParams.data", "scripts/entities.xml"]
                .into_iter()
                .map(|k| (k.to_owned(), file_id.clone()))
                .collect();
            fs::write(
                local.join("metadata.toml"),
                toml::to_string(&Metadata {
                    build: id,
                    version: id.to_string(),
                    files,
                    derived: Default::default(),
                })?,
            )?;
            fs::write(
                local.join("constants.json"),
                json!({"VERSION":{"BUILD":id}}).to_string(),
            )?;
            update(&app, 0, Some(&local))?;
        }
        fs::write(&file, b"bad")?;
        assert!(update(&app, 0, Some(&local)).is_err());
        let installed = folder(&root, 2);
        assert_eq!(inspect(installed.parent().unwrap(), 2)?, 6);
        let delete = json!({"kind":"remove","build":1});
        let lock = app.packs.gate.lock().unwrap();
        assert!(action(&app, &delete).is_err());
        drop(lock);
        action(&app, &delete)?;
        assert!(!folder(&root, 1).join("metadata.toml").exists());
        assert_eq!(inspect(installed.parent().unwrap(), 2)?, 6);
        fs::remove_dir_all(tmp)?;
        Ok(())
    }
}
