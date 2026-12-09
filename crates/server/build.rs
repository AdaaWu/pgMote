use std::{env, fs, path::Path};

fn main() {
    // 前端尚未建置時先建立空目錄，讓內嵌資源的巨集可以編譯
    let dist = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../frontend/dist");
    fs::create_dir_all(&dist).unwrap();
    println!("cargo:rerun-if-changed=../frontend/dist");
}
