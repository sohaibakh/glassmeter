use std::path::Path;

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            walk(&p, base, out);
        } else {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('/', "\\");
            out.push((rel, p.canonicalize().unwrap().display().to_string()));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/app.ico");
    println!("cargo:rerun-if-changed=res/GlassmeterTap.dll");
    println!("cargo:rerun-if-changed=skins");
    println!("cargo::rustc-check-cfg=cfg(has_tap)");
    if Path::new("res/GlassmeterTap.dll").exists() {
        println!("cargo:rustc-cfg=has_tap");
    }
    // The sample skins, built into the exe and copied out on first start.
    let mut files = Vec::new();
    walk(Path::new("skins"), Path::new("skins"), &mut files);
    let mut code = String::from("pub static SAMPLES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in files {
        code.push_str(&format!("    ({rel:?}, include_bytes!({abs:?})),\n"));
    }
    code.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("samples.rs"), code).unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("res/app.rc", ["glassmeter"], embed_resource::NONE).manifest_required().unwrap();
    }
}
