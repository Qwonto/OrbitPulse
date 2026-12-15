use std::{env, fs, path::Path};
fn walk(root: &Path, dir: &Path, out: &mut String) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        let t = e.file_type().unwrap();
        if t.is_dir() {
            walk(root, &p, out);
        } else if t.is_file() {
            let path = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let mime = match p.extension().and_then(|v| v.to_str()).unwrap_or("") {
                "html" => "text/html; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "js" => "text/javascript; charset=utf-8",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "woff2" => "font/woff2",
                "json" => "application/json",
                "txt" => "text/plain; charset=utf-8",
                _ => continue,
            };
            out.push_str(&format!(
                "{:?} => Some(({:?},include_bytes!({:?}))),\n",
                format!("/{path}"),
                mime,
                p
            ));
        }
    }
}
fn main() {
    println!("cargo:rerun-if-changed=web");
    println!("cargo:rerun-if-changed=assets/orbit-pulse.ico");
    embed_windows_icon();
    let root = fs::canonicalize("web").unwrap();
    let mut out = String::from(
        "fn asset(path:&str) -> Option<(&'static str,&'static [u8])> { match path {\n",
    );
    walk(&root, &root, &mut out);
    if root.join("index.html").is_file() {
        out.push_str(&format!(
            "\"/\" => Some((\"text/html; charset=utf-8\",include_bytes!({:?}))),\n",
            root.join("index.html")
        ));
    }
    out.push_str("_=>None,}}\n");
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("embedded.rs"),
        out,
    )
    .unwrap();
}

fn embed_windows_icon() {
    if env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-gnu") {
        return;
    }
    let out = std::path::PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR missing"));
    let icon = fs::canonicalize("assets/orbit-pulse.ico").expect("icon missing");
    let script = out.join("orbit-pulse.rc");
    let object = out.join("orbit-pulse-icon.o");
    fs::write(
        &script,
        format!("1 ICON \"{}\"\n", icon.to_string_lossy().replace('\\', "/")),
    )
    .expect("write resources");
    let tool = env::var_os("WINDRES").unwrap_or_else(|| "x86_64-w64-mingw32-windres".into());
    let mut windres = std::process::Command::new(tool);
    if let Some(cc) = env::var_os("CC_x86_64_pc_windows_gnu")
        .or_else(|| env::var_os("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER"))
    {
        windres.arg("--preprocessor").arg(cc).args([
            "--preprocessor-arg=-E",
            "--preprocessor-arg=-xc",
            "--preprocessor-arg=-DRC_INVOKED",
        ]);
    }
    match windres
        .arg("-O")
        .arg("coff")
        .arg(&script)
        .arg(&object)
        .status()
    {
        Ok(status) if status.success() => println!("cargo:rustc-link-arg={}", object.display()),
        Ok(status) => panic!("resource compiler failed: {status}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("cargo:warning=windres not installed; using default taskbar icon")
        }
        Err(e) => panic!("resource compiler unavailable: {e}"),
    }
}
