use std::process::ExitCode;

use pgmote_server::config::Config;

fn fail(message: String) -> ExitCode {
    eprintln!("pgMote 無法啟動：{message}");
    ExitCode::FAILURE
}

fn command(work: impl FnOnce(&Config) -> Result<(), String>) -> ExitCode {
    match Config::load().and_then(|config| work(&config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("\n{message}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        None => {}
        Some("--version") => {
            println!("pgmote {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("setup") => return command(pgmote_server::setup),
        Some("autostart") => {
            pgmote_server::use_system_language();
            return command(|config| pgmote_server::autostart(config, args.get(1).map(String::as_str)));
        }
        Some("reset-admin") => return command(pgmote_server::reset_admin),
        Some("export-key") => return command(pgmote_server::export_key),
        Some("copy-store") => return command(pgmote_server::copy_store),
        Some("--help" | "-h" | "help") => {
            pgmote_server::use_system_language();
            println!("{}", pgmote_server::usage());
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            pgmote_server::use_system_language();
            eprintln!("{other}?\n\n{}", pgmote_server::usage());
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
