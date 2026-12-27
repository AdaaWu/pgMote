//! 側欄用到的對話框：共用連線、分組命名、連線清單匯入匯出

use crate::i18n::{server_text, t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, ConnectionInfo, GroupInfo, GroupWrite, IdResponse, ImportNote, ImportReport, OwnerChange,
    ShareKind, ShareList, ShareTarget,
};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use super::Ws;
use crate::{
    api,
    icons::Icon,
    pages::users::role_label,
    ui::{ErrorBox, Modal, download_url},
};

fn target_label(target: &ShareTarget) -> String {
    if target.kind == ShareKind::Role { role_label(&target.name) } else { target.name.clone() }
}

#[component]
pub fn ShareDialog(connection: ConnectionInfo, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let url = format!("/api/connections/{}/shares", connection.id);
    let id = connection.id;
    let choices = RwSignal::new(None::<Vec<ShareTarget>>);
    let heirs = RwSignal::new(Vec::<ShareTarget>::new());
    let chosen = RwSignal::new(Vec::<(ShareKind, i64)>::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let load = url.clone();
    spawn_local(async move {
        match api::get::<ShareList>(&load).await {
            Ok(list) => {
                let _ = chosen.try_set(list.items.iter().map(|item| (item.kind, item.id)).collect());
                let _ = heirs.try_set(list.heirs);
                let _ = choices.try_set(Some(list.choices));
            }
            Err(e) => _ = error.try_set(Some(e)),
        }
    });
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(None);
        let items = chosen.with_untracked(|chosen| {
            chosen.iter().map(|(kind, id)| ShareTarget { kind: *kind, id: *id, name: String::new() }).collect()
        });
        let url = url.clone();
        spawn_local(async move {
            match api::put::<_, ShareList>(&url, &ShareList { items, ..ShareList::default() }).await {
                Ok(_) => {
                    ws.reload_connections();
                    let _ = on_close.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                    let _ = busy.try_set(false);
                }
            }
        });
    };
    let list = move |kind: ShareKind, title: &'static str| {
        let items = choices.get().unwrap_or_default().into_iter().filter(|item| item.kind == kind).collect::<Vec<_>>();
        view! {
            <fieldset class="permission-pick tall">
                <legend>{title}</legend>
                {items.is_empty().then(|| view! { <p class="muted">{t("沒有其他帳號可以選")}</p> })}
                {items
                    .into_iter()
                    .map(|item| {
                        let key = (item.kind, item.id);
                        view! {
                            <label class="check">
                                <input
                                    type="checkbox"
                                    prop:checked=move || chosen.with(|chosen| chosen.contains(&key))
                                    on:change=move |_| {
                                        chosen
                                            .update(|chosen| match chosen.iter().position(|known| *known == key) {
                                                Some(at) => {
                                                    chosen.remove(at);
                                                }
                                                None => chosen.push(key),
                                            })
                                    }
                                />
                                {target_label(&item)}
                            </label>
                        }
                    })
                    .collect_view()}
            </fieldset>
        }
    };
    view! {
        <Modal title=tf("共用「{0}」", &[&connection.name]) on_close=on_close>
            <form on:submit=submit>
                <p class="notice info">
                    {t("對方看得到這條連線的位置，但要用自己的資料庫帳號與密碼。你的帳密、用戶端憑證、切換角色、參數與連入後執行的語句都不會給對方。")}
                </p>
                <ErrorBox error=error />
                <Show when=move || choices.with(Option::is_some) fallback=move || view! { <p class="muted">{t("載入中…")}</p> }>
                    {list(ShareKind::Role, t("角色：有這個角色的人都能用"))}
                    {list(ShareKind::User, t("帳號"))}
                </Show>
                <p class="muted small">{t("取消勾選後立刻生效：對方開著的連線、終端機與背景程序會關閉，記住的密碼也會清掉。")}</p>
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get() || choices.with(Option::is_none)>
                        {t("儲存")}
                    </button>
                </div>
            </form>
            <Show when=move || choices.with(Option::is_some)>
                <OwnerForm id=id heirs=heirs on_close=on_close />
            </Show>
        </Modal>
    }
}

