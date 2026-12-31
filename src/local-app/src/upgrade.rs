//! 程序更新。原启动入口、已安装版本和用户数据分开保存。
mod mirror;
use crate::{Api, Shared, desktop, invalid, library};
use anyhow::{Context, Result, bail, ensure};
use axum::{Json, extract::State};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::Duration,
};
use uuid::Uuid;

include!(concat!(env!("OUT_DIR"), "/version.rs"));
const SLOTS: &str = ".wbr-versions";
const DATA: &str = "data-location.txt";
const ACTIVE: &str = "active-version.txt";
static BUSY: AtomicBool = AtomicBool::new(false);
static STATE: LazyLock<Mutex<Value>> = LazyLock::new(|| Mutex::new(json!({})));
struct Selection {
    ticket: String,
    path: PathBuf,
    kind: String,
    info: Value,
}
static PICK: Mutex<Option<Selection>> = Mutex::new(None);
static NEXT: Mutex<Option<Next>> = Mutex::new(None);
enum Next {
    Program(Uuid, u64),
    Library(PathBuf),
}

pub fn home() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("找不到应用目录")?;
    if let Some(slots) = dir.parent()
        && slots.ends_with(SLOTS)
        && Uuid::parse_str(&dir.file_name().unwrap().to_string_lossy()).is_ok()
    {
        return Ok(slots.parent().context("无启动目录")?.into());
    }
    Ok(dir.into())
}
fn slot(id: Uuid) -> Result<PathBuf> {
    Ok(home()?.join(SLOTS).join(id.to_string()))
}
fn write_pointer(name: &str, value: &str) -> Result<()> {
    let dir = home()?;
    let temp = dir.join(format!("{}.tmp", Uuid::new_v4()));
    fs::write(&temp, value)?;
    fs::rename(temp, dir.join(name))?;
    Ok(())
}
fn trial() -> bool {
    env::var_os("WBR_TRIAL").is_some()
}
fn command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_remove("WBR_TRIAL").env_remove("WBR_TRIAL_DATA");
    if env::args_os().any(|v| v == "--silent") {
        cmd.arg("--silent");
    }
    cmd
}
pub fn launch(run: fn() -> Result<()>) -> Result<()> {
    let exe = env::current_exe()?;
    let dir = home()?;
    if !trial() && exe.parent() == Some(dir.as_path()) && dir.join(ACTIVE).exists() {
        let id = Uuid::parse_str(fs::read_to_string(dir.join(ACTIVE))?.trim())?;
        let target = slot(id)?.join("wbr-local.exe");
        if command(&target).spawn().is_ok() {
            return Ok(());
        }
        fs::write(
            dir.join("update-error.txt"),
            "新版本无法启动，已使用原始版本。",
        )?;
    }
    if trial() {
        ensure!(
            env::var("WBR_TRIAL")? == VERSION.to_string(),
            "更新包版本不符"
        )
    }
    run()?;
    let Some(next) = NEXT.lock().unwrap().take() else {
        return Ok(());
    };
    // 此时数据库、目录锁和会话锁已全部释放。新进程在托盘就绪后切换入口。
    let mut cmd = match next {
        Next::Program(id, version) => {
            let mut c = command(&slot(id)?.join("wbr-local.exe"));
            c.env("WBR_TRIAL", version.to_string());
            c
        }
        Next::Library(path) => {
            let mut c = command(&exe);
            c.env("WBR_TRIAL", VERSION.to_string())
                .env("WBR_TRIAL_DATA", path);
            c
        }
    };
    supervise(&dir, &mut cmd, &mut command(&exe))
}
fn supervise(dir: &Path, cmd: &mut Command, previous: &mut Command) -> Result<()> {
    if let Ok(mut child) = cmd.spawn() {
        for _ in 0..200 {
            if !dir.join("restart.pending").exists() {
                return Ok(());
            }
            if child.try_wait()?.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if child.try_wait()?.is_none() {
            return Ok(());
        }
    }
    if !dir.join("restart.pending").exists() {
        return Ok(());
    }
    let _ = fs::remove_file(dir.join("restart.pending"));
    let _ = fs::write(
        dir.join("update-error.txt"),
        "切换失败，已重新启动原版本和原回放库。",
    );
    previous.spawn()?;
    Ok(())
}
pub fn ready(root: &Path) -> Result<()> {
    if trial() {
        ensure!(home()?.join("restart.pending").is_file(), "未发起更新");
    }
    if env::var_os("WBR_DATA_DIR").is_none()
        && (root.ends_with("WBR-Library") || env::var_os("WBR_TRIAL_DATA").is_some())
    {
        let path = root.to_str().context("数据路径无效")?;
        if fs::read_to_string(home()?.join("library-location.txt"))
            .ok()
            .as_deref()
            != Some(path)
        {
            write_pointer("library-location.txt", path)?;
        }
    }
    if !trial() {
        return Ok(());
    }
    let dir = home()?;
    if env::var_os("WBR_TRIAL_DATA").is_none() {
        let id = env::current_exe()?
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        Uuid::parse_str(&id)?;
        write_pointer(ACTIVE, &id)?;
    }
    let _ = fs::remove_file(dir.join("restart.pending"));
    let _ = fs::remove_file(dir.join("update-error.txt"));
    Ok(())
}
pub fn data_root() -> Result<PathBuf> {
    if let Some(v) = env::var_os("WBR_DATA_DIR") {
        return Ok(v.into());
    }
    let dir = home()?;
    let selected = if trial() && env::var_os("WBR_TRIAL_DATA").is_some() {
        PathBuf::from(env::var_os("WBR_TRIAL_DATA").unwrap())
    } else if dir.join("library-location.txt").try_exists()? {
        PathBuf::from(fs::read_to_string(dir.join("library-location.txt"))?.trim())
    } else if dir.join(DATA).try_exists()? {
        PathBuf::from(fs::read_to_string(dir.join(DATA))?.trim())
    } else {
        return Ok(dir.join("data"));
    };
    ensure!(
        selected.is_absolute() && selected.join("library.sqlite").is_file(),
        "原回放库不可用。请连接磁盘或检查 data-location.txt"
    );
    library::normal(&selected)
}
pub(crate) fn neighbors(dir: &Path, current: &Path) -> Vec<(u64, PathBuf)> {
    let Some(parent) = dir.parent() else {
        return vec![];
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return vec![];
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|n| n.strip_prefix("WBR-Local-D"))
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        let path = entry.path().join("data");
        if id < VERSION
            && path != current
            && library::normal(&path).is_ok_and(|p| p == path)
            && fs::symlink_metadata(path.join("library.sqlite")).is_ok_and(|m| m.is_file())
        {
            out.push((id, path))
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.0));
    out
}
pub(crate) fn inspect_data(p: &Path) -> Result<u64> {
    let db =
        Connection::open_with_flags(p.join("library.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context("请选择含 library.sqlite 的 data 目录")?;
    ensure!(
        db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "回放库检查失败"
    );
    let mut stmt = db.prepare("SELECT body FROM settings LIMIT 1")?;
    for value in stmt.query_map([], |r| r.get::<_, String>(0))? {
        serde_json::from_str::<crate::Settings>(&value?)?;
    }
    db.query_row("SELECT count(hash) FROM objects", [], |r| r.get(0))
        .context("不是本应用的回放库")
}
fn repository() -> Result<String> {
    let file = home()?.join("update-repository.txt");
    let value = if file.try_exists()? {
        fs::read_to_string(file)?
    } else {
        option_env!("WBR_RELEASE_REPO")
            .unwrap_or("Nigheart/wows-replay-assistant")
            .into()
    };
    let repo = value.trim();
    ensure!(
        !repo.is_empty(),
        "未配置在线发布源。可直接选择可信的 ZIP 更新包。"
    );
    ensure!(
        repo.split('/').count() == 2
            && repo.split('/').all(|s| !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|x| x.is_ascii_alphanumeric() || b"_-.".contains(&x))),
        "发布源格式应为 所有者/仓库名"
    );
    Ok(repo.into())
}
// Windows curl 不会自动读取用户在“设置”中指定的手动代理。
// 每次请求重新读取，只影响本次子进程，不记录代理地址或账号。
fn proxy_for(server: &str, bypass: &str, host: &str) -> Option<String> {
    let host = desktop::wide(host);
    for rule in bypass.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let rule = rule.strip_suffix(":443").unwrap_or(rule);
        if unsafe {
            windows_sys::Win32::UI::Shell::PathMatchSpecW(
                host.as_ptr(),
                desktop::wide(rule).as_ptr(),
            )
        } != 0
        {
            return Some(String::new());
        }
    }
    let address = if server.contains('=') {
        server
            .split(';')
            .filter_map(|s| s.split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("https"))?
            .1
    } else {
        server
    }
    .trim();
    (!address.is_empty()).then(|| address.to_owned())
}

