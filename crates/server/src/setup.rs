//! 終端機的設定精靈：管理員、PostgreSQL 連線、開機自動執行

use pgmote_core::connect;
use pgmote_ops::doctor;
use pgmote_shared::{ConnectionInput, Diagnosis, Permission};

use crate::{
    accounts, audit,
    auth::{self, Account, Auth},
    autostart::{self, Status},
    config::{self, Config},
    connections,
    console::{self, ask_or, ask_password, choose, confirm, message, t, tf},
    error::ApiErr,
    keyfile, needs_setup, preferences,
    state::AppState,
    storage::Store,
};

const LOCAL: &str = "local";
const PASSWORD_TRIES: usize = 3;

/// 欄位錯誤列出每一項，其他的用訊息
fn explain(error: ApiErr) -> String {
    let body = error.body;
    if body.fields.is_empty() {
        return message(&body.message);
    }
    body.fields.iter().map(|field| message(&field.message)).collect::<Vec<_>>().join("\n  ")
}

fn step(number: usize, title: &str) {
    println!("\n[{number}/3] {title}\n");
}

fn pick_language() -> Result<String, String> {
    let all = console::languages();
    let system = console::system_language(&all);
    if all.is_empty() {
        return Ok(system);
    }
    let default = all.iter().position(|language| language.code == system).unwrap_or(0);
    let names = all.iter().map(|language| language.name.as_str()).collect::<Vec<_>>();
    let picked = choose("語言 / Language", &names, default)?;
    Ok(all[picked].code.clone())
}

async fn create_admin(state: &AppState, language: String) -> Result<Account, String> {
    println!("{}", tf("登入網頁用的帳號是 {0}，請設定密碼（12 字元以上，輸入時不會顯示）。", &[&accounts::ADMIN]));
    let verified = loop {
        let password = ask_password(&format!("{}: ", t("密碼")))?;
        if let Err(error) = auth::validate_password("password", &password) {
            println!("  {}", explain(error));
            continue;
        }
        if ask_password(&format!("{}: ", t("再輸入一次")))? != password {
            println!("  {}", t("兩次輸入的密碼不同，請重新輸入"));
            continue;
        }
        break auth::create_admin(state, password).await.map_err(explain)?;
    };
    let account = auth::adopt(state, verified);
    let id = account.id;
    let save = move |conn: &mut crate::db::Connection| {
        preferences::set_language(conn, id, &language)?;
        audit::insert(conn, "auth.setup", true, LOCAL, Some(accounts::ADMIN), None, None)
    };
    state.store.call(save).await.map_err(|e| e.to_string())?;
    println!("  {}", t("管理員已設定"));
    Ok(account)
}

async fn sign_in(state: &AppState) -> Result<Account, String> {
    println!("{}", t("管理員已經設定過。新增連線前請先登入，密碼會用來加密要存的資料庫密碼。"));
    for _ in 0..PASSWORD_TRIES {
        let username = ask_or(t("帳號"), accounts::ADMIN)?;
        let password = ask_password(&format!("{}: ", t("密碼")))?;
        let Some(verified) = auth::unlock(state, username, password).await.map_err(explain)? else {
            println!("  {}", t("帳號或密碼不正確"));
            continue;
        };
        let account = auth::adopt(state, verified);
        if account.must_change_password {
            return Err(t("這個帳號要先在網頁變更密碼").into());
        }
        account.require(Permission::ConnectionsManage).map_err(explain)?;
        connections::dek(state).map_err(|_| t("這個帳號重設後還沒有拿到資料金鑰，請改用其他本地帳號"))?;
        return Ok(account);
    }
    Err(t("密碼錯誤次數過多，已停止").into())
}

/// 詢問連線內容，預設值是上一次輸入的
fn ask_connection(last: &ConnectionInput) -> Result<ConnectionInput, String> {
    let host = ask_or(t("主機"), &last.host)?;
    let port = loop {
        match ask_or(t("埠號"), &last.port.to_string())?.parse::<u16>() {
            Ok(port) if port > 0 => break i64::from(port),
            _ => println!("  {}", t("埠號必須在 1 到 65535 之間")),
        }
    };
    let database = ask_or(t("資料庫"), &last.database)?;
    let username = ask_or(t("使用者"), &last.username)?;
    let hint = if last.password.is_some() { t("密碼（直接按 Enter 沿用剛才的）") } else { t("密碼（留空表示每次連線再問）") };
    let typed = Some(ask_password(&format!("{hint}: "))?).filter(|password| !password.is_empty());
    let password = typed.map(|password| password.to_string()).or_else(|| last.password.clone());
    Ok(ConnectionInput {
        host,
        port,
        database,
        username,
        password_mode: if password.is_some() { "stored" } else { "prompt" }.into(),
        password,
        ssl_mode: "prefer".into(),
        ..ConnectionInput::default()
    })
}

fn show(diagnosis: &Diagnosis) {
    println!("  {}", tf("連不上：{0}", &[&message(&diagnosis.message)]));
    if let Some(detail) = &diagnosis.server_message {
        println!("  {}", tf("伺服器訊息：{0}", &[detail]));
    }
    for step in &diagnosis.steps {
        println!("    - {}", message(step));
    }
    if let Some(rule) = &diagnosis.suggested_rule {
        println!("    pg_hba.conf: {rule}");
    }
}

