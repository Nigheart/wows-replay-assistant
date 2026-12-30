use crate::desktop::wide;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
};

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    All,
    New,
    Custom,
    Off,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_alert")]
    pub battle_notify: bool,
    #[serde(default)]
    pub popup: crate::popup::Options,
    pub source: Option<PathBuf>,
    pub target: PathBuf,
    pub mode: Mode,
    pub groups: Vec<String>,
    pub summary: bool,
    pub full: bool,
    pub startup: bool,
    pub notify: bool,
}
#[derive(Default, Serialize)]
pub struct Scan {
    #[serde(skip)]
    pub files: Vec<Candidate>,
    count: u64,
    bytes: u64,
    pub reopening: bool,
    pub existing: bool,
    pub required: u64,
    pub free: u64,
    pub skipped: u64,
    groups: std::collections::BTreeMap<String, u64>,
}
impl Scan {
    pub fn fits(&self) -> bool {
        self.required <= self.free
    }
}
pub fn normal(p: &Path) -> Result<PathBuf> {
    let full = p
        .canonicalize()
        .context("无法访问目录，请检查磁盘连接或重新选择")?;
    let s = full.to_str().context("目录名称无法显示")?;
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    ensure!(
        s.as_bytes().get(1) == Some(&b':') && p.is_dir(),
        "请选择本机磁盘文件夹"
    );
    Ok(PathBuf::from(s))
}
fn overlaps(a: &Path, b: &Path) -> bool {
    let a = PathBuf::from(a.to_string_lossy().to_lowercase());
    let b = PathBuf::from(b.to_string_lossy().to_lowercase());
    a.starts_with(&b) || b.starts_with(&a)
}
pub fn free_bytes(folder: &Path) -> Result<u64> {
    let mut bytes = 0;
    // 路径缓冲区在同步系统调用期间保持有效。
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide(folder.as_os_str()).as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    ensure!(ok != 0, "无法读取目标磁盘容量");
    Ok(bytes)
}
#[derive(Clone, Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub size: u64,
    pub modified: u64,
    pub group: String,
}
pub fn scan(s: &Settings, root: &Path) -> Result<Scan> {
    let default = root.join("backups");
    let existing = s.target.try_exists()?;
    let destination = if existing {
        normal(&s.target)?
    } else {
        ensure!(s.target == default, "备份位置已失效");
        default
    };
    ensure!(s.target == destination, "备份路径已变更，请重新选择");
    ensure!(
        destination.parent().is_some(),
        "不能将磁盘根目录作为备份目录"
    );
    let mut result = Scan {
        free: free_bytes(if existing { &destination } else { root })?,
        ..Scan::default()
    };
    let Some(source) = &s.source else {
        return Ok(result);
    };
    let src = normal(source)?;
    ensure!(
        !src.components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("WBR-Backups")),
        "不能扫描备份仓库"
    );
    ensure!(
        src == *source && src.parent().is_some(),
        "来源已变化或为磁盘根目录，请重新选择"
    );
    ensure!(
        !overlaps(&src, &destination) && !overlaps(&src, root),
        "回放来源不能与备份目录或应用数据目录重叠"
    );
    let mut dirs = vec![src.clone()];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(v) => v,
            Err(_) if dir != src => {
                result.skipped += 1;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        for item in entries {
            let Ok(entry) = item else {
                result.skipped += 1;
                continue;
            };
            let Ok(m) = entry.metadata() else {
                result.skipped += 1;
                continue;
            };
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                result.skipped += 1;
                continue;
            }
            let path = entry.path();
            if m.is_dir() {
                if !entry.file_name().eq_ignore_ascii_case("WBR-Backups") {
                    dirs.push(path)
                }
                continue;
            }
            if !m.is_file()
                || !path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("wowsreplay"))
            {
                continue;
            }
            if m.len() == 0 {
                result.skipped += 1;
                continue;
            }
            let group = if dir == src {
                ".".to_string()
            } else {
                dir.strip_prefix(&src)?
                    .components()
                    .next()
                    .unwrap()
                    .as_os_str()
                    .to_string_lossy()
                    .into_owned()
            };
            result.files.push(Candidate {
                path,
                size: m.len(),
                modified: m.last_write_time(),
                group: group.clone(),
            });
            result.count += 1;
            result.bytes += m.len();
            *result.groups.entry(group.clone()).or_default() += m.len();
            if s.mode == Mode::All || (s.mode == Mode::Custom && s.groups.contains(&group)) {
                result.required += m.len()
            }
        }
    }
    Ok(result)
}
pub fn detect() -> Vec<PathBuf> {
    let mut found = vec![];
    let drives = unsafe { GetLogicalDrives() };
    for i in 0..26 {
        if drives & (1 << i) == 0 {
            continue;
        }
        let root = PathBuf::from(format!("{}:\\", (b'A' + i) as char));
        if unsafe { GetDriveTypeW(wide(root.as_os_str()).as_ptr()) } != 3 {
            continue;
        }
        for base in [
            "SteamLibrary/steamapps/common",
            "Steam/steamapps/common",
            "Program Files (x86)/Steam/steamapps/common",
            "Games",
            "Games/Wargaming.net",
            "",
        ] {
            for name in [
                "World of Warships",
                "World_of_Warships",
                "World_of_Warships_ASIA",
                "World_of_Warships_EU",
                "World_of_Warships_NA",
            ] {
                let path = root.join(base).join(name).join("replays");
                if path.is_dir()
                    && let Ok(p) = normal(&path)
                    && !found.contains(&p)
                {
                    found.push(p)
                }
            }
        }
    }
    found
}
fn default_alert() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_tree() -> Result<()> {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let src = root.join("in");
        let data = root.join("data");
        fs::create_dir_all(src.join("15.11/deep"))?;
        fs::create_dir(&data)?;
        fs::write(src.join("one.wowsreplay"), b"12")?;
        fs::write(src.join("15.11/deep/two.WOWSREPLAY"), b"345")?;
        fs::write(src.join("x.wowsreplay"), b"")?;
        fs::write(src.join("x.tmp"), b"456")?;
        let mut s = Settings {
            source: Some(normal(&src)?),
            target: normal(&data)?.join("backups"),
            mode: Mode::All,
            groups: vec!["15.11".into()],
            summary: true,
            full: false,
            battle_notify: true,
            popup: Default::default(),
            startup: false,
            notify: true,
        };
        let mut a = scan(&s, &normal(&data)?)?;
        assert_eq!((a.count, a.required, a.skipped), (2, 5, 1));
        a.free = 4;
        assert!(!a.fits());
        s.mode = Mode::Custom;
        assert_eq!(scan(&s, &normal(&data)?)?.required, 3);
        s.mode = Mode::New;
        assert_eq!(scan(&s, &normal(&data)?)?.required, 0);
        s.target = normal(&src.join("15.11"))?;
        assert!(scan(&s, &normal(&data)?).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
