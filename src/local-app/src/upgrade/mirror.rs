use super::*;
use windows_sys::Win32::Security::Cryptography::*;

pub(super) const ROOT: &str = "http://114.66.25.205:18080/wbr-updates/";
pub(super) const REPO: &str = "Nigheart/wows-replay-assistant";
fn verified(raw: &[u8]) -> Result<Value> {
    let envelope: Value = serde_json::from_slice(raw).context("镜像清单格式错误")?;
    let body = envelope["payload"].as_str().context("缺少清单")?;
    let hex = envelope["signature"].as_str().context("缺少签名")?;
    ensure!(
        hex.len() == 128 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "签名格式错误"
    );
    let mut sig = [0u8; 64];
    for (i, b) in sig.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    let key = include_bytes!("../update-public.bin");
    let hash = Sha256::digest(body.as_bytes());
    // CNG 验证 P-256 签名，只有公钥随程序发布。
    unsafe {
        let mut alg = std::ptr::null_mut();
        let mut public = std::ptr::null_mut();
        ensure!(
            BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDSA_P256_ALGORITHM, std::ptr::null(), 0)
                >= 0,
            "无法启动签名校验"
        );
        let imported = BCryptImportKeyPair(
            alg,
            std::ptr::null_mut(),
            BCRYPT_ECCPUBLIC_BLOB,
            &mut public,
            key.as_ptr(),
            key.len() as u32,
            0,
        );
        let ok = if imported >= 0 {
            let result = BCryptVerifySignature(
                public,
                std::ptr::null(),
                hash.as_ptr(),
                32,
                sig.as_ptr(),
                64,
                0,
            );
            BCryptDestroyKey(public);
            result >= 0
        } else {
            false
        };
        BCryptCloseAlgorithmProvider(alg, 0);
        ensure!(ok, "镜像签名无效，已拒绝更新");
    }
    let doc: Value = serde_json::from_str(body)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let issued = doc["issued"].as_u64().context("缺少签发时间")?;
    let expires = doc["expires"].as_u64().context("缺少有效期")?;
    ensure!(
        doc["repo"] == REPO
            && doc["draft"] == false
            && issued <= now + 300
            && now < expires
            && expires <= issued.saturating_add(120 * 86400),
        "镜像清单已失效，请检查日期或使用 GitHub"
    );
    Ok(doc)
}

fn manifest() -> Result<Value> {
    let mut data = Vec::new();
    transfer(
        &format!("{ROOT}latest.json"),
        131072,
        false,
        false,
        &mut data,
    )
    .context("无法读取备用服务器版本清单")?;
    verified(&data)
}

pub(super) fn lookup(repo: &str, url: &str) -> Result<Value> {
    ensure!(
        env::var_os("WBR_OFFLINE").is_none(),
        "离线模式已关闭联网检查"
    );
    let mut data = Vec::new();
    let primary =
        transfer(url, 2097152, false, repo == REPO, &mut data).and_then(|_| available(repo, &data));
    if primary.is_ok() || repo != REPO {
        return primary;
    }
    let doc = manifest()?;
    let mut v = available(repo, &serde_json::to_vec(&[doc])?)?;
    v["via"] = json!("备用服务器");

    Ok(v)
}

fn matches(bytes: &[u8], r: &Value) -> bool {
    r["size"] == bytes.len() && r["digest"] == format!("{:x}", Sha256::digest(bytes))
}
pub(super) fn package(r: &Value, url: &str) -> Result<Vec<u8>> {
    let size = r["size"]
        .as_u64()
        .filter(|n| (1..=268435456).contains(n))
        .context("安装包大小无效")?;
    let version = r["version"].as_u64().context("缺少构建号")?;
    let mut data = Vec::new();
    let official = r["repo"] == REPO;
    let mut paths = vec![false];
    if official {
        paths.push(true);
    }
    for mirror in paths {
        set(json!({"message":"正在下载更新包…"}));
        let attempt = (|| -> Result<()> {
            let target = if mirror {
                ensure!(r["repo"] == REPO, "不支持此镜像");
                let doc = manifest()?;
                let a = &doc["assets"][0];
                ensure!(
                    doc["tag_name"] == r["tag"]
                        && a["name"] == format!("WBR-Local-D{version}.zip")
                        && a["digest"] == format!("sha256:{}", r["digest"].as_str().unwrap_or(""))
                        && a["size"] == size,
                    "备用服务器尚未同步该版本"
                );
                format!("{ROOT}WBR-Local-D{version}.zip")
            } else {
                url.to_owned()
            };
            let offset = data.len();
            #[cfg(test)]
            {
                println!("mirror={mirror} offset={offset}");
                if url.ends_with("/slow") && mirror {
                    assert!(offset > 0);
                }
            }
            let result = transfer(&target, size, true, official && !mirror, &mut data);
            if result.is_err() && offset > 0 && data.len() == offset {
                data.clear();
                transfer(&target, size, true, false, &mut data)?;
            } else {
                result?
            }
            if !matches(&data, r) {
                data.clear();
                bail!("下载校验失败")
            }
            Ok(())
        })();
        if attempt.is_ok() {
            return Ok(data);
        }
        if data.len() >= size as usize {
            data.clear()
        }
    }
    bail!("自动更新失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "需要正式只读镜像及本地故障注入服务"]
    fn failover() -> Result<()> {
        let primary = env::var("WBR_TEST_ORIGIN")?;
        ensure!(primary.starts_with("http://127.0.0.1:"), "测试仅限回环");
        let v = lookup(REPO, &format!("{primary}/offline"))?;
        assert_eq!(v["via"], "备用服务器");
        println!("offline check: {}", v["message"]);
        let start = std::time::Instant::now();
        let timed = lookup(REPO, &format!("{primary}/timeout"))?;
        assert_eq!(timed["via"], "备用服务器");
        assert!(start.elapsed().as_secs() >= 4);
        println!("timeout switching: {:?}", start.elapsed());
        let mut data = Vec::new();
        transfer(
            &format!("{ROOT}latest.json"),
            131072,
            false,
            false,
            &mut data,
        )?;
        let doc = verified(&data)?;
        let mut bad: Value = serde_json::from_slice(&data)?;
        bad["payload"] = json!("{}");
        assert!(verified(&serde_json::to_vec(&bad)?).is_err());
        let r = release_for(REPO, &doc, VERSION - 1)?;
        assert_eq!(r["version"], VERSION);
        let mut mismatch = r.clone();
        mismatch["digest"] = json!("0".repeat(64));
        assert!(package(&mismatch, &format!("{primary}/offline")).is_err());
        for route in ["offline", "slow"] {
            let start = std::time::Instant::now();
            let bytes = package(&r, &format!("{primary}/{route}"))?;
            assert!(matches(&bytes, &r));
            println!("{route}: {} bytes, {:?}", bytes.len(), start.elapsed());
            if route == "slow" {
                assert!(start.elapsed().as_secs() >= 14)
            }
        }
        Ok(())
    }
}
