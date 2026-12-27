use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{ArgGroup, Args, Parser, Subcommand};
use serde_json::json;
use wbr_core::{DataSource, ParseOptions, ProgressEvent, inspect_replay, parse_replay};

#[derive(Debug, Parser)]
#[command(name = "wbr-core-cli", version, about = "WoWS 回放历史数据集解析器")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 只读取回放头，不扫描包流。
    InspectReplay(InspectArgs),
    /// 将回放解析为自有 JSON schema 数据集。
    Parse(ParseArgs),
}

#[derive(Debug, Args)]
struct InspectArgs {
    /// 回放文件路径。
    #[arg(long)]
    replay: PathBuf,
    /// 以单行 JSON 写入 stdout。
    #[arg(long, default_value_t = false)]
    json: bool,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("data_source").required(true).multiple(false).args(["game", "extracted"]))) ]
struct ParseArgs {
    /// 游戏安装根目录。
    #[arg(long)]
    game: Option<PathBuf>,
    /// 管理员预置、可由 wows_data_mgr::Dump::open 读取的资源目录。
    #[arg(long)]
    extracted: Option<PathBuf>,
    /// 回放文件路径。
    #[arg(long)]
    replay: PathBuf,
    /// 新建的数据集 stage 目录。
    #[arg(long)]
    out: PathBuf,
    /// 可选的、build 匹配的 wows-constants JSON 文件。
    #[arg(long)]
    constants: Option<PathBuf>,
    /// 翻译目录语言，默认为简体中文。
    #[arg(long, default_value = "zh")]
    locale: String,
    /// 只将 stage/progress 事件以 JSON Lines 输出到 stdout。
    #[arg(long, default_value_t = false)]
    progress_jsonl: bool,
}

fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli) {
        let diagnostic = json!({
            "code": error.code,
            "message": error.message,
        });
        eprintln!("{diagnostic}");
        std::process::exit(error.exit_code);
    }
}

struct CliError {
    code: &'static str,
    message: String,
    exit_code: i32,
}

impl CliError {
    fn core(error: wbr_core::CoreError) -> Self {
        Self {
            code: error.code,
            message: error.message.to_string(),
            exit_code: 2,
        }
    }

    fn output() -> Self {
        Self {
            code: "dataset_write_failed",
            message: "无法创建或写入数据集 stage 输出".to_string(),
            exit_code: 3,
        }
    }
}

fn run(cli: Cli) -> Result<(), CliError> {
    match cli.command {
        Command::InspectReplay(args) => {
            let inspection = inspect_replay(&args.replay).map_err(CliError::core)?;
            if args.json {
                let stdout = io::stdout();
                let mut lock = stdout.lock();
                serde_json::to_writer(&mut lock, &inspection).map_err(|_| CliError::output())?;
                writeln!(lock).map_err(|_| CliError::output())?;
            } else {
                return Err(CliError {
                    code: "json_flag_required",
                    message: "inspect-replay 需要 --json".to_string(),
                    exit_code: 2,
                });
            }
        }
        Command::Parse(args) => {
            let data_source = match (args.game, args.extracted) {
                (Some(path), None) => DataSource::Game(path),
                (None, Some(path)) => DataSource::Extracted(path),
                _ => {
                    return Err(CliError {
                        code: "data_source_required",
                        message: "必须且只能指定 --game 或 --extracted".to_string(),
                        exit_code: 2,
                    });
                }
            };
            let options = ParseOptions {
                replay_path: args.replay,
                data_source,
                locale: args.locale,
                constants_path: args.constants,
            };
            let dataset = parse_replay(&options, |event| {
                if args.progress_jsonl {
                    write_progress(&event);
                }
            })
            .map_err(CliError::core)?;
            if args.progress_jsonl {
                write_progress(&ProgressEvent::Stage {
                    stage: "writing_dataset".to_string(),
                });
            }
            write_dataset(&args.out, &dataset).map_err(|_| CliError::output())?;
        }
    }
    Ok(())
}

fn write_progress(event: &ProgressEvent) {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    if serde_json::to_writer(&mut lock, event).is_ok() {
        let _ = writeln!(lock);
        let _ = lock.flush();
    }
}

fn write_dataset(out: &Path, dataset: &wbr_core::ReplayDataset) -> io::Result<()> {
    fs::create_dir_all(out)?;
    let chunks = out.join("chunks");
    fs::create_dir_all(&chunks)?;
    let chunk_path = chunks.join("dataset.json");
    let chunk_bytes = serde_json::to_vec_pretty(&dataset.chunk).map_err(io::Error::other)?;
    atomic_write_new(&chunk_path, &chunk_bytes)?;

    // The manifest is the commit marker. A consumer seeing it can trust that
    // the indexed complete chunk has already been durably written.
    let manifest_path = out.join("manifest.json");
    let manifest_bytes = serde_json::to_vec_pretty(&dataset.manifest).map_err(io::Error::other)?;
    atomic_write_new(&manifest_path, &manifest_bytes)
}

fn atomic_write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent directory"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("invalid output filename"))?;
    let temp = parent.join(format!(".{file_name}.tmp-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