fn system_proxy(url: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::*;
    let host = url.strip_prefix("https://")?.split('/').next()?;
    let key = desktop::wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let read = |name: &str, kind: u32, ptr: *mut std::ffi::c_void, mut size: u32| {
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                desktop::wide(name).as_ptr(),
                kind,
                std::ptr::null_mut(),
                ptr,
                &mut size,
            )
        };
        code == 0
    };
    let mut enabled = 0u32;
    if !read(
        "ProxyEnable",
        RRF_RT_REG_DWORD,
        (&raw mut enabled).cast(),
        4,
    ) || enabled == 0
    {
        return None;
    }
    let string = |name| {
        let mut buf = [0u16; 4096];
        read(
            name,
            RRF_RT_REG_SZ,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
        )
        .then(|| String::from_utf16_lossy(buf.split(|&c| c == 0).next().unwrap()))
    };
    proxy_for(
        &string("ProxyServer")?,
        &string("ProxyOverride").unwrap_or_default(),
        host,
    )
}

fn request_error(code: Option<i32>, status: &str) -> String {
    let mut fields = status.split('|');
    let http = fields.next().unwrap_or("");
    let remaining = fields.next().unwrap_or("");
    let reset = fields.next().and_then(|s| s.trim().parse::<u64>().ok());
    let retry = fields.next().and_then(|s| s.trim().parse::<u64>().ok());
    if http == "429" || (http == "403" && (remaining == "0" || retry.is_some())) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let delay = retry.or_else(|| reset.and_then(|n| n.checked_sub(now)));
        return match delay {
            Some(seconds @ 1..=86400) => format!(
                "GitHub 请求已达上限，请约 {} 分钟后重试",
                seconds.div_ceil(60)
            ),
            _ => "GitHub 请求已达上限，请稍后重试".into(),
        };
    }
    match (code, http) {
        (Some(28), _) => "连接 GitHub 超时，请检查网络或系统代理后重试",
        (Some(5..=7), _) => "无法连接 GitHub，请检查网络或系统代理",
        (Some(35 | 60), _) => "GitHub 安全连接失败，请检查系统时间和证书",
        (Some(63), _) => "下载内容超出大小限制",
        (_, "403") => "GitHub 拒绝访问（403），请稍后重试",
        (_, "404") => "未找到发布仓库或安装包（404），请检查发布源",
        (_, "407") => "代理要求身份验证，请检查系统代理",
        (_, h) if h.len() == 3 && h != "000" => {
            return format!("GitHub 请求失败（HTTP {h}），请稍后重试");
        }
        _ => "GitHub 连接中断，请稍后重试",
    }
    .into()
}

