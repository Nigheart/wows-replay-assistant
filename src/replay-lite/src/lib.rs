//! 只读取开局名单和结算包，不使用游戏安装目录或加载实体定义。
mod blowfish;
use anyhow::{Context, Result, ensure};
use flate2::read::{GzDecoder, ZlibDecoder};
use pickled::value::Value as P;
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    io::{Cursor, Read},
    sync::OnceLock,
};

fn db() -> &'static V {
    static DB: OnceLock<V> = OnceLock::new();
    DB.get_or_init(|| {
        serde_json::from_reader(GzDecoder::new(
            &include_bytes!("../../../game-data/summary-compact.json.gz")[..],
        ))
        .expect("内置轻量数据库格式错误")
    })
}
fn number(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize
}
fn take<'a>(d: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    ensure!(d.len() >= n, "回放被截断");
    let (x, y) = d.split_at(n);
    *d = y;
    Ok(x)
}
fn maps() -> &'static V {
    static MAPS: OnceLock<V> = OnceLock::new();
    MAPS.get_or_init(|| serde_json::from_str(include_str!("../../../game-data/maps.json")).unwrap())
}
fn names() -> &'static HashMap<String, String> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        db()[0]
            .as_object()
            .unwrap()
            .values()
            .filter(|a| a[3] == "Japan")
            .filter_map(|a| Some((a[1].as_str()?.to_owned(), a[7].as_str()?.trim().to_owned())))
            .filter(|(_, name)| !name.is_empty())
            .collect()
    })
}
fn rename_ship(ship: &mut V) {
    if let Some(name) = ship["key"].as_str().and_then(|k| names().get(k)) {
        ship["name"] = json!(name);
    }
}
pub fn display_names(info: &mut V) {
    if let Some(ship) = info.get_mut("ship") {
        rename_ship(ship);
    }
    if let Some(fleet) = info.get_mut("fleet").and_then(V::as_array_mut) {
        for player in fleet {
            rename_ship(&mut player["ship"]);
        }
    }
    static OLD: OnceLock<HashMap<String, String>> = OnceLock::new();
    let key = info["mapKey"]
        .as_str()
        .map(str::to_ascii_uppercase)
        .or_else(|| {
            OLD.get_or_init(|| {
                db()[2]
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| !k.ends_with("_DESCR"))
                    .filter_map(|(k, v)| Some((v.as_str()?.to_owned(), k.clone())))
                    .collect()
            })
            .get(info["map"].as_str()?)
            .cloned()
        });
    if let Some(key) = key
        && let Some(name) = maps()[&key].as_str()
    {
        info["map"] = json!(name);
        info["mapKey"] = json!(key);
    }
}
pub fn too_old(info: &V) -> bool {
    info["state"] == "版本过于久远"
        || info["version"]
            .as_str()
            .and_then(|v| v.split('.').next()?.parse::<u32>().ok())
            .is_some_and(|v| v < 12)
}
fn ship(id: u64) -> V {
    let a = &db()[0][id.to_string()];
    json!({"name":a[6].as_str().or_else(||a[0].as_str()).map(String::from).unwrap_or_else(||id.to_string()),"tier":a[2],"nation":a[3],"kind":a[4],"key":a[1]})
}
fn version(h: &V) -> Result<Vec<u32>> {
    let parts = h["clientVersionFromExe"]
        .as_str()
        .context("缺版本")?
        .split(',')
        .map(|x| x.trim().parse::<u32>())
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(parts.len() == 4, "版本格式错误");
    Ok(parts)
}
fn read_header(d: &mut &[u8]) -> Result<(V, V)> {
    ensure!(take(d, 4)? == [0x12, 0x32, 0x34, 0x11], "非战舰世界回放");
    let n = number(take(d, 4)?);
    ensure!((1..=16).contains(&n), "块数异常");
    let len = number(take(d, 4)?);
    ensure!(len <= 4_194_304, "文件头过大");
    let h: V = serde_json::from_slice(take(d, len)?)?;
    let v = version(&h)?;
    let name = h["playerName"].as_str().context("缺记录者")?;
    let me = h["vehicles"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["relation"] == 0 && p["name"] == name));
    let mut own = me
        .and_then(|p| p["shipId"].as_u64())
        .map(ship)
        .unwrap_or_else(|| json!({"name":h["playerVehicle"]}));
    if own["key"].is_null() && h["playerVehicle"].is_string() {
        own["name"] = h["playerVehicle"].clone();
    }
    let map = h["mapName"].as_str().unwrap_or("");
    let label = maps()[map.to_ascii_uppercase()]
        .as_str()
        .or_else(|| db()[2][map.to_ascii_uppercase()].as_str())
        .or_else(|| h["mapDisplayName"].as_str())
        .unwrap_or(map);
    let mode = match h["matchGroup"].as_str().unwrap_or("") {
        "pvp" => "随机战",
        "ranked" => "排位战",
        "pve" => "联合作战",
        "clan" => "军团战",
        "brawl" => "对决",
        other => other,
    };
    let date = h["dateTime"].as_str().unwrap_or("");
    let stamp = if date.len() == 19 && date.is_ascii() {
        format!(
            "{}-{}-{} {}",
            &date[6..10],
            &date[3..5],
            &date[0..2],
            &date[11..]
        )
    } else {
        date.to_string()
    };
    let mut out = json!({"version":format!("{}.{}.{}",v[0],v[1],v[2]),"build":v[3],"owner":name,"ship":own,"mapKey":map,"map":label,"mode":mode,"stamp":stamp,"state":"仅文件头"});
    out["blocks"] = json!(n);
    Ok((h, out))
}
pub fn header(d: &[u8]) -> Result<V> {
    Ok(read_header(&mut &d[..])?.1)
}
fn stream(d: &[u8]) -> Result<ZlibDecoder<Cursor<Vec<u8>>>> {
    static BF: OnceLock<blowfish::Blowfish> = OnceLock::new();
    let bf = BF.get_or_init(|| {
        blowfish::Blowfish::new(&[
            0x29, 0xB7, 0xC9, 0x09, 0x38, 0x3F, 0x84, 0x88, 0xFA, 0x98, 0xEC, 0x4E, 0x13, 0x19,
            0x79, 0xFB,
        ])
    });
    ensure!(
        d.len() <= 128 * 1024 * 1024 && d.len() >= 8 && d.len().is_multiple_of(8),
        "包流未写完或过大"
    );
    let mut out = vec![0; d.len()];
    let full = d.len() / 64 * 64;
    for (x, y) in d[..full]
        .chunks_exact(64)
        .zip(out[..full].chunks_exact_mut(64))
    {
        bf.decrypt_lanes::<8>(x, y)
    }
    for (x, y) in d[full..]
        .chunks_exact(8)
        .zip(out[full..].chunks_exact_mut(8))
    {
        bf.decrypt_block(x.try_into().unwrap(), y.try_into().unwrap())
    }
    let mut prev = 0u64;
    for block in out.chunks_exact_mut(8) {
        prev ^= u64::from_le_bytes((&*block).try_into().unwrap());
        block.copy_from_slice(&prev.to_le_bytes());
    }
    Ok(ZlibDecoder::new(Cursor::new(out)))
}
fn roster(blob: &[u8], h: &V) -> Option<(i64, i64, Vec<String>)> {
    let P::List(list) = pickled::de::value_from_slice(blob, pickled::de::DeOptions::new()).ok()?
    else {
        return None;
    };
    let v = version(h).ok()?;
    let shift = usize::from((v[0], v[1]) >= (15, 10));
    let tail = shift + usize::from((v[0], v[1]) >= (15, 9));
    let me = h["vehicles"]
        .as_array()?
        .iter()
        .find(|y| y["relation"] == 0 && y["name"] == h["playerName"])?;
    let mut rows = vec![];
    for item in list.inner().iter() {
        let P::List(fields) = item else { continue };
        let mut ints = HashMap::new();
        let mut name = None;
        for field in fields.inner().iter() {
            let P::Tuple(pair) = field else { continue };
            let kv = pair.inner();
            let Some(P::I64(k)) = kv.first() else {
                continue;
            };
            let key = *k as usize;
            if let Some(P::I64(x)) = kv.get(1) {
                ints.insert(key, *x);
            }
            if key == 25 + shift {
                name = match kv.get(1) {
                    Some(P::String(x)) => Some(x.inner().to_string()),
                    Some(P::Bytes(x)) => String::from_utf8(x.inner().to_vec()).ok(),
                    _ => None,
                }
            }
        }
        if let Some(name) = name {
            rows.push((name, ints))
        }
    }
    let (_, own) = rows.iter().find(|(n, x)| {
        n == h["playerName"].as_str().unwrap_or("")
            && x.get(&(11 + shift)).copied() == me["id"].as_i64()
            && x.get(&(34 + tail)).copied() == me["shipId"].as_i64()
    })?;
    let team = *own.get(&(36 + tail))?;
    let group = *own.get(&(29 + shift))?;
    let mates = rows
        .iter()
        .filter(|(n, x)| {
            group > 0
                && *n != h["playerName"]
                && x.get(&(36 + tail)) == Some(&team)
                && x.get(&(29 + shift)) == Some(&group)
        })
        .map(|(n, _)| n.clone())
        .collect::<Vec<_>>();
    Some((*own.get(&0)?, team, mates))
}
fn process(d: &mut &[u8], h: &V, out: &mut V) -> Result<()> {
    let v = version(h)?;
    if v[0] < 12 {
        out["state"] = json!("版本过于久远");
        return Ok(());
    }
    for _ in 1..out["blocks"].as_u64().unwrap_or(1) {
        let len = number(take(d, 4)?);
        take(d, len)?;
    }
    take(d, 8)?;
    let mut z = stream(d)?.take(256 * 1024 * 1024);
    let mut head = [0; 12];
    let mut buf = Vec::new();
    let mut opening = None;
    for _ in 0..1_500_000 {
        if z.read(&mut head[..1])? == 0 {
            break;
        }
        z.read_exact(&mut head[1..])?;
        let len = number(&head);
        let kind = number(&head[4..]);
        ensure!(len <= 8_388_608, "数据包长度异常");
        buf.resize(len, 0);
        z.read_exact(&mut buf)?;
        if kind == 8
            && opening.is_none()
            && len > 500
            && len < 524288
            && let Some(i) = buf.windows(4).position(|x| x == b"\x80\x02]q")
            && i >= 4
            && buf[i - 4] == 255
        {
            let size = number(&buf[i - 4..]) >> 8;
            if let Some(blob) = buf.get(i..i + size)
                && let Some((id, team, mates)) = roster(blob, h)
            {
                out["party"] = json!(mates.len() + 1);
                out["mates"] = json!(mates);
                opening = Some((id, team))
            }
        }
        if kind == 34 && len > 5 && buf[4] == b'{' && number(&buf) == len - 4 {
            let r: V = serde_json::from_slice(&buf[4..])?;
            return settlement(&r, h, out, opening);
        }
    }
    ensure!(z.limit() > 0, "解压超过上限");
    out["state"] = json!("无结算");
    Ok(())
}
pub fn parse(bytes: &[u8]) -> Result<V> {
    let mut data = bytes;
    let (h, mut out) = read_header(&mut data)?;
    if let Err(err) = process(&mut data, &h, &mut out) {
        out["state"] = json!("解析异常");
        out["reason"] = json!(err.to_string())
    }
    out.as_object_mut().unwrap().remove("blocks");
    Ok(out)
}

