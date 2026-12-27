//! 从对应 build 的 space.settings 读取地图边长。

use std::io::Read as _;

use wowsunpack::vfs::VfsPath;

pub fn space_size(vfs: &VfsPath, map_name: &str) -> Option<i32> {
    let bare = map_name.strip_prefix("spaces/").unwrap_or(map_name);
    let candidates = [
        format!("spaces/{bare}/space.settings"),
        format!("content/gameplay/{bare}/space.settings"),
    ];

    let raw = candidates.iter().find_map(|candidate| {
        let mut file = vfs.join(candidate).ok()?.open_file().ok()?;
        let mut bytes = Vec::new();
        (file.read_to_end(&mut bytes).is_ok() && !bytes.is_empty()).then_some(bytes)
    })?;
    let xml = String::from_utf8_lossy(&raw);
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let bounds = doc.descendants().find(|node| node.has_tag_name("bounds"))?;
    let read_value = |name: &str| {
        bounds.attribute(name).map(str::to_owned).or_else(|| {
            bounds
                .children()
                .find(|child| child.has_tag_name(name))
                .and_then(|child| child.text())
                .map(|value| value.trim().to_owned())
        })
    };
    let min_x = read_value("minX")?.parse::<i32>().ok()?;
    let max_x = read_value("maxX")?.parse::<i32>().ok()?;
    let min_y = read_value("minY")?.parse::<i32>().ok()?;
    let max_y = read_value("maxY")?.parse::<i32>().ok()?;
    let chunk_size = doc
        .descendants()
        .find(|node| node.has_tag_name("chunkSize"))
        .and_then(|node| node.text())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(100.0);

    let width = ((max_x - min_x + 1) as f64 - 4.0) * chunk_size;
    let height = ((max_y - min_y + 1) as f64 - 4.0) * chunk_size;
    Some(width.max(height).round() as i32)
}
