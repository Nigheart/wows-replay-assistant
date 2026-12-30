//! D38：旧目录只读，完整构建新库后才在备份盘内发布。
use crate::{Settings, library, upgrade, vault};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const NAME: &str = "WBR-Library";

fn readonly(root: &Path) -> Result<Connection> {
    let p = root.join("library.sqlite");
    ensure!(
        library::normal(root)? == root && regular(&p)?,
        "旧库路径已重定向"
    );
    Ok(Connection::open_with_flags(
        p,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}
fn regular(p: &Path) -> Result<bool> {
    let m = p.symlink_metadata()?;
    Ok(m.is_file() && m.file_attributes() & 0x400 == 0)
}
fn settings(p: &Path) -> Result<Option<Settings>> {
    let c = readonly(p)?;
    let s: Option<String> = c
        .query_row("SELECT body FROM settings WHERE id=1", [], |r| r.get(0))
        .optional()?;
    Ok(s.map(|v| serde_json::from_str(&v)).transpose()?)
}
fn existing(p: &Path) -> Result<PathBuf> {
    ensure!(
        library::normal(p)? == p
            && regular(&p.join("library.json"))?
            && regular(&p.join("library.sqlite"))?,
        "独立回放库不完整，已保留原件"
    );
    let meta: serde_json::Value = serde_json::from_slice(&fs::read(p.join("library.json"))?)?;
    ensure!(
        meta["format"] == "WBR-Library" && meta["version"] == 1,
        "无法识别回放库版本"
    );
    ensure!(
        meta["directory"] == serde_json::json!(p) && settings(p)?.is_some(),
        "回放库位置已改变，请恢复原目录"
    );
    Ok(p.to_owned())
}
pub fn selected(p: &Path) -> Result<PathBuf> {
    if p.ends_with(NAME) {
        return existing(p);
    }
    if p.join(NAME).try_exists()? {
        return existing(&p.join(NAME));
    }
    let pointer = p.join("library-location.txt");
    if pointer.is_file() {
        let path = PathBuf::from(fs::read_to_string(pointer)?.trim());
        if path.ends_with(NAME) {
            return existing(&path);
        }
    }
    Ok(p.to_owned())
}
pub fn resolve() -> Result<PathBuf> {
    let root = upgrade::data_root()?;
    if env::var_os("WBR_DATA_DIR").is_some() {
        return Ok(root);
    }
    locate(&upgrade::home()?, &root)
}
fn locate(home: &Path, root: &Path) -> Result<PathBuf> {
    if root.ends_with(NAME) {
        return existing(root);
    }
    let mut candidates = upgrade::neighbors(home, root)
        .into_iter()
        .map(|(_, p)| p)
        .collect::<Vec<_>>();
    if root.join("library.sqlite").try_exists()? {
        if settings(root)?.is_none() {
            return Ok(root.to_owned());
        }
        candidates.insert(0, root.to_owned());
    } else if let Some(parent) = home.parent() {
        // 新解压的版本优先沿用已发布的独立库。
        let mut prior = Vec::new();
        for entry in fs::read_dir(parent)? {
            let p = entry?.path();
            if p == home || !p.join("library-location.txt").is_file() {
                continue;
            }
            if let Some(n) = p
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("WBR-Local-D"))
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|n| *n <= upgrade::VERSION)
            {
                prior.push((n, p));
            }
        }
        if let Some((_, p)) = prior.into_iter().max_by_key(|(n, _)| *n) {
            let lib = selected(&p)?;
            if lib.ends_with(NAME) {
                return Ok(lib);
            }
        }
    }
    let mut sources = vec![];
    let mut target = None;
    for p in candidates {
        let s = match settings(&p) {
            Ok(Some(s)) => s,
            Ok(None) => continue,
            Err(_) if p != root && target.is_some() => continue,
            Err(e) => return Err(e.context("旧回放库无法读取，已停止自动迁移")),
        };
        if target.is_none() {
            if s.mode == library::Mode::Off || s.source.is_none() {
                return Ok(p);
            }
            if !s.target.exists() && s.target == p.join("backups") {
                fs::create_dir(&s.target)?
            }
            ensure!(
                s.target.is_absolute()
                    && library::normal(&s.target)? == s.target
                    && s.target.parent().is_some(),
                "请连接原备份目录"
            );
            library::scan(&s, &p).or_else(|e| {
                if s.source.as_ref().is_some_and(|src| !src.exists()) {
                    Ok(Default::default())
                } else {
                    Err(e)
                }
            })?;
            if s.target.join(NAME).try_exists()? {
                return existing(&s.target.join(NAME));
            }
            target = Some(s.target.clone());
        }
        if target.as_ref() == Some(&s.target) {
            sources.push(p)
        }
    }
    let Some(base) = target else {
        return Ok(root.to_owned());
    };
    migrate(&base, &sources)
}

