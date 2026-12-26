//! 左側欄：連線設定清單與已開啟的連線

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ConnectionInfo, Diagnosis, IdResponse, LinkInfo, OpenLinkRequest, Permission};

use super::{
    SideRequest, Ws,
    conn_dialog::{ConnectionDialog, Mode, place},
    tree::LinkTree,
};
use crate::{
    api,
    ctx::can,
    icons::Icon,
    prefs::{load_flag, load_number, save_flag, save_number},
    ui::{DiagnosisView, ErrorBox, Modal},
};

const WIDTH_KEY: &str = "pgmote.sidebar-width";
const OPEN_KEY: &str = "pgmote.sidebar";
const DEFAULT_WIDTH: f64 = 330.0;
const MIN_WIDTH: f64 = 240.0;
const MAX_WIDTH: f64 = 640.0;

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
    let request = OpenLinkRequest { connection_id: Some(connection.id), password, ..OpenLinkRequest::default() };
    spawn_local(async move {
        match api::post::<_, LinkInfo>("/api/links", &request).await {
            Ok(link) => {
                dialog.set(Dialog::None);
                ws.show_overview(&link);
                ws.reload_links();
            }
            Err(e) => match e.diagnosis {
                Some(diagnosis) => dialog.set(Dialog::Failure(connection.name, diagnosis)),
                // 主機金鑰要先核對，直接帶到能處理的地方
                None if e.code.starts_with("ssh_host_") => dialog.set(Dialog::Form(Mode::Ssh(connection, Some(e)))),
                None => {
                    dialog.set(Dialog::None);
                    ws.error.set(Some(e));
                }
            },
        }
    });
}

