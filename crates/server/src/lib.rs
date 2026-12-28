//! HTTP 伺服器、登入、本地儲存與靜態資源

mod accounts;
mod ai;
mod assets;
mod audit;
mod auth;
mod autostart;
mod backup;
mod batch;
mod browser;
mod clock;
mod cloud;
mod compare;
pub mod config;
mod conn_transfer;
mod connections;
mod console;
mod create;
mod crypto;
mod data;
mod db;
mod ddl_ops;
mod edb;
mod erd;
mod error;
mod external;
mod files;
mod groups;
mod guard;
mod hba_file;
mod hba_view;
mod history;
mod https;
mod jobs;
mod keyfile;
mod ldap;
mod links;
mod mail;
mod mfa;
mod monitor;
mod net;
mod oidc;
mod overview;
mod permissions;
mod preferences;
mod proxy_auth;
mod roles;
mod scheduler;
mod server_ops;
mod settings;
mod setup;
mod shares;
mod ssh;
mod ssh_remote;
mod state;
mod storage;
mod store_copy;
mod tabs;
mod debugger;
mod terminal;
mod transfer;
mod tunnel;
mod users;
mod wizard;

use std::{io::Write, time::Duration};

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, post, put},
};
use pgmote_shared::HealthResponse;

use crate::{auth::Auth, config::Config, error::ApiErr, net::ClientAddr, state::AppState, storage::Store};

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok".into(), version: env!("CARGO_PKG_VERSION").into() })
}

async fn api_not_found() -> ApiErr {
    ApiErr::not_found()
}

