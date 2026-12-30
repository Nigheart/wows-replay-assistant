//! 从既有解析结果提取终局图。省略炮弹、视野、其他舰艇航迹等大字段。
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Dataset {
    tracks: Vec<Track>,
    events: Vec<Event>,
}
#[derive(Deserialize)]
struct Track {
    object_id: String,
    source: String,
    samples: Vec<Sample>,
}
#[derive(Deserialize)]
struct Sample {
    position: Position,
}
#[derive(Deserialize)]
struct Event {
    kind: String,
    actor_object_id: Option<String>,
    target_object_id: Option<String>,
    position: Option<Position>,
}
#[derive(Deserialize)]
struct Position {
    x_m: Option<f64>,
    z_m: Option<f64>,
    x_raw_11bit: Option<u16>,
    y_raw_11bit: Option<u16>,
}

pub fn render(manifest: &[u8], chunk: &[u8]) -> Result<Vec<u8>> {
    let m: Value = serde_json::from_slice(manifest)?;
    let size = m["metadata"]["map"]["space_size_m"]
        .as_f64()
        .context("缺少地图尺寸")?;
    ensure!(size > 0., "无效地图尺寸");
    let roster = m["roster"].as_array().context("缺少舰队名单")?;
    let own = roster
        .iter()
        .find(|r| r["is_self"] == true)
        .and_then(|r| r["object_id"].as_str())
        .context("未识别本舰")?;
    let project = |p: &Position| {
        let (x, z) = if let Some(pair) = p.x_m.zip(p.z_m) {
            pair
        } else {
            let (a, b) = p.x_raw_11bit.zip(p.y_raw_11bit)?;
            if (a, b) == (0, 0) || a > 2047 || b > 2047 {
                return None;
            }
            let meters = |v: u16| (f64::from(v) / 2047. * 5000. - 2500.) * 30.;
            (meters(a), meters(b))
        };
        Some([
            (500. + x * 1000. / size).round() as i32,
            (500. - z * 1000. / size).round() as i32,
        ])
    };
    let data: Dataset = serde_json::from_slice(chunk)?;
    let has_world = data
        .tracks
        .iter()
        .any(|t| t.object_id == own && t.source == "world_position" && !t.samples.is_empty());
    let source = if has_world {
        "world_position"
    } else {
        "minimap_vision"
    };
    let paths: Vec<_> = data
        .tracks
        .iter()
        .filter(|t| t.object_id == own && t.source == source && !t.samples.is_empty())
        .map(|track| {
            let mut points: Vec<_> = track
                .samples
                .iter()
                .filter_map(|s| project(&s.position))
                .collect();
            points.dedup();
            points
        })
        .collect();
    let kills: Vec<_> = data.events.iter().filter(|e| e.kind == "ship_destroyed" && e.actor_object_id.as_deref() == Some(own)).filter_map(|e| {
        let id = e.target_object_id.as_deref()?;
        let victim = roster.iter().find(|r| r["object_id"] == id && r["relation"] == "enemy")?;
        Some(json!({"point":project(e.position.as_ref()?)?, "name":victim["ship_name"].as_str().unwrap_or("敌舰")}))
    }).collect();
    Ok(serde_json::to_vec(&json!({"paths": paths, "kills":kills}))?)
}

#[test]
#[ignore = "需要已解析的大西洋三击沉样本"]
fn atlantic_preview() -> Result<()> {
    use std::{env, fs, path::PathBuf};
    let root = PathBuf::from(env::var("WBR_PREVIEW_SAMPLE")?);
    let bytes = render(
        &fs::read(root.join("manifest.json"))?,
        &fs::read(root.join("chunks/dataset.json"))?,
    )?;
    let data: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(data["paths"].as_array().unwrap().len(), 1);
    assert_eq!(data["paths"][0][0], json!([402, 144]));
    assert_eq!(data["kills"].as_array().unwrap().len(), 3);
    assert!(bytes.len() < 50000);
    fs::write(root.join("preview.json"), bytes)?;
    Ok(())
}
