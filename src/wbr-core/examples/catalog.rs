//! 仅在本机生成轻量舰船索引。
use std::collections::BTreeMap;
use wowsunpack::game_params::provider::GameMetadataProvider;
fn main() -> anyhow::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("缺少参数文件"))?;
    let params = GameMetadataProvider::params_from_data(std::fs::read(path)?)
        .map_err(|_| anyhow::anyhow!("无法读取舰船参数"))?;
    let mut ships = BTreeMap::new();
    for p in &params {
        if let Some(v) = p.vehicle() {
            ships.insert(
                p.id().to_string(),
                serde_json::json!([
                    p.name(),
                    p.index(),
                    v.level(),
                    p.nation(),
                    p.species()
                        .and_then(|s| s.known())
                        .map(|s| format!("{s:?}"))
                ]),
            );
        }
    }
    anyhow::ensure!(!ships.is_empty(), "舰船列表为空");
    serde_json::to_writer(std::io::stdout(), &ships)?;
    Ok(())
}