/// 點連線：還沒開就開啟，已經開啟就看它的總覽
fn activate(ws: Ws, dialog: RwSignal<Dialog>, connection: ConnectionInfo) {
    let opened = ws.links.with_untracked(|links| links.iter().find(|link| link.connection_id == Some(connection.id)).cloned());
    match opened {
        Some(link) => ws.show_overview(&link),
        None if connection.password_mode == "prompt" => dialog.set(Dialog::Password(connection)),
        None => open_link(ws, dialog, connection, None),
    }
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
    let title = tf("輸入「{0}」的密碼", &[&connection.name]);
    let who = place(&connection);
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        open_link(ws, dialog, connection.clone(), Some(password.get_untracked()));
    };
    view! {
        <Modal title=title on_close=move |_| dialog.set(Dialog::None)>
            <form on:submit=submit>
                <p class="muted mono">{who}</p>
                <label>
                    {t("密碼")}
                    <input type="password" autocomplete="off" autofocus required bind:value=password />
                    <small>{t("只留在記憶體，關閉連線後消失。")}</small>
                </label>
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| dialog.set(Dialog::None)>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit">
                        {t("開始連線")}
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
        <Modal title=t("刪除連線設定") on_close=move |_| dialog.set(Dialog::None)>
            <p>{tf("將刪除連線設定「{0}」。", &[&connection.name])}</p>
            <ul class="plain">
                <li>{t("已儲存的密碼與私鑰一併刪除，無法復原。")}</li>
                <li>{t("由它開啟的連線與查詢分頁會立刻關閉。")}</li>
                <li>{t("資料庫本身不受影響。")}</li>
            </ul>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| dialog.set(Dialog::None)>
                    {t("取消")}
                </button>
                <button class="btn danger" on:click=confirm>
                    {t("刪除")}
                </button>
            </div>
        </Modal>
    }
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let ws = expect_context::<Ws>();
    let manage = || can(Permission::ConnectionsManage);
    let dialog = RwSignal::new(Dialog::None);
    let link_of = move |connection_id: i64| {
        ws.links.with(|links| links.iter().find(|link| link.connection_id == Some(connection_id)).cloned())
    };
    let temporary_links =
        move || ws.links.get().into_iter().filter(|link| link.connection_id.is_none()).collect::<Vec<_>>();

    // 總覽頁的按鈕也用這裡的對話框
    Effect::new(move |_| {
        let Some(request) = ws.request.get() else { return };
        ws.request.set(None);
        match request {
            SideRequest::New => dialog.set(Dialog::Form(Mode::New)),
            SideRequest::Temp => dialog.set(Dialog::Form(Mode::Temp)),
            SideRequest::Open(id) => {
                let found = ws.connections.with_untracked(|list| list.iter().find(|c| c.id == id).cloned());
                if let Some(connection) = found {
                    activate(ws, dialog, connection);
                }
            }
        }
    });

    let width = RwSignal::new(load_number(WIDTH_KEY).unwrap_or(DEFAULT_WIDTH));
    let dragging = RwSignal::new(false);
    let resize = move |next: f64| width.set(next.clamp(MIN_WIDTH, MAX_WIDTH));
    let aside = NodeRef::<leptos::html::Aside>::new();
    let moving = window_event_listener(ev::mousemove, move |event| {
        if dragging.get_untracked()
            && let Some(aside) = aside.get_untracked()
        {
            event.prevent_default();
            resize(event.client_x() as f64 - aside.get_bounding_client_rect().left());
        }
    });
    let released = window_event_listener(ev::mouseup, move |_| {
        if dragging.get_untracked() {
            dragging.set(false);
            save_number(WIDTH_KEY, width.get_untracked());
        }
    });
    on_cleanup(move || {
        moving.remove();
        released.remove();
    });
    if let Some(open) = load_flag(OPEN_KEY) {
        ws.sidebar.set(open);
    }
    let toggle = move |_| {
        ws.sidebar.update(|open| *open = !*open);
        save_flag(OPEN_KEY, ws.sidebar.get_untracked());
    };

    view! {
        <div class="side-strip" class:hidden=move || ws.sidebar.get()>
            <button class="icon-btn" title=t("展開連線側欄") aria-label=t("展開連線側欄") on:click=toggle>
                <Icon name="expand" />
            </button>
        </div>
        <aside
            node_ref=aside
            class="sidebar"
            class:hidden=move || !ws.sidebar.get()
            class:resizing=move || dragging.get()
            style:width=move || format!("{}px", width.get())
        >
          <div class="side-scroll">
            <header class="side-head">
                <h2>{t("連線清單")}</h2>
                <Show when=manage>
                    <button class="btn small ghost" data-tour="sidebar-temp" title=t("不儲存的臨時連線") on:click=move |_| dialog.set(Dialog::Form(Mode::Temp))>
                        <Icon name="clock" />
                        <span class="temp-label">{t("臨時")}</span>
                    </button>
                    <button class="btn small primary" data-tour="sidebar-add" on:click=move |_| dialog.set(Dialog::Form(Mode::New))>
                        <Icon name="add" />
                        {t("新增")}
                    </button>
                </Show>
                <button class="icon-btn" title=t("收起連線側欄") aria-label=t("收起連線側欄") on:click=toggle>
                    <Icon name="collapse" />
                </button>
            </header>
            <ErrorBox error=ws.error />
            <Show when=move || ws.connections.with(Vec::is_empty) && ws.links.with(Vec::is_empty)>
                <p class="empty">
                    {move || if manage() { t("還沒有連線設定，按「新增」建立第一個。") } else { t("沒有可以用的連線，請管理員處理。") }}
                </p>
            </Show>
            <ul class="conn-list" data-tour="sidebar-conns">
                <For each=move || ws.connections.get() key=|c| (c.id, c.updated_at.clone(), c.ssh_tunnel) let:connection>
                    {
                        let id = connection.id;
                        let (for_open, for_edit, for_delete) = (connection.clone(), connection.clone(), connection.clone());
                        let for_key = connection.clone();
                        let opened = move || link_of(id).is_some();
                        view! {
                            <li class="conn-item">
                              <div class="conn" class:open=opened>
                                <div
                                    class="conn-main"
                                    data-tour-node="conn"
                                    role="button"
                                    tabindex="0"
                                    title=move || if opened() { t("看這條連線的總覽") } else { t("開啟連線") }
                                    on:click=move |_| activate(ws, dialog, for_open.clone())
                                    on:keydown=move |ev| {
                                        if ev.key() == "Enter" {
                                            activate(ws, dialog, for_key.clone());
                                        }
                                    }
                                >
                                    <span class="dot" title=move || if opened() { t("已開啟") } else { t("未開啟") }></span>
                                    <span class="sr-only">{move || if opened() { t("已開啟：") } else { t("未開啟：") }}</span>
                                    <span class="conn-text">
                                        <span class="conn-name">
                                            {connection.name.clone()}
                                            {connection
                                                .ssh_tunnel
                                                .then(|| view! { " " <span class="tag plain" title=t("經由 SSH 通道連線")>"SSH"</span> })}
                                        </span>
                                        <span class="conn-sub mono">{place(&connection)}</span>
                                    </span>
                                </div>
                                <div class="conn-actions" data-tour="conn-actions">
                                    <Show when=opened>
                                        <button
                                            class="icon-btn"
                                            title=t("關閉連線")
                                            on:click=move |_| {
                                                if let Some(link) = link_of(id) {
                                                    close_link(ws, link.id);
                                                }
                                            }
                                        >
                                            <Icon name="power" />
                                        </button>
                                    </Show>
                                    {manage().then(|| view! {
                                        <button
                                            class="icon-btn"
                                            title=t("編輯")
                                            on:click=move |_| dialog.set(Dialog::Form(Mode::Edit(for_edit.clone())))
                                        >
                                            <Icon name="edit" />
                                        </button>
                                        <button
                                            class="icon-btn"
                                            title=t("刪除")
                                            on:click=move |_| dialog.set(Dialog::Delete(for_delete.clone()))
                                        >
                                            <Icon name="trash" />
                                        </button>
                                    })}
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
                                    <span class="dot" title=t("已開啟")></span>
                                    <span class="sr-only">{t("已開啟：")}</span>
                                    <span class="conn-text">
                                        <span class="conn-name">{link.name.clone()} <span class="tag plain">{t("臨時")}</span></span>
                                        <span class="conn-sub mono">
                                            {format!("{}@{}:{}/{}", link.username, link.host, link.port, link.database)}
                                        </span>
                                    </span>
                                </div>
                                <div class="conn-actions">
                                    <button class="icon-btn" title=t("關閉連線") on:click=move |_| close_link(ws, id.clone())>
                                        <Icon name="power" />
                                    </button>
                                </div>
                              </div>
                                <LinkTree link=for_tree />
                            </li>
                        }
                    }
                </For>
            </ul>
          </div>
          <div
              class="side-grip"
              role="separator"
              tabindex="0"
              aria-orientation="vertical"
              aria-label=t("調整側欄寬度")
              aria-valuenow=move || width.get().round().to_string()
              aria-valuemin=MIN_WIDTH.to_string()
              aria-valuemax=MAX_WIDTH.to_string()
              title=t("拖曳調整寬度，點兩下還原")
              on:mousedown=move |event| {
                  event.prevent_default();
                  dragging.set(true);
              }
              on:dblclick=move |_| {
                  width.set(DEFAULT_WIDTH);
                  save_number(WIDTH_KEY, DEFAULT_WIDTH);
              }
              on:keydown=move |event| {
                  let step = match event.key().as_str() {
                      "ArrowLeft" => -16.0,
                      "ArrowRight" => 16.0,
                      _ => return,
                  };
                  event.prevent_default();
                  resize(width.get_untracked() + step);
                  save_number(WIDTH_KEY, width.get_untracked());
              }
          ></div>
            {move || match dialog.get() {
                Dialog::None => ().into_any(),
                Dialog::Form(mode) => {
                    view! {
                        <ConnectionDialog
                            mode=mode
                            on_close=move |_| dialog.set(Dialog::None)
                            on_ssh=move |info| {
                                ws.reload_connections();
                                dialog.set(Dialog::Form(Mode::Ssh(info, None)));
                            }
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
                        <Modal title=tf("連不上「{0}」", &[&name]) on_close=move |_| dialog.set(Dialog::None)>
                            <DiagnosisView diagnosis=diagnosis />
                            <div class="actions">
                                <button class="btn primary" on:click=move |_| dialog.set(Dialog::None)>
                                    {t("知道了")}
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