fn damage_type(k: &str) -> Option<&'static str> {
    let s = k.strip_prefix("damage_")?;
    if matches!(
        s,
        "rocket_alt"
            | "skip_avia"
            | "bomb_alt"
            | "tbomb_avia"
            | "airsupport"
            | "bomb_airsupport"
            | "dbomb_airsupport"
            | "bomb_avia"
            | "rocket_avia"
            | "tbomb_alt"
            | "airdefense"
            | "planes_by_plane" // 持续防空和黑云是飞机损伤，空袭等分项由武器总项覆盖。
    ) || s.ends_with("_const")
        || s.ends_with("_bubble")
        || s.ends_with("_airsupport")
        || s == "skip_alt"
    {
        return None;
    }
    Some(if s.starts_with("main_") {
        "主炮"
    } else if s.starts_with("atba_") {
        "副炮"
    } else if s.starts_with("tpd") {
        "鱼雷"
    } else if s == "fire" {
        "起火"
    } else if s == "flood" {
        "进水"
    } else if s.starts_with("dbomb") {
        "深水炸弹"
    } else if s == "ram" {
        "撞击"
    } else if s.contains("bomb") || s.contains("rocket") || s.contains("skip") {
        "航空"
    } else {
        "其他"
    })
}
fn breakdown(values: &V, keys: &V) -> V {
    let Some(fields) = keys.as_array() else {
        return V::Null;
    };
    if values.as_array().map(Vec::len) != Some(fields.len()) {
        return V::Null;
    }
    let mut groups = HashMap::<&str, u64>::new();
    for (i, k) in fields.iter().enumerate() {
        if let Some(label) = k.as_str().and_then(damage_type)
            && let Some(x) = values[i].as_u64().filter(|a| *a > 0 && *a < 100000000)
        {
            *groups.entry(label).or_default() += x
        }
    }
    json!(groups)
}
fn settlement(r: &V, h: &V, out: &mut V, opening: Option<(i64, i64)>) -> Result<()> {
    let build = out["build"].to_string();
    let rule = &db()[3][&build];
    let ids = &rule["CLIENT_PUBLIC_RESULTS_INDICES"];
    let public = r["playersPublicInfo"].as_object().context("缺少战斗名单")?;
    let my_id = r["accountDBID"].as_i64().context("缺少本人信息")?;
    let mine = public.get(&my_id.to_string()).context("缺少本人结算")?;
    let team = mine[6].as_i64().context("阵营未知")?;
    ensure!(
        mine[0] == my_id
            && mine[1] == h["playerName"]
            && opening.is_none_or(|(id, t)| id == my_id && team == t),
        "记录者或阵营不匹配"
    );
    let common = &r["commonList"];
    let win = common[3].as_i64().context("缺少胜负")?;
    if let Some(n) = common[8].as_u64() {
        out["duration"] = json!(n)
    }
    out["result"] = match win {
        -1 => json!("平局"),
        0..=10 if win == team => json!("胜利"),
        0..=10 => json!("失败"),
        _ => V::Null,
    };
    if ids.is_null() {
        out["state"] = json!("待适配");
        return Ok(());
    }
    let width = ids
        .as_object()
        .context("无效规则")?
        .values()
        .filter_map(V::as_u64)
        .max()
        .unwrap_or(0) as usize
        + 1;
    ensure!(
        rule["VERSION"]["BUILD"] == out["build"]
            && rule["COMMON_RESULTS"][3] == "winner_team_id"
            && common.as_array().map(Vec::len) == rule["COMMON_RESULTS"].as_array().map(Vec::len),
        "公共字段不匹配"
    );
    let mut fleet = vec![];
    let mut own = None;
    let mut order = public.keys().collect::<Vec<_>>();
    order.sort();
    for key in &order {
        let a = &public[*key];
        let get = |k: &str| {
            a.get(ids[k].as_u64().unwrap_or(u64::MAX) as usize)
                .unwrap_or(&V::Null)
        };
        if a.as_array().map(Vec::len) != Some(width)
            || get("team_id").as_i64().is_none()
            || !get("name").is_string()
        {
            continue;
        }
        let is_me = get("account_db_id").as_i64() == Some(my_id);
        let mut ribbons = serde_json::Map::new();
        for k in ids
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| k.starts_with("RIBBON_"))
        {
            if get(k).as_u64().is_some_and(|x| x > 0) {
                ribbons.insert(k[7..].to_ascii_lowercase(), get(k).clone());
            }
        }
        let badges = get("achievements")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| db()[1][pair[0].to_string()][1].as_str())
            .collect::<Vec<_>>();
        let mut targets = serde_json::Map::new();
        if let Some(items) = get("interactions").as_object() {
            for (other, fields) in items {
                if let Some(j) = order.iter().position(|s| *s == other) {
                    let parts = breakdown(fields, &rule["CLIENT_VEH_INTERACTION_DETAILS"]);
                    if parts.as_object().is_some_and(|x| !x.is_empty()) {
                        targets.insert(j.to_string(), parts);
                    }
                }
            }
        }
        let potential = ["agro_air", "agro_art", "agro_dbomb", "agro_tpd"]
            .iter()
            .try_fold(0.0, |s, k| Some(s + get(k).as_f64()?))
            .filter(|n| n.is_finite() && *n >= 0.0 && *n <= (1u64 << 53) as f64)
            .map(|n| n.round() as u64);
        let party_size = get("prebattle_id").as_i64().and_then(|id| {
            if id <= 0 {
                return Some(1);
            }
            let party = ids["prebattle_id"].as_u64()? as usize;
            let team = ids["team_id"].as_u64()? as usize;
            let n = public
                .values()
                .filter(|r| r[party].as_i64() == Some(id) && r[team] == *get("team_id"))
                .count();
            (n > 1).then_some(n)
        });
        let p = json!({"party":party_size,"key":order.iter().position(|s|s==key),"name":get("name"),"ship":ship(get("vehicle_type_id").as_u64().unwrap_or_default()),"team":get("team_id"),"group":get("prebattle_id").as_i64().is_some_and(|x|x>0),"dmg":get("damage").as_u64(),"xp":get("exp").as_u64(),"kills":get("ships_killed").as_u64(),"spot":get("scouting_damage").as_u64(),"potential":potential,"ribbons":ribbons,"badges":badges,"targets":targets});
        if is_me {
            own = Some(fleet.len());
            let alive = get("is_alive");
            out["alive"] = json!(alive.as_bool().or_else(|| match alive.as_u64() {
                Some(0) => Some(false),
                Some(1) => Some(true),
                _ => None,
            }));
            for k in ["xp", "dmg", "kills", "badges"] {
                out[k] = p[k].clone()
            }
        }
        fleet.push(p);
    }
    let own = own.context("个人结算字段不匹配")?;
    let private = &r["privateDataList"];
    let field = |key: &str| {
        private
            .get(
                rule["PLAYER_PRIVATE_RESULTS_INDICES"][key]
                    .as_u64()
                    .unwrap_or(u64::MAX) as usize,
            )
            .and_then(V::as_array)
    };
    if let (Some(a), Some(b)) = (field("init_economics"), field("common_economics"))
        && a.len() == 5
        && b.len() == 32
        && a[3] == out["xp"]
    {
        out["economy"] =
            json!({"initial":a[0].as_i64(),"repair":b[1].as_i64(),"ammo":b[4].as_i64()})
    }
    out["own"] = json!(own);
    out["fleet"] = json!(fleet);
    out["shipDamageOnly"] = json!(true);
    out["state"] = json!("战报可用");
    Ok(())
}

