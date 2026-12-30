use std::path::Path;

fn main() {
    // 保证 rust-embed 在编译期能找到前端产物目录；真实构建由 `pnpm -C web build` 覆盖
    let dist = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("web")
        .join("dist");
    if !dist.join("index.html").exists() {
        let _ = std::fs::create_dir_all(&dist);
        let _ = std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=\"utf-8\"><title>cloudBox</title><body>cloudBox 前端尚未构建</body>",
        );
    }
    println!("cargo:rerun-if-changed=../../web/dist");
}