/// 組出完整的路由
fn app(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/auth/state", get(auth::state_handler))
        .route("/auth/setup", post(auth::setup))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/mfa", post(auth::mfa_login))
        .route("/auth/mfa/send", post(auth::mfa_send))
        .route("/auth/providers", get(auth::providers))
        .route("/auth/oidc/start", get(oidc::start))
        .route("/auth/oidc/callback", get(oidc::callback))
        .route("/auth/ldap", post(ldap::login))
        .route("/auth/proxy", get(proxy_auth::login))
        .route("/auth/test", post(ldap::test))
        .route("/me/mfa", get(mfa::status))
        .route("/me/mfa/totp", post(mfa::totp_start).delete(mfa::totp_remove))
        .route("/me/mfa/totp/verify", post(mfa::totp_verify))
        .route("/me/mfa/email", post(mfa::email::start).delete(mfa::email_remove))
        .route("/me/mfa/email/verify", post(mfa::email::verify))
        .route("/audit", get(audit::list))
        .route("/users", get(users::list).post(users::create))
        .route("/users/{id}", put(users::update).delete(users::delete))
        .route("/users/{id}/password", post(users::reset_password))
        .route("/roles", get(roles::list).post(roles::create))
        .route("/roles/{id}", put(roles::update).delete(roles::delete))
        .route("/compare", post(compare::run))
        .route("/preferences", get(preferences::get).put(preferences::put))
        .route("/history", get(history::list).delete(history::clear))
        .route("/snippets", get(history::snippets).post(history::create_snippet))
        .route("/snippets/{id}", put(history::update_snippet).delete(history::delete_snippet))
        .route("/connections", get(connections::list).post(connections::create))
        .route("/connections/test", post(connections::test))
        .route("/connections/export", get(conn_transfer::export))
        .route("/connections/import", post(conn_transfer::import))
        .route("/batch", post(batch::run))
        .route("/connections/{id}", put(connections::update).delete(connections::delete))
        .route("/connections/{id}/meta", put(connections::set_meta))
        .route("/connections/{id}/shares", get(shares::list).put(shares::put))
        .route("/connections/{id}/owner", put(shares::transfer))
        .route("/connections/{id}/my-credentials", put(shares::my_credentials))
        .route("/groups", get(groups::list).post(groups::create))
        .route("/groups/{id}", put(groups::update).delete(groups::delete))
        .route("/connections/{id}/ssh", get(ssh::get).put(ssh::put).delete(ssh::delete))
        .route("/connections/{id}/ssh/probe", post(ssh::probe))
        .route("/connections/{id}/ssh/trust", post(ssh::trust))
        .route("/links/{lid}/remote/{file}", get(ssh_remote::read))
        .route("/links/{lid}/remote/{file}/preview", post(ssh_remote::preview))
        .route("/links/{lid}/remote/{file}/apply", post(ssh_remote::apply))
        .route("/links", get(links::list).post(links::open))
        .route("/links/{lid}", delete(links::close))
        .route("/links/{lid}/databases", get(browser::databases))
        .route("/links/{lid}/roles", get(browser::roles))
        .route("/links/{lid}/shown", put(browser::set_shown))
        .route("/links/{lid}/db/{db}/schemas", get(browser::schemas))
        .route("/links/{lid}/db/{db}/schemas/{oid}/objects", get(browser::objects))
        .route("/links/{lid}/db/{db}/tables/{oid}/indexes", get(browser::indexes))
        .route("/links/{lid}/db/{db}/objects/{kind}/{oid}/definition", get(browser::definition))
        .route("/links/{lid}/db/{db}/objects/{kind}/{oid}/dependencies", get(browser::dependencies))
        .route("/links/{lid}/db/{db}/objects/{kind}/{oid}/stats", get(browser::object_stats))
        .route("/links/{lid}/db/{db}/objects/{kind}/{oid}/script", get(browser::object_script))
        .route("/links/{lid}/db/{db}/tables/{oid}/count", post(browser::row_count))
        .route("/links/{lid}/db/{db}/search", get(browser::search))
        .route("/links/{lid}/db/{db}/completion", get(browser::completion))
        .route("/links/{lid}/db/{db}/tables/{oid}/rows", post(data::rows))
        .route("/links/{lid}/db/{db}/tables/{oid}/edits", post(data::edits))
        .route("/links/{lid}/db/{db}/editable", post(data::editable))
        .route("/links/{lid}/db/{db}/create/preview", post(create::preview))
        .route("/links/{lid}/db/{db}/create/apply", post(create::apply))
        .route("/links/{lid}/db/{db}/tables/{oid}/export", get(transfer::export).post(transfer::export_to_file))
        .route("/links/{lid}/db/{db}/tables/{oid}/import", post(transfer::import))
        .route("/links/{lid}/db/{db}/query-exports", post(transfer::prepare_query_export))
        .route("/query-exports/{id}", get(transfer::query_export))
        .route("/links/{lid}/db/{db}/erd", get(erd::model))
        .route("/links/{lid}/db/{db}/erd/sql", post(erd::sql))
        .route("/links/{lid}/db/{db}/erd/apply", post(erd::apply))
        .route("/links/{lid}/db/{db}/overview", get(overview::database))
        .route("/links/{lid}/db/{db}/counts", get(overview::counts))
        .route("/links/{lid}/db/{db}/tables/{oid}/profile", get(overview::profile))
        .route("/links/{lid}/db/{db}/list", get(ddl_ops::list))
        .route("/links/{lid}/db/{db}/ddl/preview", post(ddl_ops::preview))
        .route("/links/{lid}/db/{db}/ddl/apply", post(ddl_ops::apply))
        .route("/links/{lid}/db/{db}/ddl/job", post(jobs::start_ddl))
        .route("/jobs", get(jobs::list))
        .route("/terminals", get(terminal::api::list))
        .route("/links/{lid}/terminals", post(terminal::api::open))
        .route("/terminals/{id}/output", get(terminal::api::output))
        .route("/terminals/{id}/input", post(terminal::api::input))
        .route("/terminals/{id}", delete(terminal::api::close))
        .route("/links/{lid}/db/{db}/debugger/status", get(debugger::api::status))
        .route("/links/{lid}/db/{db}/debug", post(debugger::api::open))
        .route("/debug", get(debugger::api::list))
        .route("/debug/{id}", get(debugger::api::state).delete(debugger::api::close))
        .route("/debug/{id}/command", post(debugger::api::command))
        .route("/files", get(files::api::list).delete(files::api::remove))
        .route("/files/download", get(files::api::download))
        .route("/files/upload", post(files::api::upload))
        .route("/files/mkdir", post(files::api::mkdir))
        .route("/files/rename", post(files::api::rename))
        .route("/tools", get(backup::tools))
        .route("/backups", get(backup::list).post(backup::upload))
        .route("/backups/{name}", get(backup::download).delete(backup::remove))
        .route("/links/{lid}/backup", post(backup::backup))
        .route("/links/{lid}/restore", post(backup::restore))
        .route("/jobs/{id}", get(jobs::detail).delete(jobs::remove))
        .route("/jobs/{id}/cancel", post(jobs::cancel))
        .route("/ai/settings", get(ai::api::settings).put(ai::api::save_settings))
        .route("/links/{lid}/db/{db}/ai/sql", post(ai::api::sql))
        .route("/links/{lid}/db/{db}/ai/run", post(ai::api::run))
        .route("/links/{lid}/db/{db}/ai/explain", post(ai::api::explain))
        .route("/links/{lid}/db/{db}/ai/report", post(ai::api::report))
        .route("/cloud/accounts", get(cloud::api::accounts).post(cloud::api::add_account))
        .route("/cloud/accounts/{id}", delete(cloud::api::remove_account))
        .route("/cloud/accounts/{id}/instances", get(cloud::api::instances))
        .route("/cloud/accounts/{id}/import", post(cloud::api::import))
        .route("/cloud/accounts/{id}/options", get(cloud::api::options))
        .route("/cloud/accounts/{id}/deploy", post(cloud::api::deploy))
        .route("/cloud/accounts/{id}/allow-ip", post(cloud::api::allow_ip))
        .route("/cloud/my-ip", get(cloud::api::my_ip))
        .route("/links/{lid}/edb/statement", post(edb::statement))
        .route("/links/{lid}/db/{db}/packages/{oid}/members", get(edb::members))
        .route("/links/{lid}/db/{db}/scheduler", get(scheduler::status))
        .route("/links/{lid}/db/{db}/agent/jobs", get(scheduler::jobs).post(scheduler::create_job))
        .route(
            "/links/{lid}/db/{db}/agent/jobs/{id}",
            get(scheduler::job).put(scheduler::update_job).delete(scheduler::delete_job),
        )
        .route("/links/{lid}/db/{db}/agent/jobs/{id}/run", post(scheduler::run_job))
        .route("/links/{lid}/db/{db}/agent/jobs/{id}/runs", get(scheduler::job_runs))
        .route("/links/{lid}/db/{db}/timetable/chains", get(scheduler::chains).post(scheduler::create_chain))
        .route("/links/{lid}/db/{db}/timetable/chains/{id}", delete(scheduler::delete_chain))
        .route("/links/{lid}/db/{db}/timetable/chains/{id}/runs", get(scheduler::chain_runs))
        .route("/links/{lid}/db/{db}/timetable/chains/{id}/{action}", post(scheduler::control_chain))
        .route("/links/{lid}/db/{db}/dbms-scheduler/status", get(edb::scheduler_status))
        .route("/links/{lid}/db/{db}/dbms-scheduler", get(edb::scheduler))
        .route("/links/{lid}/db/{db}/dbms-scheduler/runs", get(edb::scheduler_runs))
        .route("/links/{lid}/pgd/status", get(edb::pgd_status))
        .route("/links/{lid}/pgd/groups", get(edb::pgd_groups))
        .route("/links/{lid}/pgd/nodes", get(edb::pgd_nodes))
        .route("/links/{lid}/pgd/replication", get(edb::pgd_replication))
        .route("/links/{lid}/monitor/stats", get(monitor::stats))
        .route("/links/{lid}/monitor/activity", get(monitor::activity))
        .route("/links/{lid}/monitor/sessions/{pid}/{action}", post(monitor::signal))
        .route("/links/{lid}/monitor/log", get(monitor::log))
        .route("/links/{lid}/monitor/replication", get(monitor::replication))
        .route("/links/{lid}/server/status", get(server_ops::status))
        .route("/links/{lid}/server/reload", post(server_ops::reload))
        .route("/links/{lid}/server/restore-point", post(server_ops::restore_point))
        .route("/links/{lid}/server/replay", post(server_ops::replay))
        .route("/links/{lid}/server/password", post(server_ops::password))
        .route("/links/{lid}/settings", get(settings::list))
        .route("/links/{lid}/settings/preview", post(settings::preview))
        .route("/links/{lid}/settings/apply", post(settings::apply))
        .route("/links/{lid}/hba", get(hba_view::list))
        .route("/links/{lid}/hba/file", get(hba_file::file))
        .route("/links/{lid}/hba/preview", post(hba_file::preview))
        .route("/links/{lid}/hba/apply", post(hba_file::apply_rules))
        .route("/links/{lid}/hba/insert", post(hba_file::insert))
        .route("/links/{lid}/wizard/preview", post(wizard::preview))
        .route("/links/{lid}/wizard/apply", post(wizard::apply))
        .route("/links/{lid}/tabs", post(tabs::open))
        .route("/tabs", get(tabs::list))
        .route("/tabs/{tid}", delete(tabs::close))
        .route("/tabs/{tid}/execute", post(tabs::execute))
        .route("/tabs/{tid}/cancel", post(tabs::cancel))
        .route("/tabs/{tid}/explain", post(tabs::explain))
        .route("/tabs/{tid}/tx", post(tabs::tx))
        .route("/tabs/{tid}/notifications", get(tabs::notifications))
        .route("/tabs/{tid}/autocommit", put(tabs::autocommit))
        .fallback(api_not_found);

    Router::new()
        .nest("/api", api)
        .fallback(assets::static_asset)
        .layer(DefaultBodyLimit::max(state.config.request_body_limit))
        .layer(middleware::from_fn_with_state(state.clone(), guard::guard))
        .with_state(state)
}

