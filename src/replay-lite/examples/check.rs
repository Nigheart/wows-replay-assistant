fn main() {
    for p in std::env::args().skip(1) {
        let bytes = std::fs::read(p).unwrap();
        match replay_lite::parse(&bytes) {
            Ok(v) => println!(
                "{}",
                serde_json::json!([
                    v["build"],
                    v["state"],
                    v["party"],
                    v["result"],
                    v["dmg"],
                    v["kills"],
                    v["xp"],
                    v["reason"],
                    v["fleet"].as_array().map(Vec::len)
                ])
            ),
            Err(_) => println!("[]"),
        }
    }
}