pub fn catalog() -> V {
    let mut maps = serde_json::Map::new();
    let mut badges = serde_json::Map::new();
    for (k, name) in db()[2].as_object().into_iter().flatten() {
        if let Some(key) = k.strip_prefix("SPACES/")
            && !key.ends_with("_DESCR")
            && let Some(name) = name.as_str()
        {
            maps.insert(name.to_owned(), json!(key));
        }
    }
    for (k, v) in self::maps().as_object().unwrap() {
        if let Some(name) = v.as_str() {
            maps.insert(name.to_owned(), json!(k.trim_start_matches("SPACES/")));
        }
    }
    for item in db()[1].as_object().into_iter().flatten().map(|(_, v)| v) {
        if let Some(name) = item[1].as_str() {
            badges.insert(name.to_owned(), item[0].clone());
        }
    }
    // 只在载入目录时发送一次检索词，旧战报不必重新解析。
    let mut ships = serde_json::Map::new();
    for item in db()[0]
        .as_object()
        .into_iter()
        .flat_map(|rows| rows.values())
    {
        let Some(key) = item[1].as_str() else {
            continue;
        };
        let mut labels = Vec::new();
        for label in [item[6].as_str(), item[7].as_str()].into_iter().flatten() {
            if !label.is_empty() && !labels.contains(&label) {
                labels.push(label);
            }
        }
        if item[3] == "Japan"
            && let Some((_, roman)) = item[0].as_str().and_then(|s| s.split_once('_'))
        {
            labels.push(
                roman
                    .trim_start_matches("Black_")
                    .trim_end_matches(|c: char| c.is_ascii_digit() || c == '_'),
            );
        }
        ships.insert(key.to_owned(), json!(labels));
    }
    json!({"maps":maps,"badges":badges,"ships":ships})
}

