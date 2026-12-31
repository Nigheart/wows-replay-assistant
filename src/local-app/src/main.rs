#![windows_subsystem = "windows"]
mod assets;
mod desktop;
mod exchange;
mod library;
mod packages;
mod playback;
mod popup;
mod portable;
mod preview;
mod reports;
mod upgrade;
mod vault;

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use library::{Scan, Settings};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

struct App {
    monitor: vault::Monitor,
    jobs: reports::Jobs,
    packs: packages::Packs,
    root: PathBuf,
    host: String,
    token: String,
    sources: Mutex<Vec<PathBuf>>,
    targets: Mutex<Vec<PathBuf>>,
    picker: tokio::sync::Mutex<()>,
    saving: Mutex<()>,
}
type Shared = Arc<App>;
type Api<T> = std::result::Result<T, (StatusCode, String)>;
fn invalid(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, e.to_string())
}
fn db(root: &Path) -> Result<Connection> {
    let db = Connection::open(root.join("library.sqlite"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL);CREATE TABLE IF NOT EXISTS daily_preferences(key TEXT PRIMARY KEY,value TEXT NOT NULL);")?;
    Ok(db)
}
fn read_settings(root: &Path) -> Result<Option<Settings>> {
    use rusqlite::OptionalExtension;
    let body: Option<String> = db(root)?
        .query_row("SELECT body FROM settings WHERE id=1", [], |r| r.get(0))
        .optional()?;
    let Some(body) = body else { return Ok(None) };
    let mut s: Settings = serde_json::from_str(&body)?;
    if let Some(raw) = db(root)?
        .query_row(
            "SELECT value FROM daily_preferences WHERE key='popup'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        s.popup = serde_json::from_str(&raw)?;
    }
    Ok(Some(s))
}
fn has(h: &HeaderMap, k: &str, v: &str) -> bool {
    h.get(k).is_some_and(|s| s == v)
}
async fn guard(State(a): State<Shared>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if !has(h, "host", &a.host)
        || (h.contains_key("sec-fetch-site")
            && !has(h, "sec-fetch-site", "same-origin")
            && !has(h, "sec-fetch-site", "none"))
        || (req.uri().path().starts_with("/api/")
            && (!has(h, "origin", &format!("http://{}", a.host)) || !has(h, "x-session", &a.token)))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut r = next.run(req).await;
    for (k, v) in [
        ("cache-control", "no-store"),
        (
            "content-security-policy",
            "default-src 'self'; frame-ancestors 'self'; img-src 'self' data: blob:; base-uri 'none'; object-src 'none'; style-src 'self' 'unsafe-inline'",
        ),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
    ] {
        r.headers_mut().insert(k, v.parse().unwrap());
    }
    r
}
async fn page(State(a): State<Shared>) -> Html<String> {
    Html(
        include_str!("../../local-web/dist/index.html")
            .replace("__SESSION__", &a.token)
            .replace("__APP_NAME__", env!("WBR_NAME"))
            .replace("__APP_BUILD__", &upgrade::VERSION.to_string()),
    )
}
async fn state(State(a): State<Shared>) -> Api<Json<Value>> {
    let mut saved = read_settings(&a.root).map_err(invalid)?;
    if let Some(s) = saved.as_mut() {
        s.startup = desktop::startup(None).unwrap_or(false);
    }
    Ok(Json(
        json!({"active":vault::active(&a.root).map_err(invalid)?,"saved":saved,"sources":*a.sources.lock().unwrap(),"root":a.root,"defaultTarget":a.root.join("backups")}),
    ))
}
async fn pick(State(a): State<Shared>, Json(kind): Json<String>) -> Api<Json<Option<PathBuf>>> {
    if !matches!(kind.as_str(), "source" | "target") {
        return Err(invalid("未知目录类型"));
    }
    let _permit = a
        .picker
        .try_lock()
        .map_err(|_| invalid("已有文件夹选择窗口打开"))?;
    let title = if kind == "source" {
        "选择回放文件夹"
    } else {
        "选择备份文件夹"
    };
    let path = tokio::task::spawn_blocking(move || desktop::select_dir(title))
        .await
        .map_err(invalid)?
        .map_err(invalid)?;
    if let Some(p) = &path {
        let mut allowed = if kind == "source" {
            a.sources.lock().unwrap()
        } else {
            a.targets.lock().unwrap()
        };
        if !allowed.contains(p) {
            allowed.push(p.clone())
        }
    }
    Ok(Json(path))
}
fn inspect(a: &Shared, s: &Settings, save: bool) -> Result<Scan> {
    anyhow::ensure!(
        a.targets.lock().unwrap().contains(&s.target),
        "请通过选择窗口指定备份位置"
    );
    if let Some(path) = &s.source {
        anyhow::ensure!(
            a.sources.lock().unwrap().contains(path),
            "请通过选择窗口指定回放目录"
        );
    }
    if save && s.source.is_some() && s.mode == library::Mode::Custom {
        anyhow::ensure!(!s.groups.is_empty(), "请选择至少一个备份范围");
    }
    let mut scan = library::scan(s, &a.root)?;
    let automatic = env::var_os("WBR_DATA_DIR").is_none();
    let shared = s.target.join("WBR-Library");
    if automatic && shared != a.root && shared.try_exists()? {
        let chosen = portable::selected(&shared)?;
        scan.existing = true;
        scan.required = 0;
        if save {
            upgrade::open_library(a, chosen)?;
            scan.reopening = true;
        }
        return Ok(scan);
    }
    vault::estimate(&a.root, s, &mut scan)?;
    if save {
        let establish = automatic
            && !a.root.ends_with("WBR-Library")
            && s.source.is_some()
            && s.mode != library::Mode::Off;
        if establish {
            upgrade::check_switch(a)?;
        }
        let _lock = a.saving.lock().unwrap();
        anyhow::ensure!(scan.fits(), "备份空间不足，请调整策略或更换目录");
        let mut conn = db(&a.root)?;
        let tx = conn.transaction()?;
        vault::configure(&tx, s, &scan)?;
        // 旧版严格检查 settings 字段，扩展项独立保存，随同一次事务提交。
        let mut common = serde_json::to_value(s)?;
        common.as_object_mut().unwrap().remove("popup");
        tx.execute(
            "INSERT OR REPLACE INTO daily_preferences VALUES('popup',?)",
            [serde_json::to_string(&s.popup)?],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO settings VALUES(1, ?)",
            [common.to_string()],
        )?;
        let previous = desktop::startup(None).unwrap_or(false);
        if previous != s.startup {
            desktop::startup(Some(s.startup))?;
        }
        if let Err(e) = tx.commit() {
            if previous != s.startup {
                desktop::startup(Some(previous))?;
            }
            return Err(e.into());
        }
        if establish {
            upgrade::open_library(a, a.root.clone())?;
            scan.reopening = true;
        }
        a.monitor.reset();
    }
    Ok(scan)
}
async fn update(
    State(a): State<Shared>,
    uri: axum::http::Uri,
    Json(s): Json<Settings>,
) -> Api<Json<Scan>> {
    tokio::task::spawn_blocking(move || inspect(&a, &s, uri.path() == "/api/save"))
        .await
        .map_err(invalid)?
        .map(Json)
        .map_err(invalid)
}
fn run() -> Result<()> {
    let silent = env::args_os().any(|x| x == "--silent");
    let Some(_session) = desktop::single_instance(silent)? else {
        return Ok(());
    };
    let root = portable::resolve()?;
    fs::create_dir_all(&root).context("无法建立数据目录，请将程序放在可写目录")?;
    let root = library::normal(&root)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("running.lock"))?;

    match lock.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => {
            if !silent {
                desktop::activate(Some(&root))?
            }
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    vault::init(&root)?;
    reports::init(&root)?;
    let saved = read_settings(&root).context("无法读取设置，已保留原数据库")?;
    let mut sources = library::detect();
    let mut targets = vec![root.join("backups")];
    if let Some(s) = saved {
        if let Some(p) = s.source
            && !sources.contains(&p)
        {
            sources.push(p)
        }
        targets.push(s.target)
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let host = listener.local_addr()?.to_string();
    let url = format!("http://{host}/");
    let app = Arc::new(App {
        monitor: Default::default(),
        jobs: Default::default(),
        packs: Default::default(),
        root: root.clone(),
        host,
        token: Uuid::new_v4().to_string(),
        sources: Mutex::new(sources),
        targets: Mutex::new(targets),
        picker: Default::default(),
        saving: Default::default(),
    });
    upgrade::check();
    let worker = vault::start(app.clone());
    let quick = reports::background(app.clone());
    let full = reports::full_worker(app.clone());
    if std::env::var_os("WBR_OFFLINE").is_none() {
        let _ = packages::start(app.clone(), 0, "download");
    }

    let router=Router::new()
 .route("/api/action",post(reports::api)).route("/api/result",post(reports::result))
 .route("/desk",get(async |State(a):State<Shared>|Html(format!(r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="session" content="{}"><link rel="icon" href="/favicon.svg"><title>战术复盘 | {}</title><link rel="stylesheet" href="/desk.css"><div id="app">正在读取本地数据…</div><script src="/desk.js"></script></html>"#,a.token,env!("WBR_NAME")))))
 .route("/desk.js",get(async ||([("content-type","text/javascript")],include_str!("../../local-web/dist/desk.js"))))
 .route("/desk.css",get(async ||([("content-type","text/css")],include_str!("../../local-web/dist/desk.css"))))
 .route("/game/{*key}",get(assets::image))
 .route("/favicon.svg",get(async ||([("content-type","image/svg+xml")],include_str!("../../local-web/desk/assets/branding/favicon.svg"))))
 .route("/brand.svg",get(async ||([("content-type","image/svg+xml")],include_str!("../../local-web/desk/assets/branding/wbr-mark.svg"))))
 .route("/api/replay",post(exchange::replay).layer(axum::extract::DefaultBodyLimit::max(128*1024*1024)))
 .route("/api/library",post(vault::listing)).route("/api/control",post(vault::control)).route("/",get(page))
 .route("/app.js",get(async ||([("content-type","text/javascript")],include_str!("../../local-web/dist/app.js"))))
 .route("/app.css",get(async ||([("content-type","text/css")],include_str!("../../local-web/dist/app.css"))))
 .route("/api/upgrade",post(upgrade::api)).route("/api/state",post(state)).route("/api/pick",post(pick)).route("/api/preview",post(update)).route("/api/save",post(update))
 .layer(axum::extract::DefaultBodyLimit::max(16384)).layer(middleware::from_fn_with_state(app.clone(),guard)).with_state(app.clone());
    let task = runtime.spawn(async move { axum::serve(listener, router).await });
    let info = root.join("instance.txt");
    fs::write(&info, &url)?;
    let result = desktop::tray(&root, url, silent);
    task.abort();
    app.jobs
        .stop
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = full.join();
    let _ = quick.join();
    app.monitor.stop();
    let _ = worker.join();
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    let _ = fs::remove_file(info);
    result
}
fn main() {
    // 打包检查直接读取当前二进制，不启动桌面、更新器或数据服务。
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--verify-bundled-art")) {
        std::process::exit(if assets::bundle_complete() { 0 } else { 1 });
    }
    if let Err(err) = upgrade::launch(run) {
        if env::var_os("WBR_TRIAL").is_some() {
            std::process::exit(1);
        }
        desktop::error(&format!("{err:#}"))
    }
}
