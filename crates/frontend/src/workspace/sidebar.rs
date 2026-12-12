//! 左側欄：連線設定清單與已開啟的連線

use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ConnectionInfo, Diagnosis, IdResponse, LinkInfo, OpenLinkRequest};

use super::{
    Ws,
    conn_dialog::{ConnectionDialog, Mode},
    tree::LinkTree,
};
use crate::{
    api,
    ui::{DiagnosisView, ErrorBox, Modal},
};

#[derive(Clone)]
enum Dialog {
    None,
    Form(Mode),
    Delete(ConnectionInfo),
    Password(ConnectionInfo),
    Failure(String, Diagnosis),
}

/// 開啟已儲存的連線；失敗時顯示診斷
fn open_link(ws: Ws, dialog: RwSignal<Dialog>, connection: ConnectionInfo, password: Option<String>) {
    let request = OpenLinkRequest { connection_id: Some(connection.id), password, temporary: None };
    spawn_local(async move {
        match api::post::<_, LinkInfo>("/api/links", &request).await {
            Ok(_) => {
                dialog.set(Dialog::None);
                ws.reload_links();
            }
            Err(e) => match e.diagnosis {
                Some(diagnosis) => dialog.set(Dialog::Failure(connection.name, diagnosis)),
                None => {
                    dialog.set(Dialog::None);
                    ws.error.set(Some(e));
                }
            },
        }
    });
}

fn close_link(ws: Ws, id: String) {
    spawn_local(async move {
        if let Err(e) = api::delete::<IdResponse<String>>(&format!("/api/links/{}", api::enc(&id))).await {
            ws.error.set(Some(e));
        }
        ws.reload_links();
    });
}

