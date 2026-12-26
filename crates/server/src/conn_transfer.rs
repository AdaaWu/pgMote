//! 連線清單的匯出與匯入：pgAdmin 的 servers.json 與 pgMote 自己的格式，都不含密碼與私鑰

use std::collections::HashMap;

use axum::{
    Extension, Json,
    extract::{Query, State},
    http::header,
    response::{IntoResponse, Response},
};
use pgmote_shared::{CONNECTION_COLORS, ConnectionInfo, ConnectionInput, ImportNote, ImportReport, Permission};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    audit,
    auth::{Account, Actor},
    connections::{self, Row},
    error::{ApiErr, ApiJson, ApiResult},
    groups, ssh,
    state::AppState,
};

const IMPORT_LIMIT: usize = 500;
/// pgAdmin 規定每台伺服器都要有分組，這是它的預設分組
const PGADMIN_GROUP: &str = "Servers";
const TAG_COLOR: &str = "#7a7a86";

#[derive(Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    format: String,
    /// 以逗號分隔的連線編號，沒給就是全部
    ids: Option<String>,
}

fn hex(color: &str) -> Option<&'static str> {
    CONNECTION_COLORS.iter().find(|(name, _)| *name == color).map(|(_, hex)| *hex)
}

/// 找最接近的顏色；不是 #rrggbb 就當作沒設定
fn nearest_color(text: &str) -> Option<String> {
    let rgb = |text: &str| {
        let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
        let value = i64::from_str_radix(digits, 16).ok()?;
        Some([value >> 16, (value >> 8) & 255, value & 255])
    };
    let wanted = rgb(text)?;
    let distance = |hex: &str| {
        rgb(hex).map_or(i64::MAX, |known| known.iter().zip(wanted).map(|(a, b)| (a - b) * (a - b)).sum::<i64>())
    };
    CONNECTION_COLORS.iter().min_by_key(|(_, hex)| distance(hex)).map(|(name, _)| (*name).to_owned())
}

/// 去掉沒有值的欄位
fn compact(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, compact(value)))
                .filter(|(_, value)| match value {
                    Value::Null => false,
                    Value::String(text) => !text.is_empty(),
                    Value::Array(items) => !items.is_empty(),
                    Value::Object(map) => !map.is_empty(),
                    _ => true,
                })
                .collect(),
        ),
        other => other,
    }
}

fn to_pgadmin(info: &ConnectionInfo, group: Option<&String>, ssh: Option<&ssh::SshInfo>) -> Value {
    let extra = &info.extra;
    let options = extra.params.iter().map(|param| {
        let escaped =
            param.chars().flat_map(|c| (c == '\\' || c.is_whitespace()).then_some('\\').into_iter().chain([c]));
        format!("-c {}", escaped.collect::<String>())
    });
    let tunnel = ssh.filter(|_| info.ssh_tunnel);
    compact(json!({
        "Name": info.name,
        "Group": group.map_or(PGADMIN_GROUP, String::as_str),
        "Host": info.host,
        "Port": (info.port != 0).then_some(info.port),
        "MaintenanceDB": if info.database.is_empty() { "postgres" } else { info.database.as_str() },
        "Username": info.username,
        "Role": extra.role,
        "Service": extra.service_name,
        "BGColor": info.meta.color.as_deref().and_then(hex),
        "Tags": info.meta.tags.iter().map(|tag| json!({ "text": tag, "color": TAG_COLOR })).collect::<Vec<_>>(),
        "PostConnectionSQL": extra.on_connect_sql,
        "ConnectionParameters": {
            "sslmode": info.ssl_mode,
            "connect_timeout": extra.connect_timeout,
            "passfile": info.passfile_path,
            "options": options.collect::<Vec<_>>().join(" "),
        },
        "UseSSHTunnel": tunnel.map(|_| 1),
        "TunnelHost": tunnel.map(|ssh| if ssh.host.is_empty() { info.host.as_str() } else { ssh.host.as_str() }),
        "TunnelPort": tunnel.map(|ssh| ssh.port),
        "TunnelUsername": tunnel.map(|ssh| ssh.username.as_str()),
        "TunnelAuthentication": tunnel.map(|ssh| u8::from(ssh.auth == "key")),
    }))
}