// 只复制受控的普通文件，跳过已存在的同名内容，不穿越目录链接。
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    ensure!(library::normal(from)? == from, "迁移目录发生重定向");
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&src, &dst)?
        } else {
            ensure!(regular(&src)?, "禁止复制链接");
            if dst.exists() {
                continue;
            }
            fs::copy(&src, &dst)?;
            ensure!(
                vault::digest(&mut vault::locked(&src)?)?
                    == vault::digest(&mut vault::locked(&dst)?)?,
                "迁移文件校验失败"
            );
        }
    }
    Ok(())
}

fn migrate(base: &Path, sources: &[PathBuf]) -> Result<PathBuf> {
    let final_dir = base.join(NAME);
    let id = Uuid::new_v4();
    let stage = base.join(format!(".wbr-migration-{id}"));
    fs::create_dir(&stage)?;
    let outcome = (|| -> Result<()> {
        let main = &sources[0];
        upgrade::inspect_data(main)?;
        readonly(main)?.execute(
            "VACUUM INTO ?",
            [stage.join("library.sqlite").to_string_lossy()],
        )?;
        vault::init(&stage)?;
        crate::reports::init(&stage)?;
        let c = crate::db(&stage)?;
        // 将各库同一回放只合并一次，主库的设置和标记优先，保留各库的回收站记录。
        for (i, p) in sources.iter().enumerate() {
            for dir in ["imports", "game-data", "results"] {
                ensure!(
                    !stage.starts_with(p.join(dir)),
                    "备份位置不能设在待迁移内容中"
                );
            }
            if i != 0 {
                upgrade::inspect_data(p)?;
                let path = p
                    .join("library.sqlite")
                    .to_string_lossy()
                    .replace('\\', "/")
                    .replace('%', "%25")
                    .replace('?', "%3f")
                    .replace('#', "%23");
                c.execute(
                    "ATTACH DATABASE ? AS prior",
                    [format!("file:///{path}?mode=ro")],
                )?;
                c.execute_batch(include_str!("merge.sql"))?;
                c.execute_batch("DETACH DATABASE prior")?;
            }
            for dir in ["imports", "game-data"] {
                let src = p.join(dir);
                if src.try_exists()? {
                    copy_tree(&src, &stage.join(dir))?;
                }
            }
            let prior = readonly(p)?;
            let mut query = prior
                .prepare("SELECT hash,result,updated FROM analysis WHERE result IS NOT NULL")?;
            for row in query.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })? {
                let (hash, result, time) = row?;
                Uuid::parse_str(&result)?;
                let src = p.join("results").join(&result);
                let dst = stage.join("results").join(&result);
                if dst.exists() {
                    continue;
                }
                if !src.join("manifest.json").is_file()
                    || !src.join("chunks/dataset.json").is_file()
                {
                    c.execute(
                        "UPDATE analysis SET result=NULL,status='结果缺失' WHERE result=?",
                        [result],
                    )?;
                    continue;
                }
                copy_tree(&src, &dst)?;
                c.execute("INSERT INTO analysis VALUES(?1,'已完成',?2,?3) ON CONFLICT(hash) DO UPDATE SET status='已完成',result=?2,updated=?3 WHERE analysis.result IS NULL",params![hash,result,time])?;
            }
            if p.join("imports").is_dir() {
                for e in fs::read_dir(p.join("imports"))? {
                    let old = e?.path();
                    let new = final_dir.join("imports").join(old.file_name().unwrap());
                    c.execute(
                        "UPDATE OR IGNORE copies SET path=? WHERE path=?",
                        params![new.to_string_lossy(), old.to_string_lossy()],
                    )?;
                }
            }
        }
        restore_unlisted(&c, base)?;
        drop(c);
        upgrade::inspect_data(&stage)?;
        fs::write(
            stage.join("library.json"),
            serde_json::to_vec_pretty(
                &serde_json::json!({"format":NAME,"directory":final_dir,"version":1,"id":id.to_string(),"sources":sources.len()}),
            )?,
        )?;
        ensure!(!final_dir.try_exists()?, "目标库已存在");
        fs::rename(&stage, &final_dir)?;
        Ok(())
    })();
    if outcome.is_err()
        && stage.parent() == Some(base)
        && library::normal(&stage).as_ref().ok() == Some(&stage)
    {
        let _ = fs::remove_dir_all(&stage);
    }
    outcome.context("建立独立回放库失败，原数据库与备份均已保留")?;
    existing(&final_dir)
}

