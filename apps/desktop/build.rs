fn main() {
    // Re-embed the web bundle even if only Vite's output changed.
    println!("cargo:rerun-if-changed=../web/dist");
    println!("cargo:rerun-if-changed=icons/nyoru.ico");
    tauri_build::build()
}
