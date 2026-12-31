//! 快速摘要与人工整理独立存储，重算不影响收藏。
use crate::{Api, App, Shared, db, invalid, packages, read_settings, vault};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as V, json};
use std::{
    fs,
    io::{BufRead, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::Duration,
};
#[derive(Default)]
pub struct Jobs {
    pub stop: AtomicBool,
    pub pause: AtomicBool,
}
pub fn init(root: &Path) -> Result<()> {
    let c = db(root)?;
    let current: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current < 3 {
        if read_settings(root)?.is_some() {
            c.execute(
                "VACUUM INTO ?",
                [root
                    .join(format!("before-m3-{}.sqlite", uuid::Uuid::new_v4()))
                    .to_string_lossy()],
            )?;
        }
        c.execute_batch("BEGIN;
 CREATE TABLE summaries(hash TEXT PRIMARY KEY,brief TEXT NOT NULL,detail TEXT,level INTEGER NOT NULL);
 CREATE TABLE marks(hash TEXT PRIMARY KEY,fav INTEGER,note TEXT,tags TEXT);
 CREATE TABLE analysis(hash TEXT PRIMARY KEY,status TEXT NOT NULL,result TEXT,updated INTEGER);
 PRAGMA user_version=3;COMMIT;")?;
    }
    c.execute(
        "CREATE TABLE IF NOT EXISTS trash(hash TEXT PRIMARY KEY)",
        [],
    )?;
    c.execute_batch(include_str!("revisions.sql"))?;
    c.execute(
        "UPDATE analysis SET status='排队中' WHERE status LIKE '解析中%'",
        [],
    )?;
    Ok(())
}
fn valid(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn file(c: &Connection, hash: &str) -> Result<(PathBuf, fs::File)> {
    let mut stmt=c.prepare("SELECT path FROM copies WHERE hash=?1 AND valid=1 UNION ALL SELECT path FROM locations WHERE hash=?1")?;
    for row in stmt.query_map([hash], |r| r.get::<_, String>(0))? {
        let p = PathBuf::from(row?);
        if let Ok(mut f) = vault::source_handle(&p)
            && f.metadata()?.len() <= 128 * 1024 * 1024
            && vault::digest(&mut f)? == hash
        {
            use std::io::Seek;
            f.rewind()?;
            return Ok((p, f));
        }
    }
    bail!("没有内容匹配的原件或备份，或文件超过 128 MB")
}
fn summarize(c: &Connection, hash: &str, deep: bool, auto: bool) -> Result<()> {
    let parsed = (|| -> Result<V> {
        let (_, f) = file(c, hash)?;
        let mut bytes = Vec::new();
        f.take(if deep { 128 * 1024 * 1024 } else { 4194316 })
            .read_to_end(&mut bytes)?;
        if deep {
            replay_lite::parse(&bytes)
        } else {
            replay_lite::header(&bytes)
        }
    })();
    let mut brief = match parsed {
        Ok(b) => b,
        Err(e) => json!({"state":"无法读取","reason":e.to_string()}),
    };
    let (rank, count) = ranking(&brief);
    brief["rank"] = json!(rank);
    brief["teamSize"] = json!(count);
    let report = brief["fleet"].is_array().then(|| brief.to_string());
    brief.as_object_mut().unwrap().remove("fleet");
    let level = if deep || brief["state"] == "无法读取" {
        2
    } else {
        1
    };
    c.execute("INSERT INTO summaries VALUES(?,?,?,?) ON CONFLICT(hash) DO UPDATE SET
 brief=CASE WHEN excluded.detail IS NULL AND detail IS NOT NULL THEN brief ELSE excluded.brief END,detail=coalesce(excluded.detail,detail),level=excluded.level",params![hash,brief.to_string(),report,level])?;
    if auto && !replay_lite::too_old(&brief) && brief["build"].is_number() {
        c.execute("INSERT OR IGNORE INTO analysis SELECT ?1,'排队中',NULL,unixepoch() WHERE NOT EXISTS(SELECT 1 FROM trash WHERE hash=?1)",[hash])?;
    }
    Ok(())
}
// 回放目录时间来自 Windows FILETIME，按秒与本次启动时间比较。
fn fresh_battle(c: &Connection, hash: &str, started: u64) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM locations l JOIN summaries s USING(hash)
        WHERE l.hash=?1 AND s.detail IS NULL
        AND l.mtime/10000000-11644473600 BETWEEN max(?2,unixepoch()-300) AND unixepoch()+1
        AND NOT EXISTS(SELECT 1 FROM trash WHERE hash=?1))",
        params![hash, started],
        |r| r.get(0),
    )
}
pub fn background(app: Shared) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        // 提前退港时，游戏可能要等本局结束才补写结算。只延后可选的未结算提醒。
        let mut pending = std::collections::VecDeque::<(std::time::Instant, String)>::new();
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        while !app.jobs.stop.load(SeqCst) {
            let result = (|| -> Result<bool> {
                if !vault::active(&app.root)? || app.jobs.pause.load(SeqCst) {
                    return Ok(false);
                }
                let Some(prefs) = read_settings(&app.root)? else {
                    return Ok(false);
                };
                let c = db(&app.root)?;
                let _ = add_rank(&c);
                if !prefs.battle_notify || !prefs.popup.partial {
                    pending.clear();
                }
                while pending.front().is_some_and(|(t, _)| t.elapsed() >= Duration::from_secs(20 * 60)) {
                    if let Some((_, hash)) = pending.pop_front() {
                        let _ = crate::popup::send(&app.root, &c, &hash, &prefs.popup, false);
                    }
                }
                let mut stmt=c.prepare("SELECT o.hash,coalesce(s.level,0) AS n FROM objects o LEFT JOIN summaries s ON s.hash=o.hash WHERE coalesce(s.level,0)<?1 ORDER BY n,o.mtime DESC LIMIT 12")?;
                let items = stmt
                    .query_map([if prefs.summary { 2 } else { 1 }], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                drop(stmt);
                if items.is_empty() {
                    return Ok(false);
                }
                for (hash, level) in items {
                    if app.jobs.stop.load(SeqCst) || app.jobs.pause.load(SeqCst) {
                        break;
                    }
                    let notify = level == 1
                        && prefs.battle_notify
                        && fresh_battle(&c, &hash, started).unwrap_or(false);
                    summarize(&c, &hash, level == 1, prefs.full)?;
                    if notify && prefs.popup.partial && c.query_row(
                        "SELECT json_extract(brief,'$.state')='无结算' FROM summaries WHERE hash=?",
                        [&hash], |r| r.get::<_, bool>(0),
                    )? {
                        pending.push_back((std::time::Instant::now(), hash));
                    } else if notify {
                        let _ = crate::popup::send(&app.root, &c, &hash, &prefs.popup, false);
                    }
                }
                Ok(true)
            })();
            if !matches!(result, Ok(true)) {
                thread::sleep(Duration::from_millis(800))
            }
        }
    })
}
fn request(app: &Shared, body: &V) -> Result<V> {
    let c = db(&app.root)?;
    let act = body["action"].as_str().context("缺少操作")?;
    let hash = body["hash"].as_str().unwrap_or("");
    if act == "dailyAccount" {
        if let Some(owner) = body["owner"].as_str() {
            ensure!(!owner.is_empty()&&owner.len()<=256 && c.query_row("SELECT EXISTS(SELECT 1 FROM summaries WHERE json_extract(brief,'$.owner')=?)",[owner],|r|r.get::<_,bool>(0))?,"找不到该记录者");
            c.execute(
                "INSERT OR REPLACE INTO daily_preferences VALUES('owner',?)",
                [owner],
            )?;
        }
        return Ok(json!(
            c.query_row(
                "SELECT value FROM daily_preferences WHERE key='owner'",
                [],
                |r| r.get::<_, String>(0)
            )
            .optional()?
        ));
    }
    if act == "catalog" {
        return Ok(replay_lite::catalog());
    }
    if act == "pause" {
        app.jobs.pause.store(body["paused"] == true, SeqCst);
        return Ok(json!(true));
    }
    if act == "packages" {
        return packages::action(app, body);
    }
    ensure!(
        valid(hash)
            && c.query_row(
                "SELECT EXISTS(SELECT 1 FROM objects WHERE hash=?)",
                [hash],
                |r| r.get::<_, bool>(0)
            )?,
        "记录不存在"
    );
    match act {
        "playGame" => {
            let (path, f) = file(&c, hash)?;
            let mut bytes = Vec::new();
            f.take(4194316).read_to_end(&mut bytes)?;
            let header = replay_lite::header(&bytes)?;
            crate::playback::launch(&app.root, &path, header["build"].as_u64())?;
        }
        "previewBattle" => {
            let options = if let Some(o) = body.get("popup") {
                serde_json::from_value(o.clone())?
            } else {
                read_settings(&app.root)?
                    .map(|p| p.popup)
                    .unwrap_or_default()
            };
            crate::popup::send(&app.root, &c, hash, &options, true)?;
        }
        "trash" => {
            ensure!(!c.query_row("SELECT EXISTS(SELECT 1 FROM analysis WHERE hash=? AND (status IN ('排队中','等待数据包') OR status LIKE '解析中%'))",[hash],|r|r.get::<_,bool>(0))?,"请先取消该场解析");
            if body["restore"] == true {
                c.execute("DELETE FROM trash WHERE hash=?", [hash])?;
            } else {
                c.execute("INSERT OR IGNORE INTO trash VALUES(?)", [hash])?;
            }
        }
        "save" => {
            let note = body["note"].as_str().unwrap_or("").trim();
            let tags = body["tags"].as_str().unwrap_or("").trim();
            ensure!(
                note.chars().count() <= 2000 && tags.chars().count() <= 300,
                "备注或标签过长"
            );
            c.execute(
                "INSERT OR REPLACE INTO marks VALUES(?,?,?,?)",
                params![hash, body["fav"] == true, note, tags],
            )?;
        }
        "detail" => {
            let cached = || {
                c.query_row::<String, _, _>(
                    "SELECT detail FROM summaries WHERE hash=? AND detail IS NOT NULL",
                    [hash],
                    |r| r.get(0),
                )
                .context("暂无适配的详细战报")
            };
            let mut detail: V = serde_json::from_str(&cached()?)?;
            // 按需刷新旧版逐舰统计，原件丢失时保留已有战报与个人记录。
            if detail["shipDamageOnly"] != true {
                summarize(&c, hash, true, false)?;
                detail = serde_json::from_str(&cached()?)?;
            }
            replay_lite::display_names(&mut detail);
            return Ok(detail);
        }
        "retry" => {
            c.execute("INSERT INTO summaries VALUES(?, '{}',NULL,1) ON CONFLICT(hash) DO UPDATE SET level=1",[hash])?;
            if !read_settings(&app.root)?.is_some_and(|s| s.summary) {
                summarize(&c, hash, true, false)?
            }
        }
        "full" => {
            if replay_lite::too_old(&build_info(&c, hash)?) {
                bail!("版本过于久远，无法完整解析")
            }
            let status = if body["download"] == true {
                ensure!(
                    build_info(&c, hash)?["build"]
                        .as_u64()
                        .is_some_and(|b| b > 0),
                    "未识别构建号"
                );
                "等待数据包"
            } else {
                "排队中"
            };
            c.execute("INSERT INTO analysis VALUES(?,?,NULL,unixepoch()) ON CONFLICT(hash) DO UPDATE SET status=excluded.status,updated=unixepoch() WHERE status NOT LIKE '解析中%'",params![hash,status])?;
        }
        "cancel" => {
            c.execute("UPDATE analysis SET status='已取消' WHERE hash=? AND (status IN ('排队中','等待数据包') OR status LIKE '解析中%')",[hash])?;
        }
        _ => bail!("未知操作"),
    }
    Ok(json!(true))
}
pub async fn api(State(app): State<Shared>, Json(body): Json<V>) -> Api<Json<V>> {
    tokio::task::spawn_blocking(move || request(&app, &body))
        .await
        .map_err(invalid)?
        .map(Json)
        .map_err(invalid)
}
pub async fn result(State(app): State<Shared>, Json(body): Json<V>) -> Api<Response> {
    let data = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let c = db(&app.root)?;
        let hash = body["hash"].as_str().context("缺少回放")?;
        ensure!(valid(hash), "无效回放");
        if body["kind"] == "original" {
            let mut bytes = vec![];
            file(&c, hash)?.1.read_to_end(&mut bytes)?;
            return Ok(bytes);
        }
        let id: String = c.query_row("SELECT result FROM analysis WHERE hash=?", [hash], |r| {
            r.get(0)
        })?;
        ensure!(uuid::Uuid::parse_str(&id).is_ok(), "无效结果");
        let root = app.root.join("results").join(id);
        let name = match body["kind"].as_str() {
            Some("manifest") => "manifest.json",
            Some("chunk" | "preview") => "chunks/dataset.json",
            _ => bail!("不支持此数据类型"),
        };
        let p = root.join(name);
        ensure!(
            p.canonicalize()?
                .starts_with(app.root.join("results").canonicalize()?),
            "越界"
        );
        if body["kind"] == "preview" {
            let manifest = root.join("manifest.json").canonicalize()?;
            ensure!(manifest.starts_with(app.root.join("results").canonicalize()?), "越界");
            return crate::preview::render(&fs::read(manifest)?, &fs::read(p)?);
        }
        Ok(fs::read(p)?)
    })
    .await
    .map_err(invalid)?
    .map_err(invalid)?;
    Ok(([("content-type", "application/json")], data).into_response())
}