#[component]
fn PasswordPrompt(connection: ConnectionInfo, dialog: RwSignal<Dialog>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let password = RwSignal::new(String::new());
    let title = format!("輸入「{}」的密碼", connection.name);
    let who = format!("{}@{}:{}", connection.username, connection.host, connection.port);
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        open_link(ws, dialog, connection.clone(), Some(password.get_untracked()));
    };
    view! {
        <Modal title=title on_close=move |_| dialog.set(Dialog::None)>
            <form on:submit=submit>
                <p class="muted mono">{who}</p>
                <label>
                    "密碼"
                    <input type="password" autocomplete="off" autofocus required bind:value=password />
                    <small>"只留在記憶體，關閉連線後消失。"</small>
                </label>
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| dialog.set(Dialog::None)>
                        "取消"
                    </button>
                    <button class="btn primary" type="submit">
                        "連線"
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn DeleteConfirm(connection: ConnectionInfo, dialog: RwSignal<Dialog>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let error = RwSignal::new(None::<ApiError>);
    let id = connection.id;
    let confirm = move |_| {
        spawn_local(async move {
            match api::delete::<IdResponse<i64>>(&format!("/api/connections/{id}")).await {
                Ok(_) => {
                    dialog.set(Dialog::None);
                    ws.reload_connections();
                    ws.reload_links();
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    view! {
        <Modal title="刪除連線設定" on_close=move |_| dialog.set(Dialog::None)>
            <p>"將刪除連線設定「" <strong>{connection.name.clone()}</strong> "」。"</p>
            <ul class="plain">
                <li>"已儲存的密碼與私鑰一併刪除，無法復原。"</li>
                <li>"由它開啟的連線與查詢分頁會立刻關閉。"</li>
                <li>"資料庫本身不受影響。"</li>
            </ul>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| dialog.set(Dialog::None)>
                    "取消"
                </button>
                <button class="btn danger" on:click=confirm>
                    "刪除"
                </button>
            </div>
        </Modal>
    }
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let dialog = RwSignal::new(Dialog::None);
    let link_of = move |connection_id: i64| {
        ws.links.with(|links| links.iter().find(|link| link.connection_id == Some(connection_id)).cloned())
    };
    let temporary_links =
        move || ws.links.get().into_iter().filter(|link| link.connection_id.is_none()).collect::<Vec<_>>();

    view! {
        <aside class="sidebar">
            <header class="side-head">
                <h2>"連線"</h2>
                <button class="btn small" data-tour="sidebar-temp" title="不儲存的臨時連線" on:click=move |_| dialog.set(Dialog::Form(Mode::Temp))>
                    "臨時"
                </button>
                <button class="btn small primary" data-tour="sidebar-add" on:click=move |_| dialog.set(Dialog::Form(Mode::New))>
                    "新增"
                </button>
            </header>
            <ErrorBox error=ws.error />
            <Show when=move || ws.connections.with(Vec::is_empty) && ws.links.with(Vec::is_empty)>
                <p class="empty">"還沒有連線設定。" <br /> "按「新增」建立第一個。"</p>
            </Show>
            <ul class="conn-list" data-tour="sidebar-conns">
                <For each=move || ws.connections.get() key=|c| (c.id, c.updated_at.clone()) let:connection>
                    {
                        let id = connection.id;
                        let (for_open, for_edit, for_delete) = (connection.clone(), connection.clone(), connection.clone());
                        let opened = move || link_of(id).is_some();
                        let activate = move || {
                            if opened() {
                                return;
                            }
                            if for_open.password_mode == "prompt" {
                                dialog.set(Dialog::Password(for_open.clone()));
                            } else {
                                open_link(ws, dialog, for_open.clone(), None);
                            }
                        };
                        let activate_key = activate.clone();
                        view! {
                            <li class="conn-item">
                              <div class="conn" class:open=opened>
                                <div
                                    class="conn-main"
                                    data-tour-node="conn"
                                    role="button"
                                    tabindex="0"
                                    title="開啟連線"
                                    on:click=move |_| activate()
                                    on:keydown=move |ev| {
                                        if ev.key() == "Enter" {
                                            activate_key();
                                        }
                                    }
                                >
                                    <span class="dot" title=move || if opened() { "已開啟" } else { "未開啟" }></span>
                                    <span class="sr-only">{move || if opened() { "已開啟：" } else { "未開啟：" }}</span>
                                    <span class="conn-text">
                                        <span class="conn-name">{connection.name.clone()}</span>
                                        <span class="conn-sub mono">
                                            {format!(
                                                "{}@{}:{}/{}",
                                                connection.username,
                                                connection.host,
                                                connection.port,
                                                connection.database,
                                            )}
                                        </span>
                                    </span>
                                </div>
                                <div class="conn-actions" data-tour="conn-actions">
                                    <Show when=opened>
                                        <button
                                            class="icon-btn"
                                            title="關閉連線"
                                            on:click=move |_| {
                                                if let Some(link) = link_of(id) {
                                                    close_link(ws, link.id);
                                                }
                                            }
                                        >
                                            "⏏"
                                        </button>
                                    </Show>
                                    <button
                                        class="icon-btn"
                                        title="編輯"
                                        on:click=move |_| dialog.set(Dialog::Form(Mode::Edit(for_edit.clone())))
                                    >
                                        "✎"
                                    </button>
                                    <button
                                        class="icon-btn"
                                        title="刪除"
                                        on:click=move |_| dialog.set(Dialog::Delete(for_delete.clone()))
                                    >
                                        "🗑"
                                    </button>
                                </div>
                              </div>
                                {move || link_of(id).map(|link| view! { <LinkTree link=link /> })}
                            </li>
                        }
                    }
                </For>
                <For each=temporary_links key=|link| link.id.clone() let:link>
                    {
                        let id = link.id.clone();
                        let for_tree = link.clone();
                        view! {
                            <li class="conn-item">
                              <div class="conn open">
                                <div class="conn-main">
                                    <span class="dot" title="已開啟"></span>
                                    <span class="sr-only">"已開啟："</span>
                                    <span class="conn-text">
                                        <span class="conn-name">{link.name.clone()} <span class="tag plain">"臨時"</span></span>
                                        <span class="conn-sub mono">
                                            {format!("{}@{}:{}/{}", link.username, link.host, link.port, link.database)}
                                        </span>
                                    </span>
                                </div>
                                <div class="conn-actions">
                                    <button class="icon-btn" title="關閉連線" on:click=move |_| close_link(ws, id.clone())>
                                        "⏏"
                                    </button>
                                </div>
                              </div>
                                <LinkTree link=for_tree />
                            </li>
                        }
                    }
                </For>
            </ul>
            {move || match dialog.get() {
                Dialog::None => ().into_any(),
                Dialog::Form(mode) => {
                    view! {
                        <ConnectionDialog
                            mode=mode
                            on_close=move |_| dialog.set(Dialog::None)
                            on_done=move |_| {
                                dialog.set(Dialog::None);
                                ws.reload_connections();
                                ws.reload_links();
                            }
                        />
                    }
                        .into_any()
                }
                Dialog::Delete(connection) => view! { <DeleteConfirm connection=connection dialog=dialog /> }.into_any(),
                Dialog::Password(connection) => view! { <PasswordPrompt connection=connection dialog=dialog /> }.into_any(),
                Dialog::Failure(name, diagnosis) => {
                    view! {
                        <Modal title=format!("連不上「{name}」") on_close=move |_| dialog.set(Dialog::None)>
                            <DiagnosisView diagnosis=diagnosis />
                            <div class="actions">
                                <button class="btn primary" on:click=move |_| dialog.set(Dialog::None)>
                                    "知道了"
                                </button>
                            </div>
                        </Modal>
                    }
                        .into_any()
                }
            }}
        </aside>
    }
}