fn to_pgmote(info: ConnectionInfo, group: Option<&String>, ssh: Option<&ssh::SshInfo>) -> Value {
    compact(json!({
        "name": info.name,
        "group": group,
        "tags": info.meta.tags,
        "color": info.meta.color,
        "host": info.host,
        "port": info.port,
        "database": info.database,
        "username": info.username,
        "password_mode": info.password_mode,
        "passfile_path": info.passfile_path,
        "ssl_mode": info.ssl_mode,
        "ssl_root_cert": info.ssl_root_cert,
        "ssl_client_cert": info.ssl_client_cert,
        "service_file": info.extra.service_file,
        "service_name": info.extra.service_name,
        "connect_timeout": info.extra.connect_timeout,
        "role": info.extra.role,
        "params": info.extra.params,
        "on_connect_sql": info.extra.on_connect_sql,
        "ssh": ssh.map(|ssh| json!({
            "host": ssh.host, "port": ssh.port, "username": ssh.username, "auth": ssh.auth, "tunnel": info.ssh_tunnel,
        })),
    }))
}

pub async fn export(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    Query(query): Query<ExportQuery>,
) -> ApiResult<Response> {
    let pgadmin = match query.format.as_str() {
        "pgadmin" => true,
        "pgmote" => false,
        _ => return Err(ApiErr::field("format", "必須是 pgadmin 或 pgmote")),
    };
    let ids = match &query.ids {
        Some(text) => Some(
            text.split(',')
                .map(|id| id.trim().parse::<i64>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| ApiErr::field("ids", "必須是以逗號分隔的連線編號"))?,
        ),
        None => None,
    };
    let (rows, names) = state
        .store
        .call(move |conn| {
            let names = groups::all(conn, account.id)?.into_iter().map(|g| (g.id, g.name)).collect::<HashMap<_, _>>();
            Ok((connections::mine(conn, account.id)?, names))
        })
        .await?;
    let rows = rows.into_iter().filter(|row| ids.as_ref().is_none_or(|ids| ids.contains(&row.info.id)));

    let mut entries = Vec::new();
    for Row { info, .. } in rows {
        let ssh = ssh::load(&state, info.id).await?.map(|profile| ssh::info(&profile));
        let group = info.meta.group_id.and_then(|id| names.get(&id));
        entries.push(if pgadmin { to_pgadmin(&info, group, ssh.as_ref()) } else { to_pgmote(info, group, ssh.as_ref()) });
    }
    let count = entries.len();
    let (name, content) = if pgadmin {
        let servers =
            entries.into_iter().enumerate().map(|(at, entry)| ((at + 1).to_string(), entry)).collect::<Map<_, _>>();
        ("servers.json", json!({ "Servers": servers }))
    } else {
        ("pgmote-connections.json", json!({ "pgmote": 1, "connections": entries }))
    };
    let body = serde_json::to_string_pretty(&content).map_err(ApiErr::internal)?;
    audit::record(&state, "connection.exported", true, who, None, Some(format!("{name} · {count}"))).await;
    let headers = [
        (header::CONTENT_TYPE, "application/json".to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
    ];
    Ok((headers, body).into_response())
}

/// 從檔案讀出的一筆連線
struct Parsed {
    input: ConnectionInput,
    group: Option<String>,
    /// 認得但帶不進來，或不認得的欄位
    ignored: Vec<String>,
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// 沒有實際內容的設定不必列在報告
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.is_empty(),
        Value::Number(number) => number.as_i64() == Some(0),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Bool(true) => false,
    }
}

/// 沒處理到的欄位記進 ignored
fn leftovers(map: &Map<String, Value>, used: &[&str], prefix: &str, ignored: &mut Vec<String>) {
    let rest = map.iter().filter(|(key, value)| !used.contains(&key.as_str()) && !is_blank(value));
    ignored.extend(rest.map(|(key, _)| format!("{prefix}{key}")));
}

