//! Embed only public Vite artifacts. No directory is opened by an HTTP request.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn collect(root: &Path, dir: &Path, assets: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if linked(&meta) || path.file_name().unwrap().to_string_lossy().starts_with('.') {
            continue;
        }
        if meta.is_dir() {
            collect(root, &path, assets)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let name = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
            if name == "index.html"
            || matches!(
                ext,
                "js" | "mjs"
                    | "webmanifest"
                    | "css"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "otf"
                    | "png"
                    | "webp"
                    | "avif"
                    | "ico"
                    | "svg"
                    | "jpg"
                    | "jpeg"
                    | "gif"
            )
        {
            assets.push((name, path));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=../web/dist");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = web.join("dist");
    let mut assets = Vec::new();
    if web.try_exists()?
        && !linked(&fs::symlink_metadata(&web)?)
        && dist.try_exists()?
        && !linked(&fs::symlink_metadata(&dist)?)
    {
        collect(&dist, &dist, &mut assets)?;
    }
    if !assets.iter().any(|(name, _)| name == "index.html") {
        let fallback = out.join("index.html");
        fs::write(
            &fallback,
            concat!(
                "<!doctype html><html lang=en><meta charset=utf-8><title>Nyoru</title>",
                "<h1>Nyoru</h1><p>The web UI was not built. Build apps/web, then rebuild nyorud.</p></html>"
            ),
        )?;
        assets = vec![("index.html".into(), fallback)];
    }
    assets.sort();
    let mut code = String::from("fn asset(name: &str) -> Option<&'static [u8]> { match name {\n");
    for (name, path) in assets {
        code.push_str(&format!("{name:?} => Some(include_bytes!({path:?})),\n"));
    }
    code.push_str("_ => None } }\n");
    fs::write(out.join("assets.rs"), code)
}
