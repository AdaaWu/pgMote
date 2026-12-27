//! 左側欄：連線設定清單與已開啟的連線

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, ConnectionInfo, Diagnosis, GroupInfo, IdResponse, LinkInfo, MyCredentials, OpenLinkRequest, Permission,
};

use super::{
    SideRequest, Ws,
    conn_dialog::{ConnectionDialog, Mode, place},
    conn_list::ConnectionList,
    share_dialog::{GroupDialog, ShareDialog, TransferDialog},
};
use crate::{
    api,
    ctx::{can, navigate},
    icons::Icon,
    prefs::{load_flag, load_number, save_flag, save_number},
    ui::{DiagnosisView, ErrorBox, Menu, Modal},
};

const WIDTH_KEY: &str = "pgmote.sidebar-width";
const OPEN_KEY: &str = "pgmote.sidebar";
const DEFAULT_WIDTH: f64 = 330.0;
const MIN_WIDTH: f64 = 240.0;
const MAX_WIDTH: f64 = 640.0;

#[derive(Clone)]
pub enum Dialog {
    None,
    Form(Mode),
    Delete(ConnectionInfo),
    Password(ConnectionInfo),
    /// 別人共用的連線要用自己的資料庫帳密
    Login(ConnectionInfo),
    Share(ConnectionInfo),
    Group(Option<GroupInfo>),
    Transfer,
    Failure(String, Diagnosis),
}

/// 開啟連線時才輸入的帳密
#[derive(Default)]
struct Typed {
    /// 只用在別人共用的連線
    username: Option<String>,
    password: Option<String>,
    remember: bool,
}

fn link_of(ws: Ws, connection_id: i64) -> Option<LinkInfo> {
    ws.links.with_untracked(|links| links.iter().find(|link| link.connection_id == Some(connection_id)).cloned())
}

/// 開啟已儲存的連線；失敗時顯示診斷
fn open_link(ws: Ws, dialog: RwSignal<Dialog>, connection: ConnectionInfo, typed: Typed) {
    let request = OpenLinkRequest {
        connection_id: Some(connection.id),
        username: typed.username.clone(),
        password: typed.password.clone(),
        temporary: None,
    };
    let replaced = link_of(ws, connection.id);
    spawn_local(async move {
        match api::post::<_, LinkInfo>("/api/links", &request).await {
            Ok(link) => {
                dialog.set(Dialog::None);
                // 換帳號時，新的連得上才關掉舊的
                if let Some(old) = replaced {
                    let _ = api::delete::<IdResponse<String>>(&format!("/api/links/{}", api::enc(&old.id))).await;
                }
                ws.show_overview(&link);
                ws.reload_links();
                if let Some(username) = typed.username {
                    let body = MyCredentials { username, password: typed.password.filter(|_| typed.remember) };
                    let url = format!("/api/connections/{}/my-credentials", connection.id);
                    if let Err(e) = api::put::<_, IdResponse<i64>>(&url, &body).await {
                        ws.error.set(Some(e));
                    }
                    ws.reload_connections();
                }
            }
            Err(e) => match e.diagnosis {
                Some(diagnosis) => dialog.set(Dialog::Failure(connection.name, diagnosis)),
                // 主機金鑰要先核對，直接帶到能處理的地方
                None if e.code.starts_with("ssh_host_") && connection.owner.is_none() => dialog.set(Dialog::Form(Mode::Ssh(connection, Some(e)))),
                None => {
                    dialog.set(Dialog::None);
                    ws.error.set(Some(e));
                }
            },
        }
    });
}

/// 點連線：還沒開就開啟，已經開啟就看它的總覽
/// 和樣式表的窄螢幕寬度一致
fn narrow() -> bool {
    window().inner_width().ok().and_then(|width| width.as_f64()).is_some_and(|width| width <= 700.0)
}

pub fn activate(ws: Ws, dialog: RwSignal<Dialog>, connection: ConnectionInfo) {
    match link_of(ws, connection.id) {
        Some(link) => ws.show_overview(&link),
        None if connection.password_mode != "prompt" => open_link(ws, dialog, connection, Typed::default()),
        None if connection.owner.is_some() => dialog.set(Dialog::Login(connection)),
        None => dialog.set(Dialog::Password(connection)),
    }
}

