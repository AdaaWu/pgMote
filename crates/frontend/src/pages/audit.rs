//! 稽核紀錄頁

use crate::i18n::t;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, AuditEntry, AuditPage};

use crate::{
    api,
    guide::{PageGuide, AUDIT},
    ui::{ErrorBox, local_time},
};

const EVENTS: &[(&str, &str)] = &[
    ("", "全部事件"),
    ("auth.setup", "設定管理員"),
    ("auth.login", "登入"),
    ("auth.logout", "登出"),
    ("auth.locked", "位址被鎖定"),
    ("auth.password_changed", "變更密碼"),
    ("auth.reset", "重設管理員"),
    ("auth.key_exported", "匯出金鑰檔"),
    ("store.copied", "把設定資料複製到外部資料庫"),
    ("auth.mfa", "輸入驗證碼"),
    ("mfa.enabled", "啟用兩階段驗證"),
    ("mfa.removed", "移除兩階段驗證"),
    ("user.created", "新增帳號"),
    ("user.updated", "修改帳號"),
    ("user.password_reset", "重設帳號密碼"),
    ("user.deleted", "刪除帳號"),
    ("role.created", "新增角色"),
    ("role.updated", "修改角色"),
    ("role.deleted", "刪除角色"),
    ("connection.created", "新增連線設定"),
    ("connection.updated", "修改連線設定"),
    ("connection.deleted", "刪除連線設定"),
    ("connection.shared", "變更連線的共用對象"),
    ("connection.transferred", "轉移連線的擁有權"),
    ("connection.exported", "匯出連線清單"),
    ("connection.imported", "匯入連線清單"),
    ("batch.run", "批次測試或查詢"),
    ("link.opened", "開啟連線"),
    ("sql.statement", "結構變更或刪除語句"),
    ("wizard.applied", "精靈執行語句"),
    ("ddl.changed", "物件操作"),
    ("data.imported", "匯入資料"),
    ("data.exported", "匯出資料"),
    ("backup.created", "建立備份"),
    ("backup.restored", "還原備份"),
    ("backup.deleted", "刪除備份檔"),
    ("file.renamed", "改名或搬移檔案"),
    ("file.deleted", "刪除檔案"),
    ("settings.changed", "伺服器參數"),
    ("session.cancelled", "取消 session 語句"),
    ("session.terminated", "終止 session"),
    ("server.reloaded", "重載設定"),
    ("server.restore_point", "建立還原點"),
    ("server.replay", "暫停或恢復重播"),
    ("server.password_changed", "變更連線角色密碼"),
    ("ssh.profile_changed", "變更 SSH 設定"),
    ("ssh.host_trusted", "確認 SSH 主機金鑰"),
    ("ssh.host_mismatch", "SSH 主機金鑰不符"),
    ("ssh.file_applied", "套用遠端設定檔"),
    ("ai.request", "送出內容給 AI 服務"),
    ("ai.settings", "變更 AI 設定"),
    ("cloud.account", "新增雲端帳戶"),
    ("cloud.account_deleted", "刪除雲端帳戶"),
    ("cloud.imported", "匯入雲端執行個體"),
    ("cloud.deployed", "部署雲端執行個體"),
    ("cloud.allow_ip", "允許位址連入雲端執行個體"),
    ("schedule.created", "建立排程工作"),
    ("schedule.updated", "修改排程工作"),
    ("schedule.deleted", "刪除排程工作"),
    ("schedule.run", "立即執行排程工作"),
    ("ssh.file_restored", "遠端設定檔套用失敗後還原"),
];

fn event_label(code: &str) -> &str {
    EVENTS.iter().find(|(key, _)| *key == code).map(|(_, label)| t(label)).unwrap_or(code)
}

#[component]
pub fn AuditView() -> impl IntoView {
    let entries = RwSignal::new(Vec::<AuditEntry>::new());
    let next = RwSignal::new(None::<i64>);
    let event = RwSignal::new(String::new());
    let username = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let load = move |before: Option<i64>| {
        busy.set(true);
        let mut url = format!("/api/audit?limit=100&event={}", api::enc(&event.get_untracked()));
        let name = username.with_untracked(|name| name.trim().to_owned());
        if !name.is_empty() {
            url.push_str(&format!("&username={}", api::enc(&name)));
        }
        if let Some(id) = before {
            url.push_str(&format!("&before_id={id}"));
        }
        spawn_local(async move {
            match api::get::<AuditPage>(&url).await {
                Ok(page) => {
                    if before.is_none() {
                        entries.set(page.items);
                    } else {
                        entries.update(|list| list.extend(page.items));
                    }
                    next.set(page.next_before_id);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    Effect::new(move |_| {
        event.track();
        username.track();
        load(None);
    });

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("稽核紀錄")}</h1><PageGuide guide=&AUDIT /></div>
                <span class="spacer"></span>
                <input
                    class="audit-user"
                    type="search"
                    spellcheck="false"
                    maxlength="32"
                    placeholder=t("帳號")
                    aria-label=t("帳號篩選")
                    prop:value=username
                    on:change=move |e| username.set(event_target_value(&e))
                />
                <select aria-label=t("事件篩選") data-tour="audit-filter" bind:value=event>
                    {EVENTS.iter().map(|(key, label)| view! { <option value=*key>{t(label)}</option> }).collect_view()}
                </select>
            </header>
            <p class="muted">{t("紀錄只可新增，不含密碼、SQL 全文與查詢結果。")}</p>
            <ErrorBox error=error />
            <div class="table-wrap" data-tour="audit-list">
                <table class="data">
                    <thead>
                        <tr>
                            <th>{t("時間")}</th>
                            <th>{t("事件")}</th>
                            <th>{t("結果")}</th>
                            <th>{t("帳號")}</th>
                            <th>{t("來源位址")}</th>
                            <th>{t("連線")}</th>
                            <th>{t("對象")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        <For each=move || entries.get() key=|entry| entry.id let:entry>
                            <tr>
                                <td class="mono">{local_time(&entry.occurred_at)}</td>
                                <td>{event_label(&entry.event).to_owned()}</td>
                                <td>
                                    <span class=if entry.outcome == "ok" { "tag ok" } else { "tag fail" }>
                                        {if entry.outcome == "ok" { t("成功") } else { t("失敗") }}
                                    </span>
                                </td>
                                <td>{entry.username.clone().unwrap_or_default()}</td>
                                <td class="mono">{entry.client_ip.clone()}</td>
                                <td>{entry.connection_name.clone().unwrap_or_default()}</td>
                                <td class="mono">{entry.target.clone().unwrap_or_default()}</td>
                            </tr>
                        </For>
                    </tbody>
                </table>
                <Show when=move || entries.with(Vec::is_empty) && !busy.get()>
                    <p class="empty">{t("沒有符合的紀錄。")}</p>
                </Show>
            </div>
            <Show when=move || next.get().is_some()>
                <button class="btn" disabled=move || busy.get() on:click=move |_| load(next.get_untracked())>
                    {t("載入更舊的紀錄")}
                </button>
            </Show>
        </section>
    }
}