fn build_info(c: &Connection, key: &str) -> Result<V> {
    let raw: String = c.query_row("SELECT brief FROM summaries WHERE hash=?", [key], |r| {
        r.get(0)
    })?;
    Ok(serde_json::from_str(&raw)?)
}
fn analyze(app: &App, c: &Connection, key: &str) -> Result<String> {
    ensure!(valid(key), "无效回放");

    let summary = build_info(c, key)?;
    if replay_lite::too_old(&summary) {
        bail!("版本过于久远，无法完整解析")
    }
    let build = summary["build"].as_u64().context("文件头无法识别")?;
    let exe = std::env::current_exe()?.with_file_name("wbr-core-cli.exe");
    ensure!(exe.is_file(), "缺少 wbr-core-cli.exe，请完整解压");
    let mut cmd = Command::new(&exe);
    cmd.creation_flags(0x08000000).arg("parse");
    let pack = packages::folder(&app.root, build);
    let game = read_settings(&app.root)?
        .and_then(|s| s.source)
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let bundled = exe
        .parent()
        .unwrap()
        .join(format!("constants/{build}.json"));
    let local = pack.join("constants.json");
    let constants = if local.is_file() { local } else { bundled };
    ensure!(constants.is_file(), "缺少精确字段表，请下载版本数据");
    if pack.join("metadata.toml").is_file() {
        cmd.arg("--extracted").arg(pack);
    } else if let Some(g) = game.filter(|g| g.join(format!("bin/{build}/idx")).is_dir()) {
        cmd.arg("--game").arg(g);
    } else {
        bail!("缺少对应的游戏数据包，请下载后重试")
    }
    let id = uuid::Uuid::new_v4().to_string();
    let dir = app.root.join("results").join(&id);
    fs::create_dir_all(dir.parent().unwrap())?;

    // 临时文件的最后一个句柄关闭时由系统清理，工作进程不占用原件。
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    let source = app.root.join(format!("input-{id}.wowsreplay"));
    let mut snapshot = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(&source)?;
    let (_, mut input) = file(c, key)?;
    std::io::copy(&mut input, &mut snapshot)?;
    drop(input);
    snapshot.sync_all()?;
    cmd.arg("--replay").arg(&source);
    let mut child = cmd
        .arg("--constants")
        .arg(constants)
        .arg("--out")
        .arg(&dir)
        .arg("--progress-jsonl")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if let Ok(m) = serde_json::from_str::<V>(&line) {
                let msg = match m["stage"].as_str().unwrap_or("") {
                    "scanning_packets" => format!(
                        "解析中  {}%",
                        m["current"].as_u64().unwrap_or(0).saturating_mul(100)
                            / m["total"].as_u64().unwrap_or(1).max(1)
                    ),
                    "building_dataset" => "解析中  生成复盘".to_string(),
                    _ => "解析中  加载资源".to_string(),
                };
                let _ = tx.send(msg);
            }
        }
    });
    let status = loop {
        if let Some(code) = child.try_wait()? {
            break code;
        }
        if app.jobs.stop.load(SeqCst)
            || c.query_row("SELECT status FROM analysis WHERE hash=?", [key], |r| {
                r.get::<_, String>(0)
            })
            .is_ok_and(|s| s == "已取消")
        {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            bail!("已取消")
        }
        if let Some(msg) = rx.try_iter().last() {
            let _ = c.execute(
                "UPDATE analysis SET status=? WHERE hash=? AND status LIKE '解析中%'",
                params![msg, key],
            );
        }
        thread::sleep(Duration::from_millis(250));
    };
    let _ = reader.join();
    ensure!(
        status.success()
            && dir.join("manifest.json").is_file()
            && dir.join("chunks/dataset.json").is_file(),
        "解析失败，请检查精确版本包及回放完整性"
    );
    Ok(id)
}
pub fn resume(c: &Connection, build: u64, status: &str) -> Result<()> {
    c.execute("UPDATE analysis SET status=?,updated=unixepoch() WHERE status='等待数据包' AND hash IN (SELECT hash FROM summaries WHERE json_extract(brief,'$.build')=?)",params![status,build])?;
    Ok(())
}
fn pending_download(app: &Shared, c: &Connection) -> Result<()> {
    if app.packs.running.load(SeqCst) {
        return Ok(());
    }
    let build=c.query_row("SELECT json_extract(s.brief,'$.build') FROM analysis a JOIN summaries s USING(hash) WHERE a.status='等待数据包' ORDER BY a.updated,a.rowid LIMIT 1",[],|r|r.get::<_,u64>(0)).optional()?;
    if let Some(id) = build {
        let path = packages::folder(&app.root, id);
        if path.join("metadata.toml").is_file() && path.join("constants.json").is_file() {
            resume(c, id, "排队中")?;
        } else {
            packages::start(app.clone(), id, "download")?;
        }
    }
    Ok(())
}
pub fn full_worker(app: Shared) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !app.jobs.stop.load(SeqCst) {
            if !app.jobs.pause.load(SeqCst)&&let Ok(c)=db(&app.root)
 &&pending_download(&app,&c).is_ok()
 &&let Ok(Some(h))=c.query_row("SELECT hash FROM analysis WHERE status='排队中' ORDER BY updated,rowid LIMIT 1",[],|r|r.get::<_,String>(0)).optional()
 &&c.execute("UPDATE analysis SET status='解析中' WHERE hash=? AND status='排队中'",[&h]).ok()==Some(1){
 let _guard=app.packs.gate.lock().unwrap();
 match analyze(&app,&c,&h){
 Ok(id)=>{let _=c.execute("UPDATE analysis SET status='已完成',result=? WHERE hash=? AND status LIKE '解析中%'",params![id,h]);}
 Err(e)=>{let _=c.execute("UPDATE analysis SET status=? WHERE hash=? AND status LIKE '解析中%'",params![e.to_string(),h]);}
 }
 }else{thread::sleep(Duration::from_millis(500))}
        }
    })
}

