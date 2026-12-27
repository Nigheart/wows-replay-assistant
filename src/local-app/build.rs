use std::{collections::BTreeMap, env, fs, path::PathBuf, process::Command};
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=wbr.ico");
    println!("cargo:rerun-if-changed=product.json");
    let product: serde_json::Value =
        serde_json::from_slice(&fs::read("product.json").unwrap()).unwrap();
    let name = product["name"].as_str().unwrap();
    let build = u16::try_from(product["build"].as_u64().unwrap()).unwrap();
    println!("cargo:rustc-env=WBR_NAME={name}");
    fs::write(
        out.join("version.rs"),
        format!("pub const VERSION:u64={build};"),
    )
    .unwrap();
    println!("cargo:rerun-if-changed=../../game-data/icons");
    println!("cargo:rerun-if-changed=../../game-data/terrain");
    let sdk = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join("Windows Kits/10/bin");
    let compiler = fs::read_dir(sdk)
        .unwrap()
        .flatten()
        .map(|f| f.path().join("x64/rc.exe"))
        .filter(|p| p.is_file())
        .max()
        .expect("需要 Windows SDK 的 rc.exe");
    let res = out.join("wbr.res");
    let rc = out.join("wbr.rc");
    fs::write(
        &rc,
        format!(
            r#"#pragma code_page(65001)
1 ICON "wbr.ico"
1 VERSIONINFO
 FILEVERSION 0,1,{build},0
 PRODUCTVERSION 0,1,{build},0
 FILEOS 0x40004
 FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "080404B0"
  BEGIN
   VALUE "ProductName", "{name}\0"
   VALUE "FileDescription", "{name}\0"
   VALUE "FileVersion", "0.1.{build}.0\0"
   VALUE "ProductVersion", "D{build}\0"
   VALUE "InternalName", "wbr-local\0"
   VALUE "OriginalFilename", "wbr-local.exe\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0804, 1200
 END
END
"#
        ),
    )
    .unwrap();
    assert!(
        Command::new(compiler)
            .args(["/nologo", "/fo"])
            .arg(&res)
            .arg(rc)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-arg={}", res.display());

    // 只读封装游戏资源。运行时不接受客户端指定的本机文件路径。
    let mut files = BTreeMap::new();
    for dir in [
        "roster-type-icons",
        "flags",
        "stats",
        "ship-icons",
        "ship-silhouettes",
        "achievement-icons",
        "plane-types",
        "ribbon-icons",
        "ribbon-icons/subribbons",
        "kill-icons",
        "consumable-icons",
        "terrain",
    ] {
        let base = if dir == "terrain" {
            "../../game-data"
        } else {
            "../../game-data/icons"
        };
        let ext = if dir == "ship-icons" { "svg" } else { "png" };
        if !PathBuf::from(base).join(dir).exists() {
            continue;
        }
        for entry in fs::read_dir(PathBuf::from(base).join(dir))
            .unwrap()
            .flatten()
        {
            if !entry.file_type().unwrap().is_file()
                || !entry.path().extension().is_some_and(|x| x == ext)
            {
                continue;
            }
            let file = entry.file_name().into_string().unwrap();
            let key = format!("{dir}/{file}").to_ascii_lowercase();
            files.insert(key, entry.path().canonicalize().unwrap());
        }
    }
    let mut code = String::from("static GAME: &[(&str,&[u8])]=&[\n");
    for (key, path) in files {
        code.push_str(&format!("({key:?},include_bytes!({path:?})),\n"))
    }
    code.push_str("];");
    fs::write(out.join("game.rs"), code).unwrap();
}