#[test]
fn ship_damage_excludes_aa_and_duplicate_breakdowns() {
    let keys = json!([
        "damage_main_ap",
        "damage_bombers_const",
        "damage_bombers_bubble",
        "damage_airdefense",
        "damage_bomb",
        "damage_bomb_airsupport"
    ]);
    assert_eq!(
        breakdown(&json!([10072, 26076, 3765, 29841, 1500, 1500]), &keys),
        json!({"主炮":10072,"航空":1500})
    );
}

#[test]
fn search_catalog() {
    let ships = &catalog()["ships"];
    for (id, names) in [
        ("PJSD012", vec!["岛风", "島風", "Shimakaze"]),
        ("PFSB518", vec!["让·巴尔", "Jean Bart"]),
    ] {
        for name in names {
            assert!(ships[id].as_array().unwrap().contains(&json!(name)));
        }
    }
}

#[test]
fn localized_cache() {
    let mut info = json!({"version":"11.9.0","map":"阿特拉斯海","ship":{"key":"PJSD012"},"fleet":[{"ship":{"key":"PJSD012"}}]});
    display_names(&mut info);
    assert_eq!(maps()["SPACES/14_ATLANTIC"], "大西洋");
    assert_eq!(info["ship"]["name"], "島風");
    assert_eq!(info["fleet"][0]["ship"]["name"], "島風");
    assert!(too_old(&info));
}