#[cfg(test)]
fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    transfer(url, limit, url.ends_with(".zip"), false, &mut bytes)?;
    Ok(bytes)
}
fn transfer(url: &str, limit: u64, package: bool, fast: bool, bytes: &mut Vec<u8>) -> Result<()> {
    use std::io::Read;
    use std::process::Stdio;
    let mirror = url.starts_with(mirror::ROOT);
    let local = cfg!(test) && url.starts_with("http://127.0.0.1:");
    ensure!(
        mirror || local || url.starts_with("https://"),
        "更新地址无效"
    );
    let offset = bytes.len();
    let start = std::time::Instant::now();
    ensure!(
        env::var_os("WBR_OFFLINE").is_none(),
        "离线模式已关闭联网检查"
    );
    let mut cmd = Command::new(
        PathBuf::from(env::var_os("SystemRoot").context("缺少系统目录")?).join("System32/curl.exe"),
    );
    cmd.creation_flags(0x08000000).arg("-q");
    if mirror || local {
        cmd.args(["--noproxy", "*", "--proto", "=http"]);
    } else {
        cmd.args(["-L", "--proto", "=https", "--proto-redir", "=https"]);
        if let Some(proxy) = system_proxy(url) {
            if proxy.is_empty() {
                cmd.args(["--noproxy", "*"]);
            } else {
                cmd.env("HTTPS_PROXY", proxy);
            }
        }
    }
    if offset > 0 {
        cmd.arg("--continue-at").arg(offset.to_string());
    }
    let timeout = if package {
        "1800"
    } else if fast {
        "5"
    } else {
        "35"
    };
    let slow = package && fast;
    let mut child=cmd.args([
        "-fs","--connect-timeout",if fast{"5"}else{"15"},"--max-time",timeout,
        "--speed-limit",if slow{"204800"}else{"1"},"--speed-time",if slow{"15"}else{"75"},
        "--max-filesize",&limit.to_string(),"-A","WBR-Local",
        "-w","%{stderr}\n%{http_code}|%header{x-ratelimit-remaining}|%header{x-ratelimit-reset}|%header{retry-after}",url,
    ]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("无法启动 Windows 网络请求组件")?;
    let mut stream = child.stdout.take().unwrap();
    let mut buf = [0u8; 32768];
    let mut last = std::time::Instant::now();
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) if bytes.len() + n <= limit as usize => n,
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result.context("读取更新内容失败")?;
                bail!("下载内容超出大小限制");
            }
        };
        bytes.extend_from_slice(&buf[..n]);
        if package && last.elapsed() >= Duration::from_millis(500) {
            let mb = |n: u64| n as f64 / 1048576.0;
            let speed = (bytes.len() - offset) as f64 / start.elapsed().as_secs_f64();
            let eta = ((limit - bytes.len() as u64) as f64 / speed).ceil() as u64;
            let msg = format!(
                "正在下载  {:.1} / {:.1} MB　{:.0} KB/s　预计 {}分{}秒",
                mb(bytes.len() as u64),
                mb(limit),
                speed / 1024.,
                eta / 60,
                eta % 60
            );
            set(json!({"message":msg,"percent":bytes.len() as u64*100/limit}));
            last = std::time::Instant::now();
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        if mirror {
            bail!("备用服务器连接或传输失败")
        }
        let info = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{}",
            request_error(output.status.code(), info.lines().last().unwrap_or(""))
        );
    }
    Ok(())
}
fn release(repo: &str, doc: &Value) -> Result<Value> {
    release_for(repo, doc, VERSION)
}
fn release_for(repo: &str, doc: &Value, current: u64) -> Result<Value> {
    let tag = doc["tag_name"].as_str().context("缺少版本标签")?;
    let legacy = tag
        .strip_prefix('D')
        .and_then(|n| n.parse::<u64>().ok())
        .filter(|n| tag == format!("D{n}"));
    let public = tag.strip_prefix('v').is_some_and(|n| {
        n.len() < 64
            && n.starts_with(|c: char| c.is_ascii_digit())
            && n.bytes()
                .all(|c| c.is_ascii_digit() || b".-beta".contains(&c))
    });
    ensure!(legacy.is_some() || public, "无效版本标签");
    let v = match legacy {
        Some(n) => n,
        None => doc["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                a["name"]
                    .as_str()?
                    .strip_prefix("WBR-Local-D")?
                    .strip_suffix(".zip")?
                    .parse::<u64>()
                    .ok()
            })
            .max()
            .context("当前发布仅提供源码")?,
    };
    if v <= current {
        return Ok(json!({"published":v}));
    }
    let file = format!("WBR-Local-D{v}.zip");
    let asset = doc["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"] == file))
        .context("新版未提供 Windows 体验包")?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|h| h.strip_prefix("sha256:"))
        .context("缺少下载校验值")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "校验值错误"
    );
    let size = asset["size"].as_u64().context("缺少文件大小")?;
    ensure!((1..=268435456).contains(&size), "超出更新大小限制");
    Ok(
        json!({"tag":tag,"version":v,"size":size,"notes":doc["body"].as_str().unwrap_or("").chars().take(1500).collect::<String>(),"repo":repo,"digest":digest,"message":format!("有新版本 {tag}")}),
    )
}
fn set(value: Value) {
    *STATE.lock().unwrap() = value;
}
fn work(f: impl FnOnce() -> Result<Value> + Send + 'static) {
    thread::spawn(move || {
        let result = f();
        set(result.unwrap_or_else(|e| json!({"message":e.to_string(),"failed":true})));
        BUSY.store(false, SeqCst);
    });
}
pub fn check() {
    start_check(false);
}

