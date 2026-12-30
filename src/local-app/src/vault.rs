//! M2：来源仅以只读方式打开。对象按内容归一，写入只发生在受控备份区。
use crate::{
    Api, App, Shared, db,
    desktop::wide,
    invalid,
    library::{self, Candidate, Mode, Scan, Settings},
    read_settings,
};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, MoveFileW,
};

#[derive(Default, Serialize)]
struct Progress {
    scanning: bool,
    total: usize,
    waiting: usize,
    done: usize,
    skipped: u64,
    errors: Vec<String>,
    failed: usize,
}
#[derive(Default, Serialize)]
struct Audit {
    running: bool,
    checked: usize,
    total: usize,
    failed: usize,
    reused: usize,
}
#[derive(Default)]
pub struct Monitor {
    epoch: AtomicU64,
    paused: AtomicBool,
    quit: AtomicBool,
    progress: Mutex<Progress>,
    verify: AtomicBool,
    audit: Mutex<Audit>,
}
impl Monitor {
    pub fn reset(&self) {
        self.epoch.fetch_add(1, SeqCst);
    }
    pub fn stop(&self) {
        self.quit.store(true, SeqCst)
    }
    fn changed(&self, id: u64) -> bool {
        self.quit.load(SeqCst) || self.paused.load(SeqCst) || self.epoch.load(SeqCst) != id
    }
}
pub fn init(root: &Path) -> Result<()> {
    let c = db(root)?;
    let version: i32 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(version <= 3, "此数据目录由较新版本创建");
    if version < 2 {
        if read_settings(root)?.is_some() {
            let snapshot = root.join(format!("before-m2-{}.sqlite", uuid::Uuid::new_v4()));
            c.execute("VACUUM INTO ?1", [snapshot.to_string_lossy()])?;
        }
        c.execute_batch(
            "BEGIN;
 CREATE TABLE IF NOT EXISTS policy(id INTEGER PRIMARY KEY,source TEXT,mode TEXT);
 CREATE TABLE IF NOT EXISTS baseline(path TEXT PRIMARY KEY,bytes INTEGER,mtime INTEGER,hash TEXT);
 CREATE TABLE IF NOT EXISTS objects(hash TEXT PRIMARY KEY,bytes INTEGER,name TEXT,mtime INTEGER);
 CREATE TABLE IF NOT EXISTS locations(path TEXT PRIMARY KEY,hash TEXT,bytes INTEGER,mtime INTEGER);
 CREATE INDEX IF NOT EXISTS by_hash ON locations(hash);
 CREATE TABLE IF NOT EXISTS copies(path TEXT PRIMARY KEY,hash TEXT,valid INTEGER);
 CREATE INDEX IF NOT EXISTS copies_hash ON copies(hash);
 CREATE TABLE IF NOT EXISTS transfers(hash TEXT PRIMARY KEY,target TEXT,temp TEXT);
 PRAGMA user_version=2; COMMIT;",
        )?;
    }
    c.execute_batch("CREATE TABLE IF NOT EXISTS verified(path TEXT PRIMARY KEY,hash TEXT,bytes INTEGER,mtime INTEGER,created INTEGER)")?;
    Ok(())
}
pub fn active(root: &Path) -> Result<bool> {
    Ok(db(root)?.query_row("SELECT count(*) FROM policy", [], |r| r.get::<_, i64>(0))? > 0)
}
fn text(p: &Path) -> Result<&str> {
    p.to_str().context("路径无法转换为文本")
}
pub fn configure(c: &Connection, s: &Settings, scan: &Scan) -> Result<()> {
    let mode = serde_json::to_string(&s.mode)?;
    let source = s.source.as_deref().map(text).transpose()?;
    let unchanged: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM policy WHERE source IS ?1 AND mode=?2)",
        params![source, mode],
        |r| r.get(0),
    )?;
    if !unchanged {
        c.execute("DELETE FROM baseline", [])?;
        if s.mode == Mode::New {
            let mut stmt=c.prepare("INSERT INTO baseline VALUES(?1,?2,?3,(SELECT hash FROM locations WHERE path=?1 AND bytes=?2 AND mtime=?3))")?;
            for f in &scan.files {
                stmt.execute(params![text(&f.path)?, f.size, f.modified])?;
            }
        }
    }
    c.execute(
        "INSERT OR REPLACE INTO policy VALUES(1,?,?)",
        params![source, mode],
    )?;
    Ok(())
}
pub(crate) fn destination(base: &Path, hash: &str) -> PathBuf {
    base.join("WBR-Backups")
        .join(&hash[..2])
        .join(format!("{hash}.wowsreplay"))
}
pub fn estimate(root: &Path, s: &Settings, scan: &mut Scan) -> Result<()> {
    if s.mode == Mode::Off {
        return Ok(());
    }
    let c = db(root)?;
    let mut stmt=c.prepare("SELECT l.hash FROM locations l JOIN copies b ON b.hash=l.hash WHERE l.path=? AND l.bytes=? AND l.mtime=? AND b.valid=1")?;
    let ongoing = s.mode == Mode::New
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM policy WHERE mode=? AND source=?)",
            params![
                serde_json::to_string(&s.mode)?,
                s.source.as_deref().map(text).transpose()?
            ],
            |r| r.get::<_, bool>(0),
        )?;
    let mut existing =
        c.prepare("SELECT EXISTS(SELECT 1 FROM baseline WHERE path=? AND bytes=? AND mtime=?)")?;
    scan.required = 0;
    for f in &scan.files {
        let included = match s.mode {
            Mode::All => true,
            Mode::New => {
                ongoing
                    && !existing.query_row(params![text(&f.path)?, f.size, f.modified], |r| {
                        r.get::<_, bool>(0)
                    })?
            }
            Mode::Custom => s.groups.contains(&f.group),
            Mode::Off => false,
        };
        if !included {
            continue;
        }
        let known: Option<String> = stmt
            .query_row(params![text(&f.path)?, f.size, f.modified], |r| r.get(0))
            .optional()?;
        if !known.is_some_and(|hash| {
            destination(&s.target, &hash)
                .metadata()
                .is_ok_and(|m| m.len() == f.size)
        }) {
            scan.required += f.size
        }
    }
    Ok(())
}
fn safe_dir(p: &Path) -> Result<()> {
    if !p.try_exists()? {
        fs::create_dir(p)?;
    }
    ensure!(library::normal(p)? == p, "备份目录已被重定向");
    Ok(())
}
fn prepare(base: &Path, hash: &str) -> Result<PathBuf> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|x| x.is_ascii_hexdigit()),
        "备份标识无效"
    );
    let path = destination(base, hash);
    safe_dir(base)?;
    safe_dir(&base.join("WBR-Backups"))?;
    safe_dir(path.parent().unwrap())?;
    Ok(path)
}
pub fn locked(path: &Path) -> Result<File> {
    read_handle(path, FILE_SHARE_READ)
}
// 允许游戏及插件重命名已打开的原件，读取过程仍拒绝写入。
pub fn source_handle(path: &Path) -> Result<File> {
    read_handle(
        path,
        FILE_SHARE_READ | windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE,
    )
}
fn read_handle(path: &Path, sharing: u32) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "拒绝链接或特殊文件"
    );
    Ok(file)
}
pub fn digest(file: &mut File) -> Result<String> {
    let mut hasher = Sha256::new();
    io::copy(file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}
fn verify(path: &Path, hash: &str) -> Result<()> {
    ensure!(
        digest(&mut locked(path)?)? == hash,
        "副本校验失败，保留已有文件"
    );
    Ok(())
}
// 只有确认写入意图、目标命名和内容后才发布；MoveFileW 不替换已有文件。
fn publish(c: &Connection, base: &Path, hash: &str, name: &str) -> Result<()> {
    ensure!(
        name.ends_with(".part")
            && uuid::Uuid::parse_str(name.trim_end_matches(".part")).is_ok()
            && Path::new(name).components().count() == 1,
        "临时记录无效"
    );
    let final_path = prepare(base, hash)?;
    let tmp = final_path.with_file_name(name);
    if !final_path.try_exists()? {
        verify(&tmp, hash)?;
        let ok = unsafe { MoveFileW(wide(&tmp).as_ptr(), wide(&final_path).as_ptr()) };
        ensure!(ok != 0, "无法发布副本：{}", io::Error::last_os_error());
    }
    verify(&final_path, hash)?;
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO copies VALUES(?,?,1)",
        params![text(&final_path)?, hash],
    )?;
    if let Some((size, modified, created)) = stamp(&final_path) {
        tx.execute(
            "INSERT OR REPLACE INTO verified VALUES(?,?,?,?,?)",
            params![text(&final_path)?, hash, size, modified, created],
        )?;
    }
    tx.execute("DELETE FROM transfers WHERE hash=?", [hash])?;
    tx.commit()?;
    Ok(())
}
fn recover(c: &Connection, base: &Path) -> Result<()> {
    let mut stmt = c.prepare("SELECT hash,temp FROM transfers WHERE target=?")?;
    let pending = stmt
        .query_map([text(base)?], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (hash, name) in pending {
        let path = prepare(base, &hash)?;
        let tmp = path.with_file_name(&name);
        ensure!(
            name.ends_with(".part")
                && uuid::Uuid::parse_str(name.trim_end_matches(".part")).is_ok()
                && Path::new(&name).components().count() == 1,
            "无效暂存路径"
        );
        if !path.try_exists()? && (!tmp.try_exists()? || digest(&mut locked(&tmp)?)? != hash) {
            // 不完整的本应用暂存文件无法发布，重新排队。保留陌生文件。
            if tmp.try_exists()? {
                fs::remove_file(tmp)?
            }
            c.execute("DELETE FROM transfers WHERE hash=?", [hash])?;
            continue;
        }
        publish(c, base, &hash, &name)?;
    }
    Ok(())
}
fn backup(c: &Connection, base: &Path, hash: &str, source: &mut File, size: u64) -> Result<()> {
    copy_with_space(c, base, hash, source, size, library::free_bytes)
}
fn copy_with_space(
    c: &Connection,
    base: &Path,
    hash: &str,
    source: &mut File,
    size: u64,
    space: impl FnOnce(&Path) -> Result<u64>,
) -> Result<()> {
    use std::io::Seek;
    let path = prepare(base, hash)?;
    let name = format!("{}.part", uuid::Uuid::new_v4());
    if !path.try_exists()? {
        ensure!(space(base)? >= size, "备份磁盘空间不足");
        let tmp = path.with_file_name(&name);
        let mut dest = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        c.execute(
            "INSERT INTO transfers VALUES(?,?,?)",
            params![hash, text(base)?, name],
        )?;
        source.rewind()?;
        ensure!(io::copy(source, &mut dest)? == size, "源文件长度发生变化");
        dest.flush()?;
        dest.sync_all()?;
    }
    publish(c, base, hash, &name)
}

#[derive(Default)]
struct Session {
    seen: HashMap<PathBuf, (u64, u64, Instant)>,
    done: HashSet<PathBuf>,
    restored: bool,
}
fn stamp(path: &Path) -> Option<(u64, u64, u64)> {
    let m = path.symlink_metadata().ok()?;
    (m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        .then(|| (m.len(), m.last_write_time(), m.creation_time()))
}
fn inspect_copies(c: &Connection, session: &mut Session, monitor: &Monitor, id: u64) -> Result<()> {
    let mut stmt=c.prepare("SELECT b.path,b.hash,b.valid,v.bytes,v.mtime,v.created FROM copies b LEFT JOIN verified v ON v.path=b.path AND v.hash=b.hash")?;
    let rows = stmt
        .query_map([], |r| {
            let saved = match r.get::<_, Option<u64>>(3)? {
                Some(size) => Some((size, r.get::<_, u64>(4)?, r.get::<_, u64>(5)?)),
                None => None,
            };
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                saved,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let force = monitor.verify.swap(false, SeqCst);
    let mut todo = vec![];
    for (path, hash, valid, saved) in &rows {
        let now = stamp(path);
        if force
            || (*valid && (now.is_none() || now != *saved))
            || (!*valid && now.is_some() && now != *saved)
        {
            todo.push((path, hash, *valid, now))
        }
    }
    if !force && todo.is_empty() {
        let mut audit = monitor.audit.lock().unwrap();
        if audit.total == 0 {
            audit.reused = rows.len();
        }
        return Ok(());
    }
    *monitor.audit.lock().unwrap() = Audit {
        running: true,
        total: todo.len(),
        reused: rows.len() - todo.len(),
        ..Default::default()
    };
    for group in todo.chunks(64) {
        let mut checked = vec![];
        for &(path, hash, old, now) in group {
            if monitor.changed(id) {
                monitor.audit.lock().unwrap().running = false;
                return Ok(());
            }
            let valid = now.is_some() && verify(path, hash).is_ok() && stamp(path) == now;
            checked.push((path, hash, old, now, valid));
        }
        let tx = c.unchecked_transaction()?;
        for (path, hash, old, now, valid) in checked {
            if old != valid {
                tx.execute(
                    "UPDATE copies SET valid=? WHERE path=? AND hash=?",
                    params![valid, text(path)?, hash],
                )?;
                if !valid {
                    session.done.clear();
                    session.restored = false
                }
            }
            if let Some((size, modified, created)) = now {
                tx.execute(
                    "INSERT OR REPLACE INTO verified VALUES(?,?,?,?,?)",
                    params![text(path)?, hash, size, modified, created],
                )?;
            } else {
                tx.execute("DELETE FROM verified WHERE path=?", [text(path)?])?;
            }
            let mut audit = monitor.audit.lock().unwrap();
            audit.checked += 1;
            if !valid {
                audit.failed += 1
            }
        }
        tx.commit()?;
    }
    monitor.audit.lock().unwrap().running = false;
    Ok(())
}

// 复用上次已完成的来源映射。仅跳过当前策略已经满足的文件。
fn restore_session(c: &Connection, s: &Settings, scan: &Scan, session: &mut Session) -> Result<()> {
    let mut stmt = c.prepare("SELECT hash FROM locations WHERE path=? AND bytes=? AND mtime=?")?;
    let mut valid =
        c.prepare("SELECT EXISTS(SELECT 1 FROM copies WHERE path=? AND hash=? AND valid=1)")?;
    for f in &scan.files {
        let hash: Option<String> = stmt
            .query_row(params![text(&f.path)?, f.size, f.modified], |r| r.get(0))
            .optional()?;
        let Some(h) = hash.filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let excluded = s.mode == Mode::Off
            || (s.mode == Mode::Custom && !s.groups.contains(&f.group))
            || (s.mode == Mode::New
                && c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM baseline WHERE hash=?)",
                    [&h],
                    |r| r.get::<_, bool>(0),
                )?);
        if excluded
            || valid.query_row(params![text(&destination(&s.target, &h))?, h], |r| {
                r.get::<_, bool>(0)
            })?
        {
            session
                .seen
                .insert(f.path.clone(), (f.size, f.modified, Instant::now()));
            session.done.insert(f.path.clone());
        }
    }
    session.restored = true;
    Ok(())
}
fn index(c: &Connection, s: &Settings, f: &Candidate) -> Result<()> {
    let path = text(&f.path)?;
    ensure!(
        library::normal(f.path.parent().unwrap())? == f.path.parent().unwrap(),
        "来源目录已变更"
    );
    let mut source = source_handle(&f.path).context("文件正在写入或不可读")?;
    let stable = |file: &File| -> Result<()> {
        let m = file.metadata()?;
        ensure!(
            m.len() == f.size && m.last_write_time() == f.modified,
            "文件仍在变化"
        );
        Ok(())
    };
    stable(&source)?;
    let hash = digest(&mut source)?;
    stable(&source)?;
    let indexed = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM locations WHERE path=? AND hash=? AND bytes=? AND mtime=?)",
        params![path, hash, f.size, f.modified],
        |r| r.get::<_, bool>(0),
    )?;
    let tx = c.unchecked_transaction()?;
    if !indexed {
        tx.execute(
            "INSERT OR IGNORE INTO objects VALUES(?,?,?,?)",
            params![
                hash,
                f.size,
                text(Path::new(f.path.file_name().unwrap()))?,
                f.modified
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO locations VALUES(?,?,?,?)",
            params![path, hash, f.size, f.modified],
        )?;
    }
    let include = match s.mode {
        Mode::All => true,
        Mode::Off => false,
        Mode::Custom => s.groups.contains(&f.group),
        Mode::New => {
            tx.execute(
                "UPDATE baseline SET hash=? WHERE path=? AND bytes=? AND mtime=? AND hash IS NULL",
                params![hash, path, f.size, f.modified],
            )?;
            !tx.query_row("SELECT EXISTS(SELECT 1 FROM baseline WHERE hash=?1 OR (hash IS NULL AND bytes=?2 AND mtime=?3))",params![hash,f.size,f.modified],|r|r.get::<_,bool>(0))?
        }
    };
    tx.commit()?;
    if include {
        let dest = destination(&s.target, &hash);
        let verified = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM copies WHERE path=? AND hash=? AND valid=1)",
            params![text(&dest)?, hash],
            |r| r.get::<_, bool>(0),
        )?;
        if !verified || !dest.try_exists()? {
            backup(c, &s.target, &hash, &mut source, f.size)?
        }
    }
    Ok(())
}
fn report(m: &Monitor, err: String) {
    let mut p = m.progress.lock().unwrap();
    p.failed += 1;
    if p.errors.len() < 4 {
        p.errors.push(err)
    }
}
fn pass(app: &App, c: &Connection, session: &mut Session, id: u64) -> Result<()> {
    let m = &app.monitor;
    if !active(&app.root)? {
        return Ok(());
    }
    let Some(s) = read_settings(&app.root)? else {
        return Ok(());
    };
    if s.target.try_exists()? {
        ensure!(library::normal(&s.target)? == s.target, "目标已重定向");
        recover(c, &s.target)?
    }
    inspect_copies(c, session, m, id)?;
    if s.source.is_none() {
        return Ok(());
    }
    let mut scan = library::scan(&s, &app.root)?;
    if !session.restored {
        restore_session(c, &s, &scan, session)?;
    }
    let paths: HashSet<_> = scan.files.iter().map(|f| f.path.clone()).collect();
    session.seen.retain(|p, _| paths.contains(p));
    session.done.retain(|p| paths.contains(p));
    let now = Instant::now();
    scan.files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    let mut todo = vec![];
    let mut waiting = 0;
    for f in &scan.files {
        let key = session
            .seen
            .entry(f.path.clone())
            .or_insert((f.size, f.modified, now));
        if (key.0, key.1) != (f.size, f.modified) {
            *key = (f.size, f.modified, now);
            session.done.remove(&f.path);
        }
        if session.done.contains(&f.path) {
            continue;
        }
        if key.2.elapsed() < Duration::from_secs(2) {
            waiting += 1;
            continue;
        }
        todo.push(f)
    }
    *m.progress.lock().unwrap() = Progress {
        total: paths.len(),
        waiting,
        skipped: scan.skipped,
        done: session.done.len(),
        scanning: !todo.is_empty(),
        ..Default::default()
    };
    for f in todo {
        if m.changed(id) {
            break;
        }
        if now.elapsed() > Duration::from_secs(3) {
            break;
        }
        let _guard = app.saving.lock().unwrap();
        if m.changed(id) {
            break;
        }
        match index(c, &s, f) {
            Ok(()) => {
                session.done.insert(f.path.clone());
                m.progress.lock().unwrap().done += 1;
            }
            Err(e) => report(
                m,
                format!("{}：{e:#}", f.path.file_name().unwrap().to_string_lossy()),
            ),
        }
    }
    m.progress.lock().unwrap().scanning = false;
    Ok(())
}
pub fn start(app: Shared) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let m = &app.monitor;
        let mut session = Session::default();
        let mut last = 0;
        let mut alerted = false;
        while !m.quit.load(SeqCst) {
            let id = m.epoch.load(SeqCst);
            if id != last {
                session = Session::default();
                last = id;
                *m.progress.lock().unwrap() = Progress::default()
            }
            if !m.paused.load(SeqCst)
                && let Err(e) = db(&app.root).and_then(|c| pass(&app, &c, &mut session, id))
            {
                *m.progress.lock().unwrap() = Progress::default();
                m.audit.lock().unwrap().running = false;
                report(m, format!("{e:#}"))
            }
            let failed = m.progress.lock().unwrap().failed > 0;
            if failed
                && !alerted
                && read_settings(&app.root)
                    .ok()
                    .flatten()
                    .is_some_and(|s| s.notify)
            {
                crate::desktop::backup_alert(&app.root)
            }
            alerted = failed;
            for _ in 0..20 {
                if m.quit.load(SeqCst) || m.epoch.load(SeqCst) != id {
                    break;
                }
                thread::sleep(Duration::from_millis(100))
            }
        }
    })
}
pub async fn control(State(app): State<Shared>, Json(action): Json<String>) -> Api<Json<bool>> {
    match action.as_str() {
        "pause" => app.monitor.paused.store(true, SeqCst),
        "resume" => app.monitor.paused.store(false, SeqCst),
        "verify" => {
            if app.monitor.paused.load(SeqCst) {
                return Err(invalid("请先恢复扫描"));
            }
            app.monitor.verify.store(true, SeqCst);
            app.monitor.audit.lock().unwrap().running = true;
        }
        "retry" => {}
        _ => return Err(invalid("未知操作")),
    }
    app.monitor.reset();
    Ok(Json(true))
}
fn records(app: &App) -> Result<Value> {
    let c = db(&app.root)?;
    let mut stmt=c.prepare("SELECT o.hash,o.name,o.bytes,o.mtime,(SELECT COUNT(*) FROM locations l WHERE l.hash=o.hash),(SELECT path FROM copies b WHERE b.hash=o.hash AND b.valid=1 LIMIT 1),(SELECT COUNT(*) FROM copies b WHERE b.hash=o.hash),s.brief,m.fav,m.note,m.tags,a.status,a.result,EXISTS(SELECT 1 FROM trash WHERE hash=o.hash) FROM objects o LEFT JOIN summaries s ON s.hash=o.hash LEFT JOIN marks m ON m.hash=coalesce(
        (SELECT hash FROM marks WHERE hash=o.hash),
        (SELECT r.previous FROM settled_revisions r JOIN marks prior ON prior.hash=r.previous
         JOIN objects older ON older.hash=r.previous WHERE r.final=o.hash ORDER BY older.mtime DESC LIMIT 1))
        LEFT JOIN analysis a ON a.hash=o.hash
        WHERE o.hash NOT IN (SELECT previous FROM settled_revisions) ORDER BY o.mtime DESC")?;
    let rows=stmt.query_map([],|row|{
 let hash:String=row.get(0)?;
 let name:String=row.get(1)?;let bytes:u64=row.get(2)?;let time:u64=row.get(3)?;
 let sources:u32=row.get(4)?;let backup:Option<String>=row.get(5)?;let known:u32=row.get(6)?;
 let brief:Option<String>=row.get(7)?;
 let mut info=brief.and_then(|s|serde_json::from_str::<Value>(&s).ok()).unwrap_or(json!({}));
 replay_lite::display_names(&mut info);
 Ok(json!({"info":info,"trash":row.get::<_,bool>(13)?,"fav":row.get::<_,Option<bool>>(8)?.unwrap_or(false),"note":row.get::<_,Option<String>>(9)?.unwrap_or_default(),"tags":row.get::<_,Option<String>>(10)?.unwrap_or_default(),"task":row.get::<_,Option<String>>(11)?,"ready":row.get::<_,Option<String>>(12)?.is_some(),"hash":hash,"name":name,"bytes":bytes,"date":time.saturating_sub(116444736000000000)/10000,"sources":sources,"backup":backup,"lost":backup.is_none()&&known>0}))
 })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(
        json!({"audit":*app.monitor.audit.lock().unwrap(),"packages":crate::packages::status(app),"stopped":app.jobs.pause.load(SeqCst),"rows":rows,"progress":*app.monitor.progress.lock().unwrap(),"paused":app.monitor.paused.load(SeqCst)}),
    )
}
pub async fn listing(State(app): State<Shared>) -> Api<Json<Value>> {
    tokio::task::spawn_blocking(move || records(&app))
        .await
        .map_err(invalid)?
        .map(Json)
        .map_err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seed(c: &Connection, base: &Path, hash: &str) -> Result<PathBuf> {
        let path = prepare(base, hash)?;
        let name = format!("{}.part", uuid::Uuid::new_v4());
        c.execute(
            "INSERT INTO transfers VALUES(?,?,?)",
            params![hash, text(base)?, name],
        )?;
        Ok(path.with_file_name(name))
    }
    #[test]
    fn interruption_and_collision() -> Result<()> {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root)?;
        let root = library::normal(&root)?;
        init(&root)?;
        let c = db(&root)?;
        let target = root.join("backups");
        let hash = format!("{:x}", Sha256::digest(b"complete"));
        let source_file = root.join("sample");
        fs::write(&source_file, b"complete")?;
        assert!(
            copy_with_space(&c, &target, &hash, &mut locked(&source_file)?, 8, |_| Ok(7)).is_err()
        );
        assert!(!destination(&target, &hash).exists());
        assert_eq!(fs::read(source_file)?, b"complete");
        let tmp = seed(&c, &target, &hash)?;
        fs::write(&tmp, b"part")?;
        recover(&c, &target)?;
        assert!(!tmp.exists());
        let path = destination(&target, &hash);
        assert!(!path.exists());
        let tmp = seed(&c, &target, &hash)?;
        fs::write(&tmp, b"complete")?;
        recover(&c, &target)?;
        verify(&path, &hash)?;
        c.execute("DELETE FROM copies", [])?;
        seed(&c, &target, &hash)?;
        recover(&c, &target)?;
        assert_eq!(
            c.query_row("SELECT count(*) FROM copies WHERE valid=1", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        fs::write(&path, b"other")?;
        let original = root.join("original");
        fs::write(&original, b"complete")?;
        assert!(backup(&c, &target, &hash, &mut locked(&original)?, 8).is_err());
        assert_eq!(fs::read(&path)?, b"other");
        drop(c);
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn source_rename_while_reading() -> Result<()> {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root)?;
        let p = root.join("demo.wowsreplay");
        fs::write(&p, b"old")?;
        let mut f = source_handle(&p)?;
        fs::rename(&p, root.join("moved.wowsreplay"))?;
        fs::write(&p, b"new")?;
        assert_eq!(digest(&mut f)?, format!("{:x}", Sha256::digest(b"old")));
        drop(f);
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn incremental_after_restart() -> Result<()> {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir)?;
        let dir = library::normal(&dir)?;
        let (src, data) = (dir.join("src"), dir.join("data"));
        fs::create_dir(&src)?;
        fs::create_dir(&data)?;
        init(&data)?;
        let c = db(&data)?;
        let s = Settings {
            source: Some(src.clone()),
            target: data.join("backups"),
            mode: Mode::All,
            groups: vec![],
            summary: true,
            full: false,
            battle_notify: false,
            popup: Default::default(),
            startup: false,
            notify: false,
        };
        let a = src.join("a.wowsreplay");
        let b = src.join("b.wowsreplay");
        fs::write(&a, "first")?;
        let monitor = Monitor::default();
        let run = || -> Result<usize> {
            let mut st = Session::default();
            inspect_copies(&c, &mut st, &monitor, 0)?;
            let scan = library::scan(&s, &data)?;
            restore_session(&c, &s, &scan, &mut st)?;
            let mut n = 0;
            for f in &scan.files {
                if !st.done.contains(&f.path) {
                    index(&c, &s, f)?;
                    n += 1;
                }
            }
            Ok(n)
        };
        assert_eq!(run()?, 1);
        let copy = destination(&s.target, &format!("{:x}", Sha256::digest(b"first")));
        let stamp0 = stamp(&copy);
        assert_eq!(run()?, 0);
        fs::write(&b, "second")?;
        assert_eq!(run()?, 1);
        assert_eq!(stamp(&copy), stamp0);
        fs::write(&b, "second-final")?;
        assert_eq!(run()?, 1);
        assert_eq!(run()?, 0);
        fs::remove_file(&copy)?;
        assert_eq!(run()?, 1);
        assert_eq!(fs::read(&copy)?, b"first");
        fs::write(&copy, b"broken!")?;
        assert!(run().is_err());
        assert_eq!(fs::read(&copy)?, b"broken!");
        fs::write(&copy, b"first")?;
        monitor.verify.store(true, SeqCst);
        assert_eq!(run()?, 0);
        assert_eq!(monitor.audit.lock().unwrap().checked, 3);
        assert_eq!(monitor.audit.lock().unwrap().failed, 0);
        fs::remove_file(a)?;
        assert_eq!(run()?, 0);
        assert_eq!(fs::read(&copy)?, b"first");
        drop(c);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn new_and_selected() -> Result<()> {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root)?;
        let root = library::normal(&root)?;
        let src = root.join("source");
        let data = root.join("data");
        fs::create_dir_all(src.join("version"))?;
        fs::create_dir(&data)?;
        init(&data)?;
        let c = db(&data)?;
        let mut s = Settings {
            source: Some(src.clone()),
            target: data.join("backups"),
            mode: Mode::New,
            groups: vec!["version".into()],
            summary: true,
            full: false,
            battle_notify: true,
            popup: Default::default(),
            startup: false,
            notify: true,
        };
        fs::write(src.join("a.wowsreplay"), b"a")?;
        let scan = library::scan(&s, &data)?;
        configure(&c, &s, &scan)?;
        index(&c, &s, &scan.files[0])?;
        fs::rename(src.join("a.wowsreplay"), src.join("version/a.wowsreplay"))?;
        fs::write(src.join("b.wowsreplay"), b"b")?;
        let scan = library::scan(&s, &data)?;
        configure(&c, &s, &scan)?;
        for f in &scan.files {
            index(&c, &s, f)?
        }
        let exists =
            |data: &[u8]| destination(&s.target, &format!("{:x}", Sha256::digest(data))).exists();
        assert!(!exists(b"a") && exists(b"b"));
        s.mode = Mode::Custom;
        fs::write(src.join("outside.wowsreplay"), b"outside")?;
        let scan = library::scan(&s, &data)?;
        configure(&c, &s, &scan)?;
        for f in &scan.files {
            index(&c, &s, f)?
        }
        assert!(exists(b"a") && !exists(b"outside"));
        drop(c);
        fs::remove_dir_all(root)?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn check_incremental(root: &Path) -> Result<()> {
    let c = db(root)?;
    let s = read_settings(root)?.unwrap();
    let monitor = Monitor::default();
    inspect_copies(&c, &mut Session::default(), &monitor, 0)?;
    let n = monitor.audit.lock().unwrap().checked;
    println!("initial verification: {n}");
    let scan = library::scan(&s, root)?;
    for f in &scan.files {
        index(&c, &s, f)?;
    }
    let mut restart = Session::default();
    let monitor = Monitor::default();
    inspect_copies(&c, &mut restart, &monitor, 0)?;
    restore_session(&c, &s, &scan, &mut restart)?;
    assert_eq!(restart.done.len(), scan.files.len());
    assert_eq!(monitor.audit.lock().unwrap().checked, 0);
    println!(
        "restart: {} source files reused, {} backup files reused",
        restart.done.len(),
        monitor.audit.lock().unwrap().reused
    );
    Ok(())
}