/// 把擁有權交給已經共用的人；選好對象後再確認一次才送出
#[component]
fn OwnerForm(id: i64, heirs: RwSignal<Vec<ShareTarget>>, on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let picked = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let heir = move || picked.get().parse::<i64>().ok().and_then(|id| heirs.with(|heirs| heirs.iter().find(|heir| heir.id == id).cloned()));
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let Some(heir) = untrack(heir) else { return };
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let body = OwnerChange { user_id: heir.id };
            match api::put::<_, IdResponse<i64>>(&format!("/api/connections/{id}/owner"), &body).await {
                Ok(_) => {
                    ws.reload_groups();
                    ws.reload_connections();
                    ws.reload_links();
                    let _ = on_close.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                    let _ = busy.try_set(false);
                }
            }
        });
    };
    view! {
        <form class="dialog-part" on:submit=submit>
            <h3>{t("轉移擁有權")}</h3>
            {move || {
                if heirs.with(Vec::is_empty) {
                    return view! { <p class="muted">{t("先共用給能管理連線的帳號並儲存，就能把這條連線交給對方。")}</p> }.into_any();
                }
                view! {
                    <label>
                        {t("新的擁有者")}
                        <select prop:value=picked on:change=move |ev| picked.set(event_target_value(&ev))>
                            <option value="">{t("請選擇")}</option>
                            {heirs.get().into_iter().map(|heir| view! { <option value=heir.id.to_string()>{heir.name}</option> }).collect_view()}
                        </select>
                    </label>
                }
                    .into_any()
            }}
            {move || {
                heir()
                    .map(|heir| {
                        view! {
                            <div class="notice warn">
                                <p>{tf("交給 {0} 之後，只有對方能修改、刪除與共用這條連線；想拿回來，要請對方轉回來。", &[&heir.name])}</p>
                                <ul>
                                    <li>{t("你會變成被共用的人，保留自己的資料庫帳號與密碼。")}</li>
                                    <li>{t("你的密碼不會給對方；對方沒記住自己的帳密時，會看到你的資料庫帳號名稱。")}</li>
                                    <li>{t("用戶端憑證、切換角色、參數、連入後執行的語句與 SSH 憑證會清掉。")}</li>
                                    <li>{t("你從這條連線開著的分頁、終端機與背景程序會關閉。")}</li>
                                </ul>
                            </div>
                            <div class="actions">
                                <button class="btn danger" type="submit" disabled=move || busy.get()>
                                    {tf("轉移給 {0}", &[&heir.name])}
                                </button>
                            </div>
                        }
                    })
            }}
            <ErrorBox error=error />
        </form>
    }
}