fn restore_unlisted(c: &Connection, base: &Path) -> Result<()> {
    let dir = base.join("WBR-Backups");
    if !dir.try_exists()? {
        return Ok(());
    }
    ensure!(library::normal(&dir)? == dir, "备份目录已重定向");
    let tx = c.unchecked_transaction()?;
    for shard in fs::read_dir(&dir)? {
        let shard = shard?.path();
        if !shard.is_dir() {
            continue;
        }
        ensure!(library::normal(&shard)? == shard, "备份子目录已重定向");
        for item in fs::read_dir(shard)? {
            let p = item?.path();
            let Some(h) = p.file_stem().and_then(|v| v.to_str()) else {
                continue;
            };
            if h.len() != 64
                || !h.bytes().all(|v| v.is_ascii_hexdigit())
                || p != vault::destination(base, h)
                || !regular(&p)?
            {
                continue;
            }
            let file = p.to_string_lossy();
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM copies WHERE path=? AND hash=?)",
                params![file, h],
                |r| r.get::<_, bool>(0),
            )? {
                continue;
            }
            let m = p.metadata()?;
            let valid = vault::digest(&mut vault::locked(&p)?)? == h;
            tx.execute(
                "INSERT OR IGNORE INTO objects VALUES(?,?,?,?)",
                params![
                    h,
                    m.len(),
                    format!("{}.wowsreplay", &h[..16]),
                    m.last_write_time()
                ],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO copies VALUES(?,?,?)",
                params![file, h, valid],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[test]
#[ignore = "由 src/validation/library-upgrade.py 在隔离目录调用"]
fn real_library_upgrade() -> Result<()> {
    let tmp = PathBuf::from(env::var("WBR_LIBRARY_TEST")?);
    ensure!(
        tmp.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("wbr-test-"),
        "需要隔离目录"
    );
    let home = tmp.join("WBR-Local-D38");
    fs::create_dir(&home)?;
    let dest = locate(&home, &home.join("data"))?;
    assert_eq!(dest, tmp.join("repBackup/WBR-Library"));
    let m = serde_json::from_slice::<serde_json::Value>(&fs::read(dest.join("library.json"))?)?;
    assert_eq!(m["sources"], 4);
    assert_eq!(selected(&tmp.join("repBackup"))?, dest);
    let old = tmp.join("WBR-Local-D37");
    assert_eq!(locate(&old, &old.join("data"))?, dest);
    vault::check_incremental(&dest)?;
    Ok(())
}

#[test]
fn slot_upgrade_and_reopen() -> Result<()> {
    use std::process::Command;
    if let Some(path) = env::var_os("WBR_SLOT_TEST") {
        let expected = PathBuf::from(path);
        let resolved = resolve()?;
        assert_eq!(expected, resolved);
        upgrade::ready(&resolved)?;
        let c = readonly(&resolved)?;
        let note: String = c.query_row("SELECT note FROM marks", [], |r| r.get(0))?;
        assert_eq!(note, "保留");
        assert!(c.query_row("SELECT EXISTS(SELECT 1 FROM trash)", [], |r| {
            r.get::<_, bool>(0)
        })?);
        return Ok(());
    }
    let tmp = env::temp_dir().join(Uuid::new_v4().to_string());
    fs::create_dir(&tmp)?;
    let tmp = library::normal(&tmp)?;
    let home = tmp.join("WBR-Local-D37");
    let old = home.join("data");
    let slot = home.join(".wbr-versions").join(Uuid::new_v4().to_string());
    let base = tmp.join("独立备份");
    let src = tmp.join("replays");
    for d in [&slot, &base, &src, &old] {
        fs::create_dir_all(d)?
    }
    vault::init(&old)?;
    crate::reports::init(&old)?;
    let s = serde_json::json!({"source":src,"target":base,"mode":"all","groups":[],"summary":true,"full":false,"startup":false,"notify":false});
    let c = crate::db(&old)?;
    c.execute("INSERT INTO settings VALUES(1,?)", [s.to_string()])?;
    c.execute_batch(
        "INSERT INTO marks VALUES('abc',1,'保留','标签');INSERT INTO trash VALUES('abc');",
    )?;
    drop(c);
    let original = fs::read(old.join("library.sqlite"))?;
    let exe = slot.join("wbr-local.exe");
    fs::copy(env::current_exe()?, &exe)?;
    fs::write(home.join("restart.pending"), "1")?;
    for trial in [true, false] {
        let mut cmd = Command::new(&exe);
        cmd.env_remove("WBR_DATA_DIR")
            .env_remove("WBR_TRIAL_DATA")
            .env_remove("WBR_TRIAL")
            .env("WBR_SLOT_TEST", base.join(NAME))
            .args(["--exact", "portable::slot_upgrade_and_reopen"]);
        if trial {
            cmd.env("WBR_TRIAL", upgrade::VERSION.to_string());
        }
        ensure!(cmd.status()?.success(), "升级子进程失败");
        assert!(!home.join("restart.pending").exists());
        assert_eq!(upgrade::inspect_data(&base.join(NAME))?, 0);
        assert_eq!(fs::read(old.join("library.sqlite"))?, original);
    }
    fs::remove_dir_all(tmp)?;
    Ok(())
}
