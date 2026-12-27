//! 共享回放解析核心、自有可序列化数据模型与历史查询。

pub mod analysis;
pub mod dataset;
pub mod game;
pub mod map_names;
pub mod parser;
mod space;

pub use dataset::{ReplayDataset, ReplayManifest, ReplaySnapshot, SCHEMA_VERSION};
pub use game::DataSource;
pub use parser::{
    CoreError, ParseOptions, ProgressEvent, ReplayInspection, inspect_replay, parse_replay,
};