/// 新增分組或改名；改名時另有刪除
#[component]
pub fn GroupDialog(group: Option<GroupInfo>, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let id = group.as_ref().map(|group| group.id);
    let name = RwSignal::new(group.map(|group| group.name).unwrap_or_default());
    let error = RwSignal::new(None::<ApiError>);
    let done = move |result: api::ApiResult<()>| match result {
        Ok(()) => {
            ws.reload_groups();
            ws.reload_connections();
            let _ = on_close.try_run(());
        }
        Err(e) => _ = error.try_set(Some(e)),
    };
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let body = GroupWrite { name: name.get_untracked() };
        spawn_local(async move {
            let result = match id {
                Some(id) => api::put::<_, GroupInfo>(&format!("/api/groups/{id}"), &body).await,
                None => api::post::<_, GroupInfo>("/api/groups", &body).await,
            };
            done(result.map(drop));
        });
    };
    let remove = move |id: i64| {
        spawn_local(async move { done(api::delete::<IdResponse<i64>>(&format!("/api/groups/{id}")).await.map(drop)) });
    };
    let title = if id.is_some() { t("編輯分組") } else { t("新增分組") };
    view! {
        <Modal title=title on_close=on_close>
            <form on:submit=submit>
                <label>
                    {t("分組名稱")}
                    <input type="text" maxlength="64" required autofocus bind:value=name />
                </label>
                <p class="muted small">{t("把連線拖到分組上就能換組，也可以在連線的編輯視窗選。刪除分組時，裡面的連線會回到未分組。")}</p>
                <ErrorBox error=error />
                <div class="actions">
                    {id.map(|id| view! {
                        <button class="btn danger" type="button" on:click=move |_| remove(id)>
                            {t("刪除分組")}
                        </button>
                        <span class="spacer"></span>
                    })}
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit">
                        {t("儲存")}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

fn notes(title: &'static str, items: Vec<ImportNote>, translate: bool) -> impl IntoView {
    (!items.is_empty()).then(|| {
        view! {
            <h3>{title}</h3>
            <ul class="plain">
                {items
                    .into_iter()
                    .map(|note| {
                        let reason = if translate { server_text(&note.reason) } else { note.reason };
                        view! { <li><strong>{note.name}</strong> " " <span class="muted">{reason}</span></li> }
                    })
                    .collect_view()}
            </ul>
        }
    })
}

#[component]
pub fn TransferDialog(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let report = RwSignal::new(None::<ImportReport>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let choose = move |_| {
        if let Some(input) = file_input.get_untracked() {
            input.click();
        }
    };
    let picked = move |ev: ev::Event| {
        let Some(input) = ev.target().and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok()) else { return };
        let Some(file) = input.files().and_then(|files| files.get(0)) else { return };
        // 選同一個檔案也要再觸發一次
        input.set_value("");
        busy.set(true);
        error.set(None);
        report.set(None);
        spawn_local(async move {
            let text = JsFuture::from(file.text()).await.ok().and_then(|text| text.as_string()).unwrap_or_default();
            let result = match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(content) => api::post::<_, ImportReport>("/api/connections/import", &content).await,
                Err(_) => Err(ApiError {
                    code: "bad_file".into(),
                    message: t("這個檔案不是 JSON 格式").into(),
                    ..ApiError::default()
                }),
            };
            match result {
                Ok(done) => {
                    ws.reload_groups();
                    ws.reload_connections();
                    let _ = report.try_set(Some(done));
                }
                Err(e) => _ = error.try_set(Some(e)),
            }
            let _ = busy.try_set(false);
        });
    };
    let export = move |format: &'static str| {
        move |_| download_url(&format!("/api/connections/export?format={format}"))
    };
    view! {
        <Modal title=t("匯入與匯出連線") on_close=on_close>
            <section class="dialog-part">
                <h3>{t("匯入")}</h3>
                <p class="muted">{t("支援 pgAdmin 的 servers.json 與 pgMote 匯出的檔案，格式會自動判斷。同名的連線會略過，不會覆蓋。")}</p>
                <input class="hidden" type="file" accept=".json,application/json" node_ref=file_input on:change=picked />
                <button class="btn" type="button" disabled=move || busy.get() on:click=choose>
                    <Icon name="upload" />
                    {move || if busy.get() { t("匯入中…") } else { t("選擇檔案") }}
                </button>
                <p class="muted small">{t("檔案可能帶有連入後執行的語句，只匯入你信任的檔案。")}</p>
                <ErrorBox error=error />
                {move || {
                    report
                        .get()
                        .map(|done| {
                            view! {
                                <div class="notice info">
                                    <p>{tf("已建立 {0} 條連線，略過 {1} 條。", &[&done.created.len(), &done.skipped.len()])}</p>
                                    {(!done.created.is_empty())
                                        .then(|| view! { <p>{t("檔案裡沒有密碼，第一次開啟時要輸入。")}</p> })}
                                    {notes(t("略過的連線"), done.skipped, true)}
                                    {notes(t("沒有帶進來的設定"), done.ignored, false)}
                                </div>
                            }
                        })
                }}
            </section>
            <section class="dialog-part">
                <h3>{t("匯出自己的全部連線")}</h3>
                <p class="muted">{t("檔案裡沒有密碼與私鑰。pgAdmin 格式可以直接匯入 pgAdmin；pgMote 格式多保留憑證內容、參數與顏色。")}</p>
                <div class="quick">
                    <button class="btn" type="button" on:click=export("pgadmin")>
                        <Icon name="download" />
                        {t("pgAdmin 格式")}
                    </button>
                    <button class="btn" type="button" on:click=export("pgmote")>
                        <Icon name="download" />
                        {t("pgMote 格式")}
                    </button>
                </div>
            </section>
            <div class="actions">
                <button class="btn primary" on:click=move |_| on_close.run(())>
                    {t("完成")}
                </button>
            </div>
        </Modal>
    }
}