fn start_check(manual: bool) {
    if BUSY.swap(true, SeqCst) {
        return;
    }
    set(json!({"checking":true,"message":"正在检查程序版本…"}));
    work(move || {
        if !manual && let Ok(msg) = fs::read_to_string(home()?.join("update-error.txt")) {
            return Ok(json!({"failed":true,"message":msg}));
        }
        if env::var_os("WBR_OFFLINE").is_some() {
            return Ok(json!({}));
        }
        let repo = repository()?;
        mirror::lookup(
            &repo,
            &format!("https://api.github.com/repos/{repo}/releases?per_page=20"),
        )
        .map_err(|_| {
            anyhow::anyhow!(if manual {
                "检查更新失败，请稍后重试"
            } else {
                "自动更新失败"
            })
        })
    })
}

fn available(repo: &str, bytes: &[u8]) -> Result<Value> {
    let entries: Vec<Value> =
        serde_json::from_slice(bytes).context("GitHub 返回的版本列表无法读取")?;
    let mut latest = 0;
    let mut best = None;
    for doc in entries.iter().filter(|v| v["draft"] == false) {
        if let Ok(candidate) = release(repo, doc) {
            latest = latest.max(candidate["published"].as_u64().unwrap_or_default());
            if candidate["version"].as_u64()
                > best.as_ref().and_then(|b: &Value| b["version"].as_u64())
            {
                best = Some(candidate);
            }
        }
    }
    ensure!(
        best.is_some() || latest > 0,
        "发布源暂无可用的 Windows 安装包"
    );
    Ok(best.unwrap_or_else(|| {
        let message = match latest {
            VERSION => format!("已是最新公开版 D{VERSION}"),
            v => format!("最新公开版为 D{v}，当前 D{VERSION} 已领先公开版"),
        };
        json!({"message":message})
    }))
}
fn allowed(s: &str) -> bool {
    matches!(
        s,
        "wbr-local.exe"
            | "wbr-core-cli.exe"
            | "使用说明.txt"
            | "licenses/replay-lite.txt"
            | "licenses/wows-toolkit.txt"
    ) || s
        .strip_prefix("constants/")
        .and_then(|n| n.strip_suffix(".json"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|x| x.is_ascii_digit()))
}
fn manifest(src: &Path) -> Result<Value> {
    let path = src.join("release.json");
    ensure!(
        fs::metadata(&path).is_ok_and(|m| m.len() < 1048576),
        "请选择包含 release.json 的新版解压目录"
    );
    let m: Value = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        m["version"].as_u64().is_some_and(|v| v > VERSION),
        "只能安装比当前版本更新的程序"
    );
    let files = m["files"].as_object().context("缺少程序清单")?;
    ensure!(
        files.len() < 512
            && files.contains_key("wbr-local.exe")
            && files.contains_key("wbr-core-cli.exe")
            && files.keys().all(|k| allowed(k)),
        "程序包内容不符合要求"
    );
    Ok(m)
}
fn stage(src: &Path, m: &Value) -> Result<Uuid> {
    ensure!(manifest(src)? == *m, "程序清单已变化，请重新选择");
    let id = Uuid::new_v4();
    let dest = slot(id)?;
    fs::create_dir_all(dest.parent().unwrap())?;
    ensure!(
        library::normal(dest.parent().unwrap())? == dest.parent().unwrap(),
        "程序目录不可重定向"
    );
    copy_release(src, m, &dest)?;
    Ok(id)
}
fn copy_release(src: &Path, m: &Value, dest: &Path) -> Result<()> {
    fs::create_dir(dest)?;
    let mut total = 0;
    for (name, hash) in m["files"].as_object().unwrap() {
        let file = src.join(name);
        total += fs::metadata(&file)?.len();
        ensure!(total <= 536870912, "更新文件过大");
        let bytes = fs::read(file)?;
        ensure!(
            hash == &format!("{:x}", Sha256::digest(&bytes)),
            "程序文件校验失败，原版本未更改"
        );
        let out = dest.join(name);
        fs::create_dir_all(out.parent().unwrap())?;
        fs::write(out, bytes)?;
    }
    fs::write(dest.join("release.json"), serde_json::to_vec(m)?)?;
    Ok(())
}
fn download(r: &Value) -> Result<Uuid> {
    let repo = repository()?;
    ensure!(r["repo"] == repo, "发布源已变化，请重新检查");
    let v = r["version"].as_u64().context("无可用更新")?;
    let tag = r["tag"].as_str().context("缺少发布标签")?;
    ensure!(
        !tag.is_empty()
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            && !tag.contains(".."),
        "无效发布标签"
    );
    let bytes = mirror::package(
        r,
        &format!("https://github.com/{repo}/releases/download/{tag}/WBR-Local-D{v}.zip"),
    )?;
    install_zip(bytes, v)
}
fn local_zip(path: &Path) -> Result<(Vec<u8>, Value)> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("无法读取更新包名称")?;
    let version = name
        .strip_prefix("WBR-Local-D")
        .and_then(|v| v.strip_suffix(".zip"))
        .and_then(|v| v.parse::<u64>().ok())
        .context("请选择原名为 WBR-Local-D版本号.zip 的更新包")?;
    ensure!(
        version > VERSION,
        "当前已是 D{VERSION}，请选择更高版本的更新包"
    );
    ensure!(fs::metadata(path)?.len() <= 268435456, "更新包过大");
    let bytes = fs::read(path)?;
    let info = json!({"version":version,"size":bytes.len(),"digest":format!("{:x}",Sha256::digest(&bytes))});
    Ok((bytes, info))
}
fn install_zip(bytes: Vec<u8>, v: u64) -> Result<Uuid> {
    set(json!({"message":"正在解压并校验程序文件…"}));
    let dir = home()?.join(format!(".download-{}", Uuid::new_v4()));
    fs::create_dir(&dir)?;
    let result = (|| -> Result<Uuid> {
        let zip = dir.join("package.zip");
        fs::write(&zip, bytes)?;
        let ps = PathBuf::from(env::var_os("SystemRoot").context("缺少系统目录")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let status = Command::new(ps)
            .creation_flags(0x08000000)
            .env("WBR_STAGE", &dir)
            .env("WBR_ZIP", &zip)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("unpack.ps1"),
            ])
            .status()?;
        ensure!(status.success(), "无法解压更新包");
        let m = manifest(&dir)?;
        ensure!(m["version"] == v, "发布版本与文件清单不符");
        stage(&dir, &m)
    })();
    let _ = fs::remove_dir_all(dir);
    result
}

