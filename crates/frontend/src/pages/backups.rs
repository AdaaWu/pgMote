//! 備份還原頁：工具狀態、建立備份、備份檔清單、上傳與還原

use crate::i18n::{t, tf, server_text};
use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, BackupFile, BackupRequest, DatabaseItem, Empty, FieldError, Items, JobInfo, LinkInfo, Permission, RestoreRequest,
    ToolInfo,
};

use crate::{
    api,
    ctx::{can, navigate},
    files::{self, FilePicker, Pick, Picked},
    guide::{PageGuide, BACKUPS},
    icons::Icon,
    ui::{ErrorBox, Modal, NeedLink, bytes, local_time},
    workspace::Ws,
};

fn csv(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn local(code: &str, message: &str) -> ApiError {
    ApiError { code: code.into(), message: message.into(), ..ApiError::default() }
}

/// 備份時不輸出的內容
const SKIP_FLAGS: &[(&str, &str)] = &[
    ("no-comments", "註解"),
    ("no-tablespaces", "表空間"),
    ("no-publications", "發布"),
    ("no-subscriptions", "訂閱"),
    ("no-security-labels", "安全標籤"),
    ("no-toast-compression", "欄位壓縮方式"),
    ("no-table-access-method", "資料表存取方法"),
    ("no-unlogged-table-data", "UNLOGGED 資料表的資料"),
    ("no-policies", "列層級安全原則（工具 18 起）"),
    ("no-statistics", "規劃器統計（工具 18 起）"),
    ("no-data", "資料（工具 18 起）"),
    ("no-schema", "結構（工具 18 起）"),
];
/// 備份檔裡的語句寫法
const STYLE_FLAGS: &[(&str, &str)] = &[
    ("inserts", "資料用 INSERT（還原較慢，可搬到其他資料庫）"),
    ("column-inserts", "INSERT 寫出欄位名稱"),
    ("on-conflict-do-nothing", "INSERT 遇到重複就略過（要搭配 INSERT）"),
    ("clean", "建立前先刪除同名物件（純文字與整台伺服器）"),
    ("if-exists", "刪除時不存在也不報錯（要搭配先刪除）"),
    ("quote-all-identifiers", "所有名稱都加引號"),
    ("disable-dollar-quoting", "函式本體改用一般引號"),
    ("disable-triggers", "載入資料時停用觸發器（只有資料時）"),
    ("load-via-partition-root", "分割表的資料從最上層資料表載入"),
    ("use-set-session-authorization", "用 SET SESSION AUTHORIZATION 設定擁有者"),
    ("statistics", "包含規劃器統計，還原後不必重新分析（工具 18 起）"),
    ("sequence-data", "只有結構時也輸出序列的目前值（工具 18 起）"),
];
/// 只有整台伺服器與全域物件的備份能用
const SERVER_FLAGS: &[(&str, &str)] = &[("no-role-passwords", "不含角色密碼（不是超級使用者時要勾）")];
/// 只有單一資料庫的備份能用
const DATABASE_FLAGS: &[(&str, &str)] = &[
    ("create", "包含建立資料庫的語句（純文字）"),
    ("blobs", "包含大型物件"),
    ("no-blobs", "不含大型物件"),
    ("enable-row-security", "遵守列層級安全，只備份看得到的列"),
];
const RESTORE_SKIP_FLAGS: &[(&str, &str)] = &[
    ("no-privileges", "權限"),
    ("no-comments", "註解"),
    ("no-tablespaces", "表空間"),
    ("no-publications", "發布"),
    ("no-subscriptions", "訂閱"),
    ("no-security-labels", "安全標籤"),
    ("no-table-access-method", "資料表存取方法"),
    ("no-data-for-failed-tables", "建立失敗的資料表的資料"),
    ("no-policies", "列層級安全原則（工具 18 起）"),
    ("no-statistics", "規劃器統計（工具 18 起）"),
    ("no-data", "資料（工具 18 起）"),
    ("no-schema", "結構（工具 18 起）"),
];
const RESTORE_STYLE_FLAGS: &[(&str, &str)] = &[
    ("create", "先建立備份檔裡的資料庫，再還原到那裡"),
    ("exit-on-error", "遇到第一個錯誤就停止"),
    ("disable-triggers", "載入資料時停用觸發器（只有資料時）"),
    ("enable-row-security", "載入資料時遵守列層級安全"),
    ("use-set-session-authorization", "用 SET SESSION AUTHORIZATION 設定擁有者"),
];
const SECTIONS: &[(&str, &str)] = &[
    ("all", "結構與資料"),
    ("schema", "只有結構"),
    ("data", "只有資料"),
    ("pre-data", "結構的前段：資料表、型別、函式"),
    ("pre-data,data", "結構的前段與資料"),
    ("post-data", "結構的後段：索引、約束、觸發器"),
    ("statistics", "只有規劃器統計（工具 18 起）"),
];

#[component]
fn Flags(list: &'static [(&'static str, &'static str)], chosen: RwSignal<Vec<String>>) -> impl IntoView {
    view! {
        <div class="flag-list">
            {list
                .iter()
                .map(|(flag, label)| {
                    view! {
                        <label class="check">
                            <input
                                type="checkbox"
                                prop:checked=move || chosen.with(|c| c.iter().any(|f| f == flag))
                                on:change=move |e| {
                                    let on = event_target_checked(&e);
                                    chosen.update(|c| {
                                        c.retain(|f| f != flag);
                                        if on {
                                            c.push((*flag).to_owned());
                                        }
                                    });
                                }
                            />
                            {t(label)}
                        </label>
                    }
                })
                .collect_view()}
        </div>
    }
}

fn sections() -> impl IntoView {
    SECTIONS.iter().map(|(value, label)| view! { <option value=*value>{t(label)}</option> }).collect_view()
}

/// 選填的整數；不是整數就指出欄位
fn whole(field: &str, value: RwSignal<String>) -> Result<Option<i64>, ApiError> {
    let text = value.get_untracked();
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(|_| ApiError {
        code: "validation_failed".into(),
        message: t("欄位格式不正確").into(),
        fields: vec![FieldError { field: field.into(), message: t("必須是整數").into() }],
        ..ApiError::default()
    })
}

fn filled(value: RwSignal<String>) -> Option<String> {
    Some(value.get_untracked().trim().to_owned()).filter(|v| !v.is_empty())
}

#[component]
pub fn BackupsView() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let loaded = RwSignal::new(false);
    let tools = RwSignal::new(Vec::<ToolInfo>::new());
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let databases = RwSignal::new(Vec::<String>::new());
    let backups = RwSignal::new(Vec::<BackupFile>::new());
    let error = RwSignal::new(None::<ApiError>);
    let notice = RwSignal::new(None::<String>);

    // 備份表單
    let link = RwSignal::new(String::new());
    let scope = RwSignal::new("database".to_owned());
    let database = RwSignal::new(String::new());
    let format = RwSignal::new("custom".to_owned());
    let section = RwSignal::new("all".to_owned());
    let schemas = RwSignal::new(String::new());
    let tables = RwSignal::new(String::new());
    let no_owner = RwSignal::new(false);
    let no_privileges = RwSignal::new(false);
    let flags = RwSignal::new(Vec::<String>::new());
    let field = || RwSignal::new(String::new());
    let (exclude_schemas, exclude_tables, exclude_table_data) = (field(), field(), field());
    let (role, encoding, compress, dump_jobs) = (field(), field(), field(), field());
    let exclude_databases = field();
    let with_children = RwSignal::new(false);
    let (rows_per_insert, lock_wait, float_digits) = (field(), field(), field());

    let folder = RwSignal::new("backups".to_owned());
    let picking = RwSignal::new(None::<&'static str>);

    // 還原表單
    let restoring = RwSignal::new(None::<String>);
    let target_db = RwSignal::new(String::new());
    let clean = RwSignal::new(false);
    let restore_no_owner = RwSignal::new(false);
    let single = RwSignal::new(true);
    let restore_flags = RwSignal::new(Vec::<String>::new());
    let restore_section = RwSignal::new("all".to_owned());
    let (restore_schemas, restore_exclude, restore_tables) = (field(), field(), field());
    let (restore_indexes, restore_functions, restore_triggers) = (field(), field(), field());
    let (restore_role, restore_jobs) = (field(), field());
    let deleting = RwSignal::new(None::<String>);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let uploading = RwSignal::new(false);

    let load_files = move || {
        spawn_local(async move {
            match api::poll::<Items<BackupFile>>("/api/backups").await {
                Ok(list) => backups.set(list.items),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    spawn_local(async move {
        if let Ok(list) = api::get::<Items<ToolInfo>>("/api/tools").await {
            tools.set(list.items);
        }
        if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
            let chosen = ws.preferred_link(&list.items);
            link.set(chosen);
            links.set(list.items);
        }
        loaded.set(true);
    });
    load_files();
    // 開著這頁時每 3 秒更新備份檔清單，背景備份完成就會出現
    let timer = set_interval_with_handle(load_files, std::time::Duration::from_secs(3)).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });

    // 換連線時重新讀資料庫清單
    Effect::new(move |_| {
        let id = link.get();
        databases.set(Vec::new());
        database.set(String::new());
        target_db.set(String::new());
        if id.is_empty() {
            return;
        }
        spawn_local(async move {
            if let Ok(list) = api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&id))).await {
                let names: Vec<String> = list.items.into_iter().filter(|d| d.can_connect).map(|d| d.name).collect();
                let wanted = ws.preferred_db(&id).filter(|name| names.contains(name));
                let name = wanted.or_else(|| names.first().cloned()).unwrap_or_default();
                database.set(name.clone());
                target_db.set(name);
                databases.set(names);
            }
        });
    });

    let started = move |job: JobInfo| notice.set(Some(tf("已在背景執行：{0}", &[&server_text(&job.title)])));

    let do_backup = move |_| {
        error.set(None);
        notice.set(None);
        let numbers = (|| {
            let format = format.get_untracked();
            let packed = matches!(format.as_str(), "custom" | "directory");
            Ok::<_, ApiError>((
                if packed { whole("compress", compress)? } else { None },
                if format == "directory" { whole("jobs", dump_jobs)? } else { None },
                whole("rows_per_insert", rows_per_insert)?,
                whole("lock_wait", lock_wait)?,
                whole("extra_float_digits", float_digits)?,
            ))
        })();
        let (level, jobs, rows, wait, digits) = match numbers {
            Ok(numbers) => numbers,
            Err(e) => return error.set(Some(e)),
        };
        let one = scope.get_untracked() == "database";
        // 換範圍後，只有單一資料庫能用的選項不送出
        let other = if one { SERVER_FLAGS } else { DATABASE_FLAGS };
        let usable = |flag: &String| !other.iter().any(|(name, _)| name == flag);
        let request = BackupRequest {
            scope: scope.get_untracked(),
            database: Some(database.get_untracked()).filter(|d| !d.is_empty()),
            format: format.get_untracked(),
            folder: Some(folder.get_untracked()),
            section: Some(section.get_untracked()),
            schemas: csv(&schemas.get_untracked()),
            tables: csv(&tables.get_untracked()),
            no_owner: no_owner.get_untracked(),
            no_privileges: no_privileges.get_untracked(),
            with_children: with_children.get_untracked(),
            exclude_databases: csv(&exclude_databases.get_untracked()),
            exclude_schemas: csv(&exclude_schemas.get_untracked()),
            exclude_tables: csv(&exclude_tables.get_untracked()),
            exclude_table_data: csv(&exclude_table_data.get_untracked()),
            flags: flags.get_untracked().into_iter().filter(usable).collect(),
            role: filled(role),
            encoding: filled(encoding),
            compress: level,
            jobs,
            rows_per_insert: rows,
            lock_wait: wait,
            extra_float_digits: digits,
        };
        let url = format!("/api/links/{}/backup", api::enc(&link.get_untracked()));
        spawn_local(async move {
            match api::post::<_, JobInfo>(&url, &request).await {
                Ok(job) => started(job),
                Err(e) => error.set(Some(e)),
            }
        });
    };

    let do_restore = move |_| {
        error.set(None);
        notice.set(None);
        let Some(file) = restoring.get_untracked() else { return };
        let jobs = match whole("jobs", restore_jobs) {
            Ok(jobs) => jobs,
            Err(e) => return error.set(Some(e)),
        };
        let request = RestoreRequest {
            file,
            database: target_db.get_untracked(),
            clean: clean.get_untracked(),
            no_owner: restore_no_owner.get_untracked(),
            single_transaction: single.get_untracked(),
            section: Some(restore_section.get_untracked()),
            schemas: csv(&restore_schemas.get_untracked()),
            exclude_schemas: csv(&restore_exclude.get_untracked()),
            tables: csv(&restore_tables.get_untracked()),
            indexes: csv(&restore_indexes.get_untracked()),
            // 函式的參數裡有逗號，所以一行一個
            functions: restore_functions
                .get_untracked()
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            triggers: csv(&restore_triggers.get_untracked()),
            flags: restore_flags.get_untracked(),
            role: filled(restore_role),
            jobs,
        };
        let url = format!("/api/links/{}/restore", api::enc(&link.get_untracked()));
        spawn_local(async move {
            match api::post::<_, JobInfo>(&url, &request).await {
                Ok(job) => {
                    restoring.set(None);
                    started(job);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    let do_delete = move |name: String| {
        spawn_local(async move {
            match api::delete::<Empty>(&format!("/api/backups/{}", api::enc(&name))).await {
                Ok(_) => deleting.set(None),
                Err(e) => error.set(Some(e)),
            }
            load_files();
        });
    };

    let do_upload = move |_| {
        error.set(None);
        let file = file_input.get().and_then(|input| input.files()).and_then(|files| files.get(0));
        let Some(file) = file else { return error.set(Some(local("no_file", t("請先選擇檔案")))) };
        let url = format!("/api/backups?name={}", api::enc(&files::clean(&file.name())));
        uploading.set(true);
        spawn_local(async move {
            let sent = match Request::post(&url).header("Content-Type", "application/octet-stream").body(file) {
                Ok(request) => request.send().await.ok(),
                Err(_) => None,
            };
            match sent {
                Some(response) if response.ok() => notice.set(Some(t("✓ 已上傳").into())),
                Some(response) => error.set(Some(api::error_of(response).await)),
                None => error.set(Some(local("network", t("無法連到 pgMote 伺服器")))),
            }
            uploading.set(false);
            load_files();
        });
    };

    let text_field = |label: &'static str, value: RwSignal<String>| {
        view! {
            <label class="field">
                <span>{label}</span>
                <input class="mono" prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
            </label>
        }
    };
    let check = |label: &'static str, value: RwSignal<bool>| {
        view! {
            <label class="check">
                <input type="checkbox" prop:checked=move || value.get() on:change=move |e| value.set(event_target_checked(&e)) />
                {label}
            </label>
        }
    };

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("備份與還原")}</h1><PageGuide guide=&BACKUPS /></div>
                <button class="btn" on:click=move |_| navigate("/jobs")>
                    <Icon name="jobs" />
                    {t("看執行進度")}
                </button>
            </header>
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            <Show when=move || loaded.get() && links.with(Vec::is_empty)>
                <NeedLink />
            </Show>

            <div class="backup-cols">
            <section class="panel" class:hidden=move || links.with(Vec::is_empty)>
            <h2 class="with-icon"><Icon name="backup" />{t("建立備份")}</h2>
            <div class="stack-form" data-tour="backups-form">
                <label class="field">
                    <span>{t("連線")}</span>
                    <select prop:value=move || link.get() on:change=move |e| link.set(event_target_value(&e))>
                        {move || {
                            links.get().into_iter().map(|l| view! { <option value=l.id.clone() selected=link.get_untracked() == l.id>{l.name.clone()}</option> }).collect_view()
                        }}
                    </select>
                </label>
                <label class="field">
                    <span>{t("範圍")}</span>
                    <select prop:value=move || scope.get() on:change=move |e| {
                        let value = event_target_value(&e);
                        if value != "database" {
                            format.set("plain".into());
                        }
                        scope.set(value);
                    }>
                        <option value="database">{t("單一資料庫")}</option>
                        <option value="globals">{t("全域物件（角色、表空間）")}</option>
                        <option value="roles">{t("只有角色")}</option>
                        <option value="tablespaces">{t("只有表空間")}</option>
                        <option value="server">{t("整台伺服器")}</option>
                    </select>
                </label>
                <label class="field">
                    <span>{t("資料庫")}</span>
                    <select prop:value=move || database.get() on:change=move |e| database.set(event_target_value(&e))>
                        {move || databases.get().into_iter().map(|d| view! { <option value=d.clone() selected=database.get_untracked() == d>{d.clone()}</option> }).collect_view()}
                    </select>
                </label>
                <label class="field">
                    <span>{t("格式")}</span>
                    <select prop:value=move || format.get() on:change=move |e| format.set(event_target_value(&e))>
                        <option value="custom">{t("自訂（可選擇性還原）")}</option>
                        <option value="plain">{t("純文字 SQL")}</option>
                        <option value="tar">"tar"</option>
                        <option value="directory">{t("目錄（可以同時備份多張資料表）")}</option>
                    </select>
                </label>
                <Show when=move || format.get() == "directory">
                    {text_field(t("同時備份幾張資料表（1 到 64，留空一次一張）"), dump_jobs)}
                </Show>
                <label class="field">
                    <span>{t("內容")}</span>
                    <select prop:value=move || section.get() on:change=move |e| section.set(event_target_value(&e))>
                        {sections()}
                    </select>
                </label>
                {can(Permission::Files)
                    .then(|| {
                        view! {
                            <div class="field">
                                <span>{t("存到")}</span>
                                <button class="btn pick-btn" type="button" data-tour="backups-folder" on:click=move |_| picking.set(Some("folder"))>
                                    <Icon name="folder" />
                                    <span>{move || files::shown(&folder.get())}</span>
                                </button>
                            </div>
                        }
                    })}
            </div>
            <Show when=move || format.get() == "directory">
                <p class="muted small">{t("會多開同樣數量的資料庫連線。備份在這裡是一個 .pgdir 項目，下載時打包成 tar；要搬到另一台 pgMote 還原請用自訂格式。")}</p>
            </Show>
            <Show when=move || folder.with(|f| f != "backups" && !f.starts_with("backups/"))>
                <p class="muted small">{t("存在這個資料夾的備份不會出現在備份檔清單，請到「我的檔案」頁看。")}</p>
            </Show>
            <details class="advanced">
                <summary>{t("只備份一部分")}</summary>
                <Show when=move || scope.get() == "database">
                    <div class="stack-form">
                        {text_field(t("只含這些 schema（逗號分隔）"), schemas)}
                        {text_field(t("只含這些資料表（逗號分隔）"), tables)}
                        {text_field(t("排除這些 schema（逗號分隔）"), exclude_schemas)}
                        {text_field(t("排除這些資料表（逗號分隔）"), exclude_tables)}
                        {text_field(t("這些資料表只留結構（逗號分隔）"), exclude_table_data)}
                    </div>
                    {check(t("資料表連同子資料表與分割區（工具 16 起）"), with_children)}
                </Show>
                <Show when=move || scope.get() == "server">
                    {text_field(t("略過這些資料庫（逗號分隔）"), exclude_databases)}
                </Show>
                <Show when=move || !matches!(scope.get().as_str(), "database" | "server")>
                    <p class="muted">{t("這個範圍沒有可以再縮小的項目")}</p>
                </Show>
            </details>
            <details class="advanced">
                <summary>{t("不輸出這些內容")}</summary>
                <div class="flag-list">
                    {check(t("擁有者"), no_owner)}
                    {check(t("權限"), no_privileges)}
                </div>
                <Flags list=SKIP_FLAGS chosen=flags />
            </details>
            <details class="advanced">
                <summary>{t("語句寫法與執行方式")}</summary>
                <Show when=move || scope.get() == "database" fallback=move || view! { <Flags list=SERVER_FLAGS chosen=flags /> }>
                    <Flags list=DATABASE_FLAGS chosen=flags />
                </Show>
                <Flags list=STYLE_FLAGS chosen=flags />
                <div class="stack-form">
                    {text_field(t("每個 INSERT 幾列（要搭配 INSERT）"), rows_per_insert)}
                    <Show when=move || matches!(format.get().as_str(), "custom" | "directory")>{text_field(t("壓縮程度（0 不壓縮到 9 最小）"), compress)}</Show>
                    {text_field(t("編碼，例如 UTF8（留空沿用資料庫）"), encoding)}
                    {text_field(t("用這個角色的權限執行（留空為連線的使用者）"), role)}
                    {text_field(t("等鎖最多幾秒（留空一直等）"), lock_wait)}
                    {text_field(t("浮點數多輸出幾位（-15 到 3）"), float_digits)}
                </div>
            </details>
            <div class="actions">
                <button class="btn primary" data-tour="backups-start" disabled=move || link.get().is_empty() on:click=do_backup>{t("開始備份")}</button>
            </div>
            <ul class="tool-list">
                {move || {
                    tools
                        .get()
                        .into_iter()
                        .map(|tool| {
                            let good = tool.version.is_some() && !tool.outdated;
                            // 版本字串開頭就是工具名稱，畫面上不重複
                            let version = tool.version.map(|v| v.trim_start_matches(tool.name.as_str()).trim().to_owned());
                            view! {
                                <li class:missing=!good>
                                    <Icon name=if good { "check" } else { "warn" } />
                                    {tool.name}
                                    <span class="muted">{version.unwrap_or_else(|| t("找不到，請在主機安裝 PostgreSQL 用戶端工具").to_owned())}</span>
                                    {tool.outdated.then(|| view! { <span class="muted">{t("這一版有安全漏洞，不能用來還原，請更新")}</span> })}
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
            </section>

            <section class="panel">
            <h2 class="with-icon"><Icon name="download" />{t("備份檔")}</h2>
            <div class="actions left">
                <input type="file" data-tour="backups-upload" node_ref=file_input />
                <button class="btn" disabled=move || uploading.get() on:click=do_upload>
                    {move || if uploading.get() { t("上傳中…") } else { t("上傳備份檔") }}
                </button>
                {can(Permission::Files)
                    .then(|| {
                        view! {
                            <button class="btn" on:click=move |_| picking.set(Some("file"))>
                                <Icon name="files" />
                                {t("從檔案空間選檔還原…")}
                            </button>
                        }
                    })}
            </div>
            <div class="table-wrap" data-tour="backups-files">
                <table class="data">
                    <thead>
                        <tr>
                            <th>{t("檔名")}</th>
                            <th>{t("大小")}</th>
                            <th>{t("時間")}</th>
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        <For each=move || backups.get() key=|f| f.name.clone() let:file>
                            {
                                let name = file.name.clone();
                                let restore_name = files::join("backups", &name);
                                let ask_name = name.clone();
                                let confirm_name = name.clone();
                                let is_deleting = name.clone();
                                view! {
                                    <tr>
                                        <td class="mono file-name">{name.clone()}</td>
                                        <td>{bytes(file.size as i64)}</td>
                                        <td class="mono">{local_time(&file.modified_at)}</td>
                                        <td class="row-actions">
                                            <a class="icon-btn" title=t("下載") aria-label=t("下載") href=format!("/api/backups/{}", api::enc(&name)) download=""><Icon name="download" /></a>
                                            <button class="btn small" on:click=move |_| {
                                                error.set(None);
                                                restoring.set(Some(restore_name.clone()));
                                            }>{t("還原…")}</button>
                                            {move || {
                                                if deleting.get().as_deref() == Some(is_deleting.as_str()) {
                                                    let confirm_name = confirm_name.clone();
                                                    view! {
                                                        <button class="btn small danger" on:click=move |_| do_delete(confirm_name.clone())>{t("確定刪除")}</button>
                                                        <button class="btn small" on:click=move |_| deleting.set(None)>{t("取消")}</button>
                                                    }
                                                        .into_any()
                                                } else {
                                                    let ask_name = ask_name.clone();
                                                    view! {
                                                        <button class="icon-btn" title=t("刪除") aria-label=t("刪除") on:click=move |_| deleting.set(Some(ask_name.clone()))><Icon name="trash" /></button>
                                                    }
                                                        .into_any()
                                                }
                                            }}
                                        </td>
                                    </tr>
                                }
                            }
                        </For>
                    </tbody>
                </table>
                <Show when=move || backups.with(Vec::is_empty)>
                    <p class="empty">{t("還沒有備份檔。建立一份，或上傳現成的備份檔。")}</p>
                </Show>
            </div>
            </section>
            </div>

            {move || {
                let close = move |()| picking.set(None);
                Some(match picking.get()? {
                    "folder" => {
                        let done = move |picked: Picked| {
                            folder.set(picked.path);
                            picking.set(None);
                        };
                        view! {
                            <FilePicker
                                title=t("備份檔要放在哪個資料夾")
                                action=t("選這個資料夾")
                                start=folder.get_untracked()
                                pick=Pick::Folder
                                on_pick=done
                                on_close=close
                            />
                        }
                            .into_any()
                    }
                    _ => {
                        let done = move |picked: Picked| {
                            picking.set(None);
                            error.set(None);
                            restoring.set(Some(picked.path));
                        };
                        view! {
                            <FilePicker
                                title=t("選擇要還原的備份檔")
                                action=t("選這個檔案")
                                pick=Pick::File { limit: None }
                                on_pick=done
                                on_close=close
                            />
                        }
                            .into_any()
                    }
                })
            }}
            {move || {
                restoring
                    .get()
                    .map(|name| {
                        view! {
                            <Modal title=t("還原備份檔") on_close=move |_| restoring.set(None)>
                                <p class="mono">{name.clone()}</p>
                                <div class="stack-form">
                                    <label class="field">
                                        <span>{t("還原到資料庫（用左邊選的連線）")}</span>
                                        <select prop:value=move || target_db.get() on:change=move |e| target_db.set(event_target_value(&e))>
                                            {move || databases.get().into_iter().map(|d| view! { <option value=d.clone() selected=target_db.get_untracked() == d>{d.clone()}</option> }).collect_view()}
                                        </select>
                                    </label>
                                    {check(t("包在單一交易，出錯全部不寫入"), single)}
                                    {check(t("不還原擁有者"), restore_no_owner)}
                                    {check(t("先刪除同名物件（危險）"), clean)}
                                </div>
                                <details class="advanced">
                                    <summary>{t("只還原一部分")}</summary>
                                    <div class="stack-form">
                                        <label class="field">
                                            <span>{t("內容")}</span>
                                            <select prop:value=move || restore_section.get() on:change=move |e| restore_section.set(event_target_value(&e))>
                                                {sections()}
                                            </select>
                                        </label>
                                        {text_field(t("只含這些 schema（逗號分隔）"), restore_schemas)}
                                        {text_field(t("排除這些 schema（逗號分隔）"), restore_exclude)}
                                        {text_field(t("只含這些資料表（逗號分隔）"), restore_tables)}
                                        {text_field(t("只含這些索引（逗號分隔）"), restore_indexes)}
                                        {text_field(t("只含這些觸發器（逗號分隔）"), restore_triggers)}
                                        <label class="field wide">
                                            <span>{t("只含這些函式（每行一個，要寫參數型別，例如 add(integer, integer)）")}</span>
                                            <textarea class="mono" rows="2" prop:value=move || restore_functions.get() on:input=move |e| restore_functions.set(event_target_value(&e))></textarea>
                                        </label>
                                    </div>
                                </details>
                                <details class="advanced">
                                    <summary>{t("不還原這些內容")}</summary>
                                    <Flags list=RESTORE_SKIP_FLAGS chosen=restore_flags />
                                </details>
                                <details class="advanced">
                                    <summary>{t("執行方式")}</summary>
                                    <Flags list=RESTORE_STYLE_FLAGS chosen=restore_flags />
                                    <div class="stack-form">
                                        {text_field(t("同時執行幾個工作（不能包在單一交易）"), restore_jobs)}
                                        {text_field(t("用這個角色的權限執行（留空為連線的使用者）"), restore_role)}
                                    </div>
                                </details>
                                <p class="muted small">{t("純文字 SQL 備份會整份執行，只能選要不要包在單一交易；整台伺服器的備份含建立資料庫，請不要勾單一交易。")}</p>
                                <ErrorBox error=error />
                            <div class="actions">
                                    <button class="btn" on:click=move |_| restoring.set(None)>{t("取消")}</button>
                                    <button class=move || if clean.get() { "btn danger" } else { "btn primary" } on:click=do_restore>
                                        {t("開始還原")}
                                    </button>
                                </div>
                            </Modal>
                        }
                    })
            }}
        </section>
    }
}