fn is_local(host: &str) -> bool {
    host.starts_with('/') || host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// 實際連一次，回傳連不連得上
async fn try_connect(account: &Account, input: &ConnectionInput) -> Result<bool, ApiErr> {
    let resolved = connections::resolve_input(account, input.clone(), false).await?;
    println!("  {}", t("連線測試中…"));
    match connect::connect(&resolved.params).await {
        Ok(connected) => {
            println!("  {}", tf("連線成功：PostgreSQL {0}", &[&connected.server_version]));
            if !connected.tls && !is_local(&input.host) {
                println!("  {}", t("提醒：這條連線沒有加密，可以在網頁的連線設定改 TLS 模式"));
            }
            Ok(true)
        }
        Err(failure) => {
            show(&doctor::diagnose(&failure, &resolved.params));
            Ok(false)
        }
    }
}

async fn save_connection(state: &AppState, account: &Account, mut input: ConnectionInput) -> Result<(), String> {
    let suggested = format!("{}@{}", input.database, input.host);
    loop {
        input.name = ask_or(t("連線名稱"), &suggested)?;
        let saved = match connections::prepare_new(account, input.clone()) {
            Ok(checked) => connections::store_new(state, account.id, checked).await,
            Err(error) => Err(error),
        };
        match saved {
            Ok(info) => {
                let (user, name) = (account.username.clone(), info.name.clone());
                let log = move |conn: &mut crate::db::Connection| {
                    audit::insert(conn, "connection.created", true, LOCAL, Some(&user), Some(&name), None)
                };
                state.store.call(log).await.map_err(|e| e.to_string())?;
                println!("  {}", tf("已儲存連線：{0}", &[&info.name]));
                return Ok(());
            }
            Err(error) if error.status.is_client_error() => println!("  {}", explain(error)),
            Err(error) => return Err(explain(error)),
        }
    }
}

async fn add_connection(state: &AppState, account: &Account) -> Result<(), String> {
    println!("{}", t("填入 PostgreSQL 的位置，直接按 Enter 使用括號裡的預設值。"));
    let mut input = ConnectionInput {
        host: "localhost".into(),
        port: 5432,
        database: "postgres".into(),
        username: "postgres".into(),
        ..ConnectionInput::default()
    };
    loop {
        input = ask_connection(&input)?;
        match try_connect(account, &input).await {
            Ok(true) => break,
            Ok(false) => {
                let options = [t("重新輸入"), t("照樣儲存，之後再處理"), t("不新增連線")];
                match choose(t("接下來"), &options, 0)? {
                    0 => {}
                    1 => break,
                    _ => return Ok(()),
                }
            }
            Err(error) => println!("  {}", explain(error)),
        }
    }
    save_connection(state, account, input).await
}

/// 管理員與連線；結束後放開本地儲存，讓背景的 pgMote 可以使用
async fn first_steps(config: &Config, language: String) -> Result<(), String> {
    let store = Store::open(config)?;
    let unset = needs_setup(&store)?;
    if unset && autostart::listening(config) {
        return Err(format!("{} 已經有程式在用。如果是還沒設定的 pgMote，請先停止它再執行設定", config.bind));
    }
    let key = keyfile::load(config, &store)?;
    let state = AppState::new(config.clone(), store, Auth::new(unset, key), String::new())?;

    step(1, t("管理員"));
    if unset {
        let account = create_admin(&state, language).await?;
        step(2, t("PostgreSQL 連線"));
        return add_connection(&state, &account).await;
    }
    println!("{}", t("管理員已經設定過，略過。"));
    step(2, t("PostgreSQL 連線"));
    if !confirm(t("要再新增一條連線嗎？"), false)? {
        return Ok(());
    }
    let account = sign_in(&state).await?;
    add_connection(&state, &account).await
}

/// 回傳 pgMote 現在有沒有在執行
fn autostart_step(config: &Config) -> Result<bool, String> {
    let running = autostart::listening(config);
    if let Err(reason) = autostart::supported() {
        println!("{}", message(&reason));
        return Ok(running);
    }
    let status = autostart::status()?;
    if status == Status::Running {
        println!("{}", status.describe());
        return Ok(running);
    }
    if running {
        println!("{}", t("pgMote 正在執行。要改成自動執行，請先停止它，再執行 pgmote autostart on"));
        return Ok(true);
    }
    if !confirm(t("要在開機後自動執行 pgMote 嗎？"), true)? {
        return Ok(false);
    }
    match autostart::enable(config) {
        Ok(()) => {
            println!("  {}", t("已在背景啟動。要關閉請執行 pgmote autostart off"));
            Ok(true)
        }
        Err(error) => {
            println!("  {}", message(&error));
            Ok(false)
        }
    }
}

fn wizard(config: &Config) -> Result<(), String> {
    config::refuse_root()?;
    if !console::is_interactive() {
        return Err("設定精靈要在終端機執行".into());
    }
    println!("pgMote {}\n", env!("CARGO_PKG_VERSION"));
    let language = pick_language()?;
    console::use_language(&language);
    println!("\n{}", tf("資料會存在：{0}", &[&config.data_dir.display()]));

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(first_steps(config, language))?;
    drop(runtime);

    step(3, t("開機自動執行"));
    let running = autostart_step(config)?;

    println!("\n{}\n", t("設定完成"));
    if !running {
        println!("  {}", t("啟動：執行 pgmote，視窗要保持開啟"));
    }
    println!("  {}", tf("網址：{0}", &[&autostart::url(config)]));
    println!("  {}", tf("帳號：{0}", &[&accounts::ADMIN]));
    Ok(())
}

pub fn run(config: &Config) -> Result<(), String> {
    wizard(config).map_err(|error| message(&error))
}