pub(crate) fn check_switch(app: &Shared) -> Result<()> {
    ensure!(NEXT.lock().unwrap().is_none(), "即将重启");
    ensure!(
        !BUSY.load(SeqCst) || STATE.lock().unwrap()["checking"] == true,
        "正在更新，请稍后保存"
    );
    ensure!(
        !app.packs.running.load(SeqCst),
        "请先等待游戏数据任务结束或取消下载"
    );
    ensure!(
        !crate::db(&app.root)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM analysis WHERE status LIKE '解析中%')",
            [],
            |r| r.get::<_, bool>(0)
        )?,
        "请等待当前解析完成"
    );
    Ok(())
}
pub(crate) fn open_library(app: &Shared, p: PathBuf) -> Result<()> {
    check_switch(app)?;
    restart(app, Next::Library(p))?;
    Ok(())
}
fn restart(app: &Shared, next: Next) -> Result<Value> {
    let mut pending = NEXT.lock().unwrap();
    ensure!(pending.is_none(), "即将重启");
    fs::write(home()?.join("restart.pending"), b"1")?;
    *pending = Some(next);
    let root = app.root.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1200));
        if desktop::request_exit(&root).is_err() {
            set(json!({"message":"请从托盘退出以完成切换"}));
        }
    });
    Ok(json!({"restarting":true,"message":"正在重启。请在新页面继续使用，当前页可关闭。"}))
}
fn action(app: &Shared, body: &Value) -> Result<Value> {
    let op = body["action"].as_str().unwrap_or("");
    match op {
        "status" => {}
        "check" => start_check(true),
        "libraries" => {
            if env::var_os("WBR_DATA_DIR").is_some() {
                return Ok(json!([]));
            }
            let mut items = vec![];
            for (build, path) in neighbors(&home()?, &app.root).into_iter().take(8) {
                if let Ok(count) = inspect_data(&path)
                    && count > 0
                {
                    items.push(json!({"version":build,"count":count,"path":path}));
                }
            }
            return Ok(json!(items));
        }
        "data" | "local" | "zip" | "previous" => {
            let _guard = app.picker.try_lock().context("已打开选择窗口")?;
            let path = match op {
                "previous" => {
                    neighbors(&home()?, &app.root)
                        .into_iter()
                        .find(|(v, p)| body["version"] == *v && body["path"] == json!(p))
                        .context("未找到所选回放库，请重新选择")?
                        .1
                }
                "zip" => {
                    let Some(p) = desktop::select_zip()? else {
                        return Ok(Value::Null);
                    };
                    p
                }
                _ => {
                    let title = if op == "data" {
                        "选择已有回放库"
                    } else {
                        "选择新版程序文件夹"
                    };
                    let Some(p) = desktop::select_dir(title)? else {
                        return Ok(Value::Null);
                    };
                    let mut p = library::normal(&p)?;
                    if op == "data" {
                        p = crate::portable::selected(&p)?;
                    }
                    if op == "data"
                        && !p.join("library.sqlite").is_file()
                        && p.join("data/library.sqlite").is_file()
                    {
                        p = library::normal(&p.join("data"))?;
                    }
                    p
                }
            };
            let info = match op {
                "zip" => local_zip(&path)?.1,
                "local" => manifest(&path)?,
                _ => {
                    ensure!(
                        env::var_os("WBR_DATA_DIR").is_none(),
                        "已指定环境变量，无法切换"
                    );
                    ensure!(path != app.root, "当前正在使用此回放库");
                    json!({"count":inspect_data(&path)?})
                }
            };
            let ticket = Uuid::new_v4().to_string();
            let response = json!({"path":path,"ticket":ticket,"count":info["count"],"version":info["version"],"size":info["size"]});
            *PICK.lock().unwrap() = Some(Selection {
                ticket,
                path,
                kind: op.into(),
                info,
            });
            return Ok(response);
        }
        "apply" | "download" => {
            ensure!(NEXT.lock().unwrap().is_none(), "即将重启");
            ensure!(
                !app.packs.running.load(SeqCst),
                "请先等待游戏数据任务结束或取消下载"
            );
            ensure!(
                !crate::db(&app.root)?.query_row(
                    "SELECT EXISTS(SELECT 1 FROM analysis WHERE status LIKE '解析中%')",
                    [],
                    |r| r.get::<_, bool>(0)
                )?,
                "请等待当前解析完成"
            );
            let current = STATE.lock().unwrap().clone();
            let pick = if op == "apply" {
                let mut selection = PICK.lock().unwrap();
                ensure!(
                    selection
                        .as_ref()
                        .is_some_and(|s| body["ticket"] == s.ticket),
                    "选择已失效，请重新选择"
                );
                selection.take()
            } else {
                ensure!(
                    current["version"].is_u64()
                        && current["version"] == body["version"]
                        && current["digest"] == body["digest"],
                    "请重新检查更新"
                );
                None
            };
            ensure!(!BUSY.swap(true, SeqCst), "正在处理版本任务");
            set(json!({"message":if pick.is_some(){"正在校验所选内容…"}else{"正在下载程序更新…"}}));
            let app = app.clone();
            work(move || {
                let next = match pick {
                    Some(Selection {
                        path, kind, info, ..
                    }) => match kind.as_str() {
                        "data" | "previous" => {
                            inspect_data(&path)?;
                            Next::Library(path)
                        }
                        "zip" => {
                            let (bytes, current) = local_zip(&path)?;
                            ensure!(current == info, "确认后更新包已更改，请重新选择");
                            let v = current["version"].as_u64().unwrap();
                            Next::Program(install_zip(bytes, v)?, v)
                        }
                        _ => Next::Program(stage(&path, &info)?, info["version"].as_u64().unwrap()),
                    },
                    None => {
                        Next::Program(download(&current)?, current["version"].as_u64().unwrap())
                    }
                };
                restart(&app, next)
            });
        }
        _ => bail!("未知程序操作"),
    }
    let mut value = STATE.lock().unwrap().clone();
    value["busy"] = json!(BUSY.load(SeqCst));
    value["current"] = json!(VERSION);
    value["gameBusy"] = json!(app.packs.running.load(SeqCst));
    value["custom"] = json!(env::var_os("WBR_DATA_DIR").is_some());
    value["offline"] = json!(env::var_os("WBR_OFFLINE").is_some());
    Ok(value)
}
pub async fn api(State(app): State<Shared>, Json(body): Json<Value>) -> Api<Json<Value>> {
    tokio::task::spawn_blocking(move || action(&app, &body))
        .await
        .map_err(invalid)?
        .map(Json)
        .map_err(invalid)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn early_exit_restarts_previous() -> Result<()> {
        match env::var("WBR_TEST_PHASE").as_deref() {
            Ok("failed") => std::process::exit(1),
            Ok("previous") => {
                fs::write("recovered.txt", "ok")?;
                return Ok(());
            }
            _ => {}
        }
        let tmp = env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&tmp)?;
        fs::write(tmp.join("restart.pending"), "1")?;
        let child = || -> Result<Command> {
            let mut cmd = Command::new(env::current_exe()?);
            cmd.current_dir(&tmp)
                .args(["--exact", "upgrade::tests::early_exit_restarts_previous"]);
            Ok(cmd)
        };
        let mut fail = child()?;
        fail.env("WBR_TEST_PHASE", "failed");
        let mut original = child()?;
        original.env("WBR_TEST_PHASE", "previous");
        supervise(&tmp, &mut fail, &mut original)?;
        for _ in 0..50 {
            if tmp.join("recovered.txt").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(tmp.join("recovered.txt").exists());
        assert!(tmp.join("update-error.txt").exists());
        assert!(!tmp.join("restart.pending").exists());
        thread::sleep(Duration::from_millis(100));
        fs::remove_dir_all(tmp)?;
        Ok(())
    }
    #[test]
    fn previous_and_zip() -> Result<()> {
        let dir = env::temp_dir().join(Uuid::new_v4().to_string());
        let old = dir.join("WBR-Local-D20/data");
        fs::create_dir_all(&old)?;
        let old = library::normal(&old)?;
        let dir = old.parent().unwrap().parent().unwrap();
        fs::write(old.join("library.sqlite"), "placeholder")?;
        let home = dir.join("WBR-Local-D22");
        assert_eq!(
            neighbors(&home, &home.join("data")),
            vec![(20, old.clone())]
        );
        assert!(neighbors(&home, &old).is_empty());
        assert!(inspect_data(&old).is_err());
        let zip = dir.join("WBR-Local-D999.zip");
        fs::write(&zip, b"one")?;
        let initial = local_zip(&zip)?.1;
        fs::write(&zip, b"two")?;
        assert_ne!(initial, local_zip(&zip)?.1);
        assert!(local_zip(&dir.join("WBR-Local-D20.zip")).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn isolation_and_checksum() -> Result<()> {
        let tmp = env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&tmp)?;
        let src = tmp.join("source");
        fs::create_dir(&src)?;
        let mut files = json!({});
        for name in ["wbr-local.exe", "wbr-core-cli.exe", "constants/42.json"] {
            let file = src.join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, b"sample")?;
            files[name] = json!(format!("{:x}", Sha256::digest(b"sample")));
        }
        fs::create_dir(src.join("data"))?;
        fs::write(src.join("data/library.sqlite"), "preserve")?;
        fs::write(
            src.join("release.json"),
            json!({"version":VERSION+1,"files":files}).to_string(),
        )?;
        let m = manifest(&src)?;
        let new = tmp.join("new");
        copy_release(&src, &m, &new)?;
        assert!(!new.join("data").exists());
        fs::write(src.join("wbr-local.exe"), "bad")?;
        assert!(copy_release(&src, &m, &tmp.join("invalid")).is_err());
        assert_eq!(fs::read_to_string(new.join("wbr-local.exe"))?, "sample");
        assert_eq!(
            fs::read_to_string(src.join("data/library.sqlite"))?,
            "preserve"
        );
        fs::remove_dir_all(tmp)?;
        Ok(())
    }
    #[test]
    fn proxy_and_update_feedback() -> Result<()> {
        let host = "api.github.com";
        assert_eq!(
            proxy_for("localhost:8888", "", host).as_deref(),
            Some("localhost:8888")
        );
        assert_eq!(
            proxy_for("http=a;https=b", "<local>", host).as_deref(),
            Some("b")
        );
        assert_eq!(proxy_for("http=a", "", host), None);
        assert_eq!(
            proxy_for("localhost:8888", "*.github.com;localhost", host).as_deref(),
            Some("")
        );
        assert!(request_error(Some(22), "403|0|0|").contains("上限"));
        assert!(request_error(Some(22), "429|||90").contains("2 分钟"));
        assert!(request_error(Some(22), "403|||").contains("拒绝"));
        assert!(request_error(Some(28), "000|||").contains("超时"));
        let items = json!([{"draft":false,"tag_name":"D31"},{"draft":false,"tag_name":"D29"}]);
        let state = available("test/repo", &serde_json::to_vec(&items)?)?;
        assert!(state["message"].as_str().unwrap().contains("D31"));
        Ok(())
    }

    #[test]
    #[ignore = "联网读取公开版本并校验实际下载包，不安装"]
    fn live_update_source() -> Result<()> {
        let repo = "Nigheart/wows-replay-assistant";
        let bytes = fetch(
            &format!("https://api.github.com/repos/{repo}/releases?per_page=20"),
            2097152,
        )?;
        let entries: Vec<Value> = serde_json::from_slice(&bytes)?;
        let state = available(repo, &bytes)?;
        println!("版本检查 {}", state["message"]);
        let item = entries
            .iter()
            .find(|r| r["tag_name"] == "v0.1.0-beta.2")
            .unwrap();
        let asset = item["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "WBR-Local-D31.zip")
            .unwrap();
        let url =
            format!("https://github.com/{repo}/releases/download/v0.1.0-beta.2/WBR-Local-D31.zip");
        let package = fetch(&url, asset["size"].as_u64().unwrap())?;
        assert_eq!(asset["size"], package.len());
        assert_eq!(
            asset["digest"],
            format!("sha256:{:x}", Sha256::digest(&package))
        );
        println!("下载校验通过 {} 字节", package.len());
        Ok(())
    }

    #[test]
    fn check_release_and_paths() -> Result<()> {
        let mut v = json!({"tag_name":"D999","assets":[{"name":"WBR-Local-D999.zip","size":4321,"digest":format!("sha256:{}","a".repeat(64))}]});
        assert_eq!(release("owner/repo", &v)?["version"], 999);
        v["tag_name"] = json!("v0.1.0-beta.1");
        assert_eq!(release("owner/repo", &v)?["version"], 999);
        v["assets"][0]["digest"] = Value::Null;
        assert!(release("owner/repo", &v).is_err());
        v["tag_name"] = json!("D19");
        assert!(release("owner/repo", &v)?["version"].is_null());
        for name in [
            "data/library.sqlite",
            "../wbr-local.exe",
            "constants/../bad.json",
            r"C:\example",
            "wbr-local.exe:bad",
        ] {
            assert!(!allowed(name));
        }
        Ok(())
    }
}