/// 主機上的檔案要有權限才能用；帶不進來就改成每次輸入密碼
fn use_passfile(input: &mut ConnectionInput, path: Option<String>, account: &Account, ignored: &mut Vec<String>) {
    let Some(path) = path else { return };
    if account.can(Permission::HostFiles) && path.starts_with('/') {
        input.password_mode = "passfile".into();
        input.passfile_path = Some(path);
    } else {
        ignored.push("passfile".into());
    }
}

fn from_pgadmin(server: &Map<String, Value>, account: &Account) -> Parsed {
    let mut ignored = Vec::new();
    let empty = Map::new();
    let libpq = server.get("ConnectionParameters").and_then(Value::as_object).unwrap_or(&empty);
    // 舊版把 libpq 參數放在外層
    let param = |inner: &str, outer: &str| libpq.get(inner).or_else(|| server.get(outer));
    let host = text(server.get("Host"));
    let address = text(param("hostaddr", "HostAddr"));
    if host.is_some() && address.is_some() {
        ignored.push("HostAddr".into());
    }
    let mut input = ConnectionInput {
        name: text(server.get("Name")).unwrap_or_default(),
        host: host.or(address).unwrap_or_default(),
        port: server.get("Port").and_then(Value::as_i64).unwrap_or(0),
        database: text(server.get("MaintenanceDB")).unwrap_or_default(),
        username: text(server.get("Username")).or_else(|| text(server.get("SharedUsername"))).unwrap_or_default(),
        password_mode: "prompt".into(),
        ssl_mode: match text(param("sslmode", "SSLMode")) {
            Some(mode) if mode != "allow" => mode,
            _ => "prefer".into(),
        },
        ..ConnectionInput::default()
    };
    let timeout = param("connect_timeout", "Timeout");
    let timeout = timeout.and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|text| text.parse().ok())));
    input.extra.connect_timeout = timeout.filter(|seconds| *seconds > 0);
    input.extra.role = text(server.get("Role"));
    input.extra.service_name = text(server.get("Service"));
    input.extra.on_connect_sql = text(server.get("PostConnectionSQL"));
    input.meta.color = text(server.get("BGColor")).and_then(|color| nearest_color(&color));
    let tags = server.get("Tags").and_then(Value::as_array).into_iter().flatten();
    input.meta.tags = tags.filter_map(|tag| text(tag.get("text"))).collect();
    use_passfile(&mut input, text(param("passfile", "PassFile")), account, &mut ignored);

    let used = [
        "Name", "Group", "Host", "HostAddr", "Port", "MaintenanceDB", "Username", "SharedUsername", "Role", "Service",
        "PostConnectionSQL", "BGColor", "Tags", "ConnectionParameters", "SSLMode", "Timeout", "PassFile",
    ];
    leftovers(server, &used, "", &mut ignored);
    leftovers(libpq, &["hostaddr", "sslmode", "connect_timeout", "passfile"], "ConnectionParameters.", &mut ignored);
    // 用帳號密碼登入是預設值，不算沒帶進來
    ignored.retain(|key| key != "AuthMethod" || text(server.get("AuthMethod")).as_deref() != Some("password"));
    let group = text(server.get("Group")).filter(|group| group != PGADMIN_GROUP);
    Parsed { input, group, ignored }
}

fn from_pgmote(entry: &Map<String, Value>, account: &Account) -> Parsed {
    let mut ignored = Vec::new();
    let list = |key: &str| {
        let items = entry.get(key).and_then(Value::as_array).into_iter().flatten();
        items.filter_map(|item| text(Some(item))).collect::<Vec<_>>()
    };
    let mut input = ConnectionInput {
        name: text(entry.get("name")).unwrap_or_default(),
        host: text(entry.get("host")).unwrap_or_default(),
        port: entry.get("port").and_then(Value::as_i64).unwrap_or(0),
        database: text(entry.get("database")).unwrap_or_default(),
        username: text(entry.get("username")).unwrap_or_default(),
        password_mode: "prompt".into(),
        ssl_mode: text(entry.get("ssl_mode")).unwrap_or_else(|| "prefer".into()),
        ssl_root_cert: text(entry.get("ssl_root_cert")),
        ..ConnectionInput::default()
    };
    input.extra.service_file = text(entry.get("service_file"));
    input.extra.service_name = text(entry.get("service_name"));
    input.extra.connect_timeout = entry.get("connect_timeout").and_then(Value::as_i64);
    input.extra.role = text(entry.get("role"));
    input.extra.params = list("params");
    input.extra.on_connect_sql = text(entry.get("on_connect_sql"));
    input.meta.tags = list("tags");
    input.meta.color = text(entry.get("color"));
    use_passfile(&mut input, text(entry.get("passfile_path")), account, &mut ignored);

    // 用戶端憑證沒有私鑰就不能用，SSH 沒有憑證也一樣，都要重新設定
    let used = [
        "name", "group", "tags", "color", "host", "port", "database", "username", "password_mode", "passfile_path",
        "ssl_mode", "ssl_root_cert", "service_file", "service_name", "connect_timeout", "role", "params",
        "on_connect_sql",
    ];
    leftovers(entry, &used, "", &mut ignored);
    Parsed { input, group: text(entry.get("group")), ignored }
}