// 已经入库的战斗从现有结算补齐名次，不重新读原件。
fn ranking(d: &V) -> (Option<usize>, Option<usize>) {
    let Some(team) = d["own"]
        .as_u64()
        .and_then(|i| d["fleet"][i as usize]["team"].as_i64())
    else {
        return (None, None);
    };
    let mut n = 0;
    let mut ahead = 0;
    let mut known = true;
    let xp = d["xp"].as_u64();
    for p in d["fleet"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["team"] == team)
    {
        n += 1;
        if let (Some(a), Some(b)) = (p["xp"].as_u64(), xp) {
            ahead += usize::from(a > b)
        } else {
            known = false
        }
    }
    ((known && n > 0).then_some(ahead + 1), Some(n))
}
fn add_rank(c: &Connection) -> Result<()> {
    let mut stmt=c.prepare("SELECT hash,brief,detail FROM summaries WHERE detail IS NOT NULL AND instr(brief,'\"teamSize\"')=0 LIMIT 32")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    for (hash, brief, detail) in rows {
        let mut data: V = serde_json::from_str(&brief)?;
        let (rank, count) = ranking(&serde_json::from_str(&detail)?);
        data["rank"] = json!(rank);
        data["teamSize"] = json!(count);
        tx.execute(
            "UPDATE summaries SET brief=? WHERE hash=? AND brief=?",
            params![data.to_string(), hash, brief],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod experience_tests {
    use super::*;
    #[test]
    fn same_battle_only() -> Result<()> {
        let brief = json!({"stamp":"2025-01-01 12:00:00","build":123,"owner":"A",
            "ship":{"key":"PASD610"},"mapKey":"19_OC_prey","state":"无结算"});
        let mut settled = brief.clone();
        settled["state"] = json!("战报可用");
        let c = pair(&brief, &settled)?;
        let count = || c.query_row("SELECT count(*) FROM settled_revisions", [], |r| r.get::<_, i64>(0));
        assert_eq!(count()?, 1);
        for (key, value) in [
            ("owner", json!("B")), ("ship", json!({"key":"other"})),
            ("stamp", json!("2025-01-01 12:01:00")), ("build", json!(124)),
            ("mapKey", json!("other")), ("state", json!("无结算")),
        ] {
            let mut other = settled.clone();
            other[key] = value;
            c.execute("UPDATE summaries SET brief=? WHERE hash='b'", [other.to_string()])?;
            assert_eq!(count()?, 0, "{key}");
        }
        c.execute("UPDATE summaries SET brief=? WHERE hash='b'", [settled.to_string()])?;
        c.execute("UPDATE summaries SET brief=? WHERE hash='a'", [settled.to_string()])?;
        assert_eq!(count()?, 0);
        Ok(())
    }

    fn pair(before: &V, after: &V) -> Result<Connection> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE objects(hash TEXT PRIMARY KEY,name TEXT,bytes INTEGER);
            CREATE TABLE summaries(hash TEXT PRIMARY KEY,brief TEXT);
            INSERT INTO objects VALUES('a','match.wowsreplay',10),('b','match.wowsreplay',20);")?;
        c.execute_batch(include_str!("revisions.sql"))?;
        c.execute("INSERT INTO summaries VALUES('a',?)", [before.to_string()])?;
        let visible = || c.query_row("SELECT group_concat(hash) FROM summaries WHERE hash NOT IN
            (SELECT previous FROM settled_revisions)", [], |r| r.get::<_, String>(0));
        assert_eq!(visible()?, "a");
        c.execute("INSERT INTO summaries VALUES('b',?)", [after.to_string()])?;
        assert_eq!(visible()?, "b");
        Ok(c)
    }

    #[test]
    #[ignore = "需要同一场战斗的结算前后两份本机样本"]
    fn real_revision_pair() -> Result<()> {
        let load = |var| replay_lite::parse(&fs::read(std::env::var_os(var).unwrap()).unwrap());
        let before = load("WBR_PARTIAL")?;
        let after = load("WBR_SETTLED")?;
        assert_eq!(before["state"], "无结算");
        assert_eq!(after["state"], "战报可用");
        pair(&before, &after)?;
        Ok(())
    }

    #[test]
    fn new_game_only_and_resume_matching_jobs() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(r#"
        CREATE TABLE locations(hash,mtime);
        CREATE TABLE trash(hash);
        CREATE TABLE summaries(hash,brief,detail);
        CREATE TABLE analysis(hash,status,updated);
        INSERT INTO locations VALUES('a',(unixepoch()+11644473600)*10000000),('b',(unixepoch()+11644473000)*10000000);
        INSERT INTO summaries VALUES('a','{"build":1}',NULL),('b','{"build":2}',NULL),('c','{"build":1}',NULL);
        INSERT INTO analysis VALUES('a','等待数据包',0),('b','等待数据包',0),('c','已取消',0);"#)?;
        assert!(fresh_battle(&c, "a", 0)?);
        assert!(!fresh_battle(&c, "b", 0)?);
        assert!(!fresh_battle(&c, "c", 0)?);
        c.execute("UPDATE summaries SET detail='{}' WHERE hash='a'", [])?;
        assert!(!fresh_battle(&c, "a", 0)?);
        resume(&c, 1, "排队中")?;
        let status = |h: &str| {
            c.query_row("SELECT status FROM analysis WHERE hash=?", [h], |r| {
                r.get::<_, String>(0)
            })
        };
        assert_eq!(status("a")?, "排队中");
        assert_eq!(status("b")?, "等待数据包");
        assert_eq!(status("c")?, "已取消");
        Ok(())
    }
}