pub fn close_link(ws: Ws, id: String) {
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
        open_link(ws, dialog, connection.clone(), Typed { password: Some(password.get_untracked()), ..Typed::default() });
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

/// 別人共用的連線：填自己的資料庫帳密，連得上才記住
#[component]
fn LoginPrompt(connection: ConnectionInfo, dialog: RwSignal<Dialog>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let username = RwSignal::new(connection.username.clone());
    let password = RwSignal::new(String::new());
    let remember = RwSignal::new(true);
    let title = tf("連入「{0}」", &[&connection.name]);
    let place = format!("{}:{}/{}", connection.host, connection.port, connection.database);
    let owner = connection.owner.clone().unwrap_or_default();
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let typed = Typed {
            username: Some(username.get_untracked().trim().to_owned()),
            password: Some(password.get_untracked()),
            remember: remember.get_untracked(),
        };
        open_link(ws, dialog, connection.clone(), typed);
    };
    view! {
        <Modal title=title on_close=move |_| dialog.set(Dialog::None)>
            <form on:submit=submit>
                <p class="muted mono">{place}</p>
                <p class="notice info">{tf("這條連線由 {0} 共用，請用你自己的資料庫帳號與密碼。", &[&owner])}</p>
                <label>
                    {t("資料庫帳號")}
                    <input type="text" autocomplete="off" spellcheck="false" maxlength="63" autofocus required bind:value=username />
                </label>
                <label>
                    {t("密碼")}
                    <input type="password" autocomplete="off" maxlength="1024" required bind:value=password />
                </label>
                <label class="check">
                    <input type="checkbox" bind:checked=remember />
                    {t("連上後加密記住密碼，只有你能用")}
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
    let more = [
        ("group", t("新增分組"), manage()),
        ("transfer", t("匯入與匯出連線"), manage()),
        ("batch", t("批次測試與查詢"), true),
    ];
    let more = more.into_iter().filter(|item| item.2).map(|(key, label, _)| (key, label)).collect::<Vec<_>>();
    let pick = move |key: &'static str| match key {
        "group" => dialog.set(Dialog::Group(None)),
        "transfer" => dialog.set(Dialog::Transfer),
        _ => navigate("/batch"),
    };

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
    if !narrow()
        && let Some(open) = load_flag(OPEN_KEY)
    {
        ws.sidebar.set(open);
    }
    let toggle = move |_| {
        ws.sidebar.update(|open| *open = !*open);
        if !narrow() {
            save_flag(OPEN_KEY, ws.sidebar.get_untracked());
        }
    };
    // 窄螢幕的側欄蓋在內容上，換了內容就收起
    Effect::new(move |before: Option<()>| {
        ws.active.track();
        if before.is_some() && narrow() {
            ws.sidebar.set(false);
        }
    });

    view! {
        <div class="side-strip" class:hidden=move || ws.sidebar.get()>
            <button class="icon-btn" title=t("展開連線側欄") aria-label=t("展開連線側欄") on:click=toggle>
                <Icon name="expand" />
            </button>
        </div>
        <div class="side-cover" class:hidden=move || !ws.sidebar.get() on:click=move |_| ws.sidebar.set(false)></div>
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
                    <button class="btn small primary" data-tour="sidebar-add" title=t("新增連線") on:click=move |_| dialog.set(Dialog::Form(Mode::New))>
                        <Icon name="add" />
                        <span class="add-label">{t("新增")}</span>
                    </button>
                </Show>
                <span data-tour="sidebar-more">
                    <Menu label=t("更多") icon="more" compact=true items=more on_pick=Callback::new(pick) />
                </span>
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
            <ConnectionList dialog=dialog />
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
                Dialog::Login(connection) => view! { <LoginPrompt connection=connection dialog=dialog /> }.into_any(),
                Dialog::Share(connection) => {
                    view! { <ShareDialog connection=connection on_close=move |_| dialog.set(Dialog::None) /> }.into_any()
                }
                Dialog::Group(group) => {
                    view! { <GroupDialog group=group on_close=move |_| dialog.set(Dialog::None) /> }.into_any()
                }
                Dialog::Transfer => view! { <TransferDialog on_close=move |_| dialog.set(Dialog::None) /> }.into_any(),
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
