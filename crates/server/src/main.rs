use std::process::ExitCode;

use pgmote_server::config::Config;

fn fail(message: String) -> ExitCode {
    eprintln!("pgMote 無法啟動：{message}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        None => {}
        Some("--version") => {
            println!("pgmote {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("reset-admin") => {
            return match Config::load().and_then(|config| pgmote_server::reset_admin(&config)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => fail(message),
            };
        }
        Some("export-key") => {
            return match Config::load().and_then(|config| pgmote_server::export_key(&config)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => fail(message),
            };
        }
        Some("copy-store") => {
            return match Config::load().and_then(|config| pgmote_server::copy_store(&config)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => fail(message),
            };
        }
        Some(other) => {
            eprintln!("不認得的參數：{other}\n用法：pgmote [--version | reset-admin | export-key | copy-store]");
            return ExitCode::FAILURE;
        }
    }

    let config = match Config::load() {
        Ok(config) => config,
        Err(message) => return fail(message),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => return fail(error.to_string()),
    };
    match runtime.block_on(pgmote_server::run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => fail(message),
    }
}