fn needs_setup(store: &Store) -> Result<bool, String> {
    store.call_blocking(|conn| accounts::needs_setup(conn)).map_err(|e| format!("讀不到本地儲存：{e}"))
}

/// 程序內的定時工作
fn spawn_background(state: AppState) {
    let sweeper = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let mut busy = sweeper.jobs.busy_owners();
            busy.extend(sweeper.tabs.busy_owners());
            let expired = sweeper.auth().sweep(&sweeper.config, &busy);
            sweeper.sessions_ended(&expired);
            sweeper.links.reap();
        }
    });

    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(24 * 3600));
        loop {
            tick.tick().await;
            audit::purge(&state.store, state.config.audit_retention_days).await;
        }
    });
}

/// 啟動伺服器
pub async fn run(config: Config) -> Result<(), String> {
    config::refuse_root()?;
    let store = Store::open(&config)?;
    let file_dek = keyfile::load(&config, &store)?;
    external::warn_unknown_roles(&config, &store)?;
    let auth = Auth::new(needs_setup(&store)?, file_dek);
    let acceptor = net::tls_acceptor(&config)?;

    let listener =
        tokio::net::TcpListener::bind(config.bind).await.map_err(|e| format!("無法監聽 {}：{e}", config.bind))?;
    let scheme = if acceptor.is_some() { "https" } else { "http" };
    println!("pgMote 監聽於 {scheme}://{}", config.bind);
    #[cfg(debug_assertions)]
    if auth::dev_password(&config).is_some() {
        println!("⚠ 開發模式：這台主機上的瀏覽器不用輸入密碼就會登入");
    }
    if let Some(code) = auth.setup_code() {
        let grouped = code.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>();
        println!("尚未設定管理員。請開啟上方網址，輸入這組一次性設定碼：\n\n    {}\n", grouped.join("-"));
    }

    files::prepare(&config, &store)?;
    let state = AppState::new(config, store, auth, assets::inline_script_hashes())?;
    spawn_background(state.clone());

    let incoming = net::Incoming::spawn(listener, acceptor).map_err(|e| e.to_string())?;
    axum::serve(incoming, app(state).into_make_service_with_connect_info::<ClientAddr>())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}

