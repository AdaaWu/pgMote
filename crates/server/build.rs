use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=web");
    if Path::new("web/index.html").exists() {
        return;
    }
    // 開發時可以先不建前端；發行版沒有前端就不能用
    if env::var("PROFILE").unwrap() == "release" {
        panic!("前端還沒建置，請先執行：cd crates/frontend && trunk build --release");
    }
    fs::create_dir_all("web").unwrap();
}
