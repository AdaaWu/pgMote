//! 備份還原頁：工具狀態、建立備份、備份檔清單、上傳與還原

use crate::i18n::{t, tf, server_text};
use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, BackupFile, BackupRequest, DatabaseItem, Empty, Items, JobInfo, LinkInfo, RestoreRequest, ToolInfo,
};

use crate::{
    api,
    ctx::navigate,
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

#[component]
pub fn BackupsView() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let loaded = RwSignal::new(false);
    let tools = RwSignal::new(Vec::<ToolInfo>::new());
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let databases = RwSignal::new(Vec::<String>::new());
    let files = RwSignal::new(Vec::<BackupFile>::new());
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

    // 還原表單
    let restoring = RwSignal::new(None::<String>);
    let target_db = RwSignal::new(String::new());
    let clean = RwSignal::new(false);
    let restore_no_owner = RwSignal::new(false);
    let single = RwSignal::new(true);
    let deleting = RwSignal::new(None::<String>);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let uploading = RwSignal::new(false);

    let load_files = move || {
        spawn_local(async move {
            match api::poll::<Items<BackupFile>>("/api/backups").await {
                Ok(list) => files.set(list.items),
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
            let db = ws.preferred_db(&chosen).unwrap_or_default();
            database.set(db.clone());
            target_db.set(db);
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
        if id.is_empty() {
            return;
        }
        spawn_local(async move {
            if let Ok(list) = api::get::<Items<DatabaseItem>>(&format!("/api/links/{}/databases", api::enc(&id))).await {
                databases.set(list.items.into_iter().filter(|d| d.can_connect).map(|d| d.name).collect());
            }
        });
    });

    let started = move |job: JobInfo| notice.set(Some(tf("已在背景執行：{0}", &[&server_text(&job.title)])));

    let do_backup = move |_| {
        error.set(None);
        notice.set(None);
        let request = BackupRequest {
            scope: scope.get_untracked(),
            database: Some(database.get_untracked()).filter(|d| !d.is_empty()),
            format: format.get_untracked(),
            section: Some(section.get_untracked()),
            schemas: csv(&schemas.get_untracked()),
            tables: csv(&tables.get_untracked()),
            no_owner: no_owner.get_untracked(),
            no_privileges: no_privileges.get_untracked(),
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
        let Some(name) = restoring.get_untracked() else { return };
        let request = RestoreRequest {
            name,
            database: target_db.get_untracked(),
            clean: clean.get_untracked(),
            no_owner: restore_no_owner.get_untracked(),
            single_transaction: single.get_untracked(),
            section: None,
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
        let url = format!("/api/backups?name={}", api::enc(&file.name()));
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
                            links.get().into_iter().map(|l| view! { <option value=l.id.clone()>{l.name.clone()}</option> }).collect_view()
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
                        <option value="server">{t("整台伺服器")}</option>
                    </select>
                </label>
                <label class="field">
                    <span>{t("資料庫")}</span>
                    <select prop:value=move || database.get() on:change=move |e| database.set(event_target_value(&e))>
                        {move || databases.get().into_iter().map(|d| view! { <option value=d.clone()>{d.clone()}</option> }).collect_view()}
                    </select>
                </label>
                <label class="field">
                    <span>{t("格式")}</span>
                    <select prop:value=move || format.get() on:change=move |e| format.set(event_target_value(&e))>
                        <option value="custom">{t("自訂（可選擇性還原）")}</option>
                        <option value="plain">{t("純文字 SQL")}</option>
                        <option value="tar">"tar"</option>
                    </select>
                </label>
                <label class="field">
                    <span>{t("內容")}</span>
                    <select prop:value=move || section.get() on:change=move |e| section.set(event_target_value(&e))>
                        <option value="all">{t("結構與資料")}</option>
                        <option value="schema">{t("只有結構")}</option>
                        <option value="data">{t("只有資料")}</option>
                    </select>
                </label>
            </div>
            <details class="advanced">
                <summary>{t("只備份一部分、不含擁有者或權限")}</summary>
                {text_field(t("只含這些 schema（逗號分隔）"), schemas)}
                {text_field(t("只含這些資料表（逗號分隔）"), tables)}
                {check(t("不輸出擁有者"), no_owner)}
                " "
                {check(t("不輸出權限"), no_privileges)}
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
                            let found = tool.version.is_some();
                            // 版本字串開頭就是工具名稱，畫面上不重複
                            let version = tool.version.map(|v| v.trim_start_matches(tool.name.as_str()).trim().to_owned());
                            view! {
                                <li class:missing=!found>
                                    <Icon name=if found { "check" } else { "warn" } />
                                    {tool.name}
                                    <span class="muted">{version.unwrap_or_else(|| t("找不到，請在主機安裝 PostgreSQL 用戶端工具").to_owned())}</span>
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
                        <For each=move || files.get() key=|f| f.name.clone() let:file>
                            {
                                let name = file.name.clone();
                                let restore_name = name.clone();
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
                <Show when=move || files.with(Vec::is_empty)>
                    <p class="empty">{t("還沒有備份檔。建立一份，或上傳現成的備份檔。")}</p>
                </Show>
            </div>
            </section>
            </div>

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
                                            {move || databases.get().into_iter().map(|d| view! { <option value=d.clone()>{d.clone()}</option> }).collect_view()}
                                        </select>
                                    </label>
                                    {check(t("包在單一交易，出錯全部不寫入"), single)}
                                    {check(t("不還原擁有者"), restore_no_owner)}
                                    {check(t("先刪除同名物件（危險）"), clean)}
                                </div>
                                <p class="muted small">{t("純文字 SQL 備份會整份執行，不支援先刪除與不還原擁有者。")}</p>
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