pub use autostart::command as autostart;
pub use console::{usage, use_system_language};
pub use keyfile::export as export_key;
pub use setup::run as setup;
pub use store_copy::run as copy_store;

/// 清掉 admin 的密碼；沒有別人解得開資料金鑰時，一併清除已存密文
pub fn reset_admin(config: &Config) -> Result<(), String> {
    config::refuse_root()?;
    let store = Store::open(config)?;
    let key_file = config.key_file && keyfile::exists(&config.data_dir);

    println!("這個動作會：");
    println!("  - 清掉 admin 的密碼與兩階段驗證並恢復成啟用中的管理員，下次啟動重新走首次設定");
    if key_file {
        println!("  - 已儲存的密碼由金鑰檔解開，全部保留");
    } else {
        println!("  - 沒有其他帳號時，清除所有已儲存的連線密碼、用戶端私鑰與 SSH 憑證，之後要重新輸入");
        println!("  - 有其他帳號時，已儲存的密碼保留；等其他帳號登入後，admin 再登入一次就能使用");
    }
    println!("其他帳號、連線設定與稽核紀錄都會保留。請先停止執行中的 pgMote。");
    print!("輸入 yes 確認：");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|e| e.to_string())?;
    if answer.trim() != "yes" {
        println!("已取消。");
        return Ok(());
    }

    let cleared = store
        .call_blocking(|conn| {
            let tx = conn.transaction()?;
            let cleared = accounts::reset_admin(&tx, key_file)?;
            audit::insert(&tx, "auth.reset", true, "local", None, None, None)?;
            tx.commit()?;
            Ok(cleared)
        })
        .map_err(|e| format!("重設失敗：{e}"))?;

    println!("已重設。下次啟動會顯示新的設定碼。");
    if cleared {
        println!("已儲存的密碼與憑證都已清除。");
    }
    Ok(())
}
