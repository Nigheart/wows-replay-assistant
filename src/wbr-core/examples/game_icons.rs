use std::{fs, io::Read, path::Path};
use wowsunpack::{data::Version, game_data};
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let version = Version::from_client_exe(&args[2]);
    let vfs = game_data::load_game_resources(Path::new(&args[1]), &version)
        .map_err(|_| anyhow::anyhow!("无法打开游戏目录"))?
        .vfs;
    let out = Path::new(".scratch/gui");
    for p in vfs.join("gui")?.walk_dir()? {
        let p = p?;
        let name = p.as_str().trim_start_matches('/');
        if !name.ends_with(".png") && !name.ends_with(".svg") {
            continue;
        }
        println!("{name}");
        if args.iter().skip(3).any(|prefix| name.starts_with(prefix))
            && !name.contains("..")
            && !name.contains([':', '\\'])
        {
            let dest = out.join(name);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut buf = vec![];
            p.open_file()?.read_to_end(&mut buf)?;
            fs::write(dest, buf)?;
        }
    }
    Ok(())
}
