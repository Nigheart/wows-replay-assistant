//! 游戏观看只依赖本机客户端，与复盘数据包分开判断。
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Instant,
};

pub struct Game {
    root: PathBuf,
    pub build: u64,
}

fn locate(root: &Path) -> Option<Game> {
    if !root.join("WorldOfWarships.exe").is_file() {
        return None;
    }
    // 更新后可能残留旧目录。只考虑包含完整客户端的最新构建。
    let build = fs::read_dir(root.join("bin"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.parse::<u64>().ok()?;
            let dir = entry.path();
            (id > 0
                && dir.join("idx").is_dir()
                && dir.join("res").is_dir()
                && dir.join("bin64/WorldOfWarships64.exe").is_file())
            .then_some(id)
        })
        .max()?;
    Some(Game {
        root: root.to_owned(),
        build,
    })
}

pub fn installed(root: &Path) -> Option<Game> {
    if let Some(source) = crate::read_settings(root)
        .ok()
        .flatten()
        .and_then(|s| s.source)
        && let Some(game) = source.parent().and_then(locate)
    {
        return Some(game);
    }
    static SOURCES: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    let mut games = SOURCES
        .get_or_init(crate::library::detect)
        .iter()
        .filter_map(|p| locate(p.parent()?));
    let game = games.next()?;
    games.next().is_none().then_some(game)
}

fn compatible(build: u64, replay: Option<u64>) -> Result<()> {
    ensure!(Some(build) == replay, "只能在游戏中观看当前版本的回放");
    Ok(())
}

pub fn launch(root: &Path, path: &Path, build: Option<u64>) -> Result<()> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST
        .try_lock()
        .map_err(|_| anyhow::anyhow!("游戏正在启动"))?;
    let game = installed(root).context("未找到游戏，请选择游戏安装目录下的 replays 文件夹")?;
    compatible(game.build, build)?;
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("wowsreplay")),
        "无法打开此回放文件"
    );
    ensure!(
        last.is_none_or(|t| t.elapsed().as_secs() >= 20),
        "游戏正在启动，请稍候"
    );
    let launcher = game.root.join("WorldOfWarships.exe");
    let shell = PathBuf::from(std::env::var_os("SystemRoot").context("未找到系统目录")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("playback-check.ps1"),
        ])
        .env("WBR_LAUNCHER", &launcher)
        .env(
            "WBR_CLIENT",
            game.root
                .join(format!("bin/{}/bin64/WorldOfWarships64.exe", game.build)),
        )
        .creation_flags(0x08000000)
        .status()
        .context("无法检查游戏状态")?;
    match status.code() {
        Some(0) => {}
        Some(2) => bail!("请先退出游戏，再打开回放"),
        _ => bail!("无法验证游戏客户端签名，请检查游戏安装"),
    }
    let mut child = Command::new(launcher)
        .current_dir(game.root)
        .arg(path)
        .spawn()
        .context("未能启动游戏")?;
    *last = Some(Instant::now());
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_current_game_binary_counts() -> Result<()> {
        let root = std::env::temp_dir().join(format!(
            "wbr-game-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&root)?;
        fs::write(root.join("WorldOfWarships.exe"), [])?;
        for id in [9, 10, 11] {
            let dir = root.join(format!("bin/{id}"));
            for part in ["idx", "res", "bin64"] {
                fs::create_dir_all(dir.join(part))?;
            }
            if id != 11 {
                fs::write(dir.join("bin64/WorldOfWarships64.exe"), [])?;
            }
        }
        let build = locate(&root).unwrap().build;
        assert_eq!(build, 10);
        assert!(compatible(build, Some(10)).is_ok());
        for old in [None, Some(9), Some(11)] {
            assert!(compatible(build, old).is_err());
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
