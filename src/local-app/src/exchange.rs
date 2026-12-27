use crate::{Api, Shared, invalid, library};
use anyhow::{Result, ensure};
use axum::{Json, body::Bytes, extract::State};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

fn imports(root: &Path) -> Result<std::path::PathBuf> {
    let p = root.join("imports");
    fs::create_dir_all(&p)?;
    ensure!(library::normal(&p)? == p, "目录发生重定向");
    Ok(p)
}
pub async fn replay(State(a): State<Shared>, bytes: Bytes) -> Api<Json<Value>> {
    tokio::task::spawn_blocking(move || -> Result<Json<Value>> {
        replay_lite::header(&bytes)?;
        let root = imports(&a.root)?;
        let id = format!("{:x}", Sha256::digest(&bytes));
        let p = root.join(format!("{id}.wowsreplay"));
        if !p.exists() {
            let tmp = root.join(uuid::Uuid::new_v4().to_string());
            let mut f = fs::File::create_new(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(tmp, &p)?;
        }
        let mut f = crate::vault::locked(&p)?;
        ensure!(crate::vault::digest(&mut f)? == id, "同名副本内容不符");
        let mut conn = crate::db(&a.root)?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO objects VALUES(?,?,?,(unixepoch()+11644473600)*10000000)",
            rusqlite::params![id, bytes.len(), format!("{}.wowsreplay", &id[..16])],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO copies VALUES(?,?,1)",
            rusqlite::params![p.to_string_lossy(), id],
        )?;
        tx.execute("DELETE FROM trash WHERE hash=?", [&id])?;
        tx.commit()?;
        Ok(Json(json!(id)))
    })
    .await
    .map_err(invalid)?
    .map_err(invalid)
}