fn parse(content: &Value, account: &Account) -> ApiResult<Vec<Parsed>> {
    let unsupported = || ApiErr::field("file", "看不懂這個檔案：要是 pgAdmin 的 servers.json 或 pgMote 匯出的檔案");
    let entries = if let Some(servers) = content.get("Servers").and_then(Value::as_object) {
        servers.values().map(|entry| entry.as_object().map(|map| from_pgadmin(map, account))).collect::<Option<Vec<_>>>()
    } else if content.get("pgmote").and_then(Value::as_i64) == Some(1) {
        let items = content.get("connections").and_then(Value::as_array).ok_or_else(unsupported)?;
        items.iter().map(|entry| entry.as_object().map(|map| from_pgmote(map, account))).collect::<Option<Vec<_>>>()
    } else {
        None
    };
    let entries = entries.ok_or_else(unsupported)?;
    if entries.is_empty() {
        return Err(ApiErr::field("file", "檔案裡沒有連線"));
    }
    if entries.len() > IMPORT_LIMIT {
        return Err(ApiErr::field("file", "一次最多匯入 500 條連線"));
    }
    Ok(entries)
}

/// 略過的原因只取第一個，已經足夠找到要改的地方
fn first_reason(error: ApiErr) -> String {
    let body = *error.body;
    body.fields.into_iter().next().map_or(body.message, |field| field.message)
}

pub async fn import(
    State(state): State<AppState>,
    Extension(who): Extension<Actor>,
    Extension(account): Extension<Account>,
    ApiJson(content): ApiJson<Value>,
) -> ApiResult<Json<ImportReport>> {
    let key = state.auth().dek().ok_or_else(ApiErr::vault_locked)?;
    let mut report = ImportReport::default();
    let mut ready = Vec::new();
    for entry in parse(&content, &account)? {
        let name = entry.input.name.clone();
        match connections::prepare_new(&account, entry.input) {
            Ok(input) => ready.push(Parsed { input, ..entry }),
            Err(error) => report.skipped.push(ImportNote { name, reason: first_reason(error) }),
        }
    }

    let owner = account.id;
    let report = state
        .store
        .call(move |conn| {
            let tx = conn.transaction()?;
            for Parsed { mut input, group, ignored } in ready {
                let taken = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM connections WHERE owner_user_id = ?1 AND name = ?2)",
                    params![owner, input.name],
                    |row| row.get::<_, bool>(0),
                )?;
                if taken {
                    report.skipped.push(ImportNote { name: input.name, reason: "已經有同名的連線設定".into() });
                    continue;
                }
                let group = group.map(|name| name.chars().filter(|c| !c.is_control()).take(64).collect::<String>());
                input.meta.group_id = group.map(|name| groups::find_or_create(&tx, owner, &name)).transpose()?;
                connections::insert(&tx, &key, owner, &input)?;
                if !ignored.is_empty() {
                    report.ignored.push(ImportNote { name: input.name.clone(), reason: ignored.join(", ") });
                }
                report.created.push(input.name);
            }
            tx.commit()?;
            Ok(report)
        })
        .await?;
    let target = format!("{} / {}", report.created.len(), report.created.len() + report.skipped.len());
    audit::record(&state, "connection.imported", true, who, None, Some(target)).await;
    Ok(Json(report))
}
