//! 帳號與角色頁：管理能登入 pgMote 的人，以及每個角色能用的功能

use crate::i18n::{server_text, t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, AuthProvider, AuthSource, AuthTest, AuthTestResult, IdResponse, Items, Permission, RoleInfo, RoleList,
    RoleWrite, UserCreate, UserDelete, UserInfo, UserPassword, UserUpdate,
};

use crate::{
    api,
    ctx::ctx,
    guide::{PageGuide, USERS},
    icons::Icon,
    ui::{ErrorBox, Modal, local_time},
};

/// 內建角色的名稱要翻譯，自訂的照使用者取的顯示
const BUILTIN_ROLES: &[&str] = &["管理員", "開發者", "一般使用者"];

pub fn role_label(name: &str) -> String {
    BUILTIN_ROLES.iter().find(|known| **known == name).map_or_else(|| name.to_owned(), |known| t(known).to_owned())
}

/// 外部帳號的來源標籤；pgMote 自己的帳號不標
fn source_label(source: AuthSource) -> Option<&'static str> {
    match source {
        AuthSource::Local => None,
        AuthSource::Oidc => Some("OIDC"),
        AuthSource::Ldap => Some("LDAP"),
        AuthSource::Proxy => Some(t("反向代理")),
    }
}

#[derive(Clone)]
enum Dialog {
    None,
    User(Option<UserInfo>),
    Password(UserInfo),
    DeleteUser(UserInfo),
    Role(Option<RoleInfo>),
    DeleteRole(RoleInfo),
    LdapTest,
}

#[derive(Clone, Copy)]
struct Accounts {
    users: RwSignal<Vec<UserInfo>>,
    roles: RwSignal<Vec<RoleInfo>>,
    dialog: RwSignal<Dialog>,
    error: RwSignal<Option<ApiError>>,
}

impl Accounts {
    fn load(self) {
        spawn_local(async move {
            match api::get::<Items<UserInfo>>("/api/users").await {
                Ok(list) => _ = self.users.try_set(list.items),
                Err(e) => _ = self.error.try_set(Some(e)),
            }
            match api::get::<RoleList>("/api/roles").await {
                Ok(list) => _ = self.roles.try_set(list.items),
                Err(e) => _ = self.error.try_set(Some(e)),
            }
        });
    }

    fn close(self) {
        self.dialog.set(Dialog::None);
    }

    /// 動作完成：收起對話框並重讀清單
    fn finish<T>(self, result: api::ApiResult<T>, error: RwSignal<Option<ApiError>>, busy: RwSignal<bool>) {
        match result {
            Ok(_) => {
                self.close();
                self.load();
            }
            Err(e) => {
                let _ = error.try_set(Some(e));
                let _ = busy.try_set(false);
            }
        }
    }
}

#[component]
pub fn UsersView() -> impl IntoView {
    let accounts = Accounts {
        users: RwSignal::new(Vec::new()),
        roles: RwSignal::new(Vec::new()),
        dialog: RwSignal::new(Dialog::None),
        error: RwSignal::new(None),
    };
    let roles_tab = RwSignal::new(false);
    let ldap = RwSignal::new(false);
    accounts.load();
    spawn_local(async move {
        if let Ok(list) = api::get::<Items<AuthProvider>>("/api/auth/providers").await {
            let _ = ldap.try_set(list.items.iter().any(|provider| provider.id == AuthSource::Ldap));
        }
    });

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("帳號與角色")}</h1><PageGuide guide=&USERS /></div>
                {move || {
                    if roles_tab.get() {
                        view! {
                            <button class="btn primary" on:click=move |_| accounts.dialog.set(Dialog::Role(None))>
                                <Icon name="add" />
                                {t("新增角色")}
                            </button>
                        }
                            .into_any()
                    } else {
                        view! {
                            <div class="head-actions">
                                <Show when=move || ldap.get()>
                                    <button class="btn" on:click=move |_| accounts.dialog.set(Dialog::LdapTest)>
                                        <Icon name="search" />
                                        {t("測試 LDAP 對應")}
                                    </button>
                                </Show>
                                <button class="btn primary" data-tour="users-add" on:click=move |_| accounts.dialog.set(Dialog::User(None))>
                                    <Icon name="user_add" />
                                    {t("新增帳號")}
                                </button>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </header>
            <nav class="subtabs">
                <button class="nav-btn" class:active=move || !roles_tab.get() on:click=move |_| roles_tab.set(false)>
                    {t("帳號")}
                    <span class="count">{move || accounts.users.with(Vec::len)}</span>
                </button>
                <button class="nav-btn" data-tour="users-roles" class:active=move || roles_tab.get() on:click=move |_| roles_tab.set(true)>
                    {t("角色")}
                    <span class="count">{move || accounts.roles.with(Vec::len)}</span>
                </button>
            </nav>
            <ErrorBox error=accounts.error />
            <Show when=move || roles_tab.get() fallback=move || view! { <UserTable accounts=accounts /> }>
                <RoleCards accounts=accounts />
            </Show>
            {move || match accounts.dialog.get() {
                Dialog::None => ().into_any(),
                Dialog::User(user) => view! { <UserForm accounts=accounts user=user /> }.into_any(),
                Dialog::Password(user) => view! { <ResetPassword accounts=accounts user=user /> }.into_any(),
                Dialog::DeleteUser(user) => view! { <DeleteUser accounts=accounts user=user /> }.into_any(),
                Dialog::Role(role) => view! { <RoleForm accounts=accounts role=role /> }.into_any(),
                Dialog::DeleteRole(role) => view! { <DeleteRole accounts=accounts role=role /> }.into_any(),
                Dialog::LdapTest => view! { <LdapTest accounts=accounts /> }.into_any(),
            }}
        </section>
    }
}

fn status_tag(user: &UserInfo) -> impl IntoView + use<> {
    let waiting = user.source != AuthSource::Local && user.last_login_at.is_none();
    let (class, text) = match (user.disabled, user.must_change_password) {
        (true, _) if waiting => ("tag warn", t("等你啟用")),
        (true, _) => ("tag plain", t("已停用")),
        (_, true) => ("tag warn", t("等對方改密碼")),
        _ => ("tag ok", t("啟用中")),
    };
    view! { <span class=class>{text}</span> }
}

#[component]
fn UserTable(accounts: Accounts) -> impl IntoView {
    let me = ctx().user.with_untracked(|user| user.as_ref().map(|user| user.id));
    let row = move |user: UserInfo| {
        let mine = Some(user.id) == me;
        let open = move |make: fn(UserInfo) -> Dialog, user: &UserInfo| {
            let user = user.clone();
            move |_| accounts.dialog.set(make(user.clone()))
        };
        view! {
            <tr class:dimmed=user.disabled>
                <td>
                    <strong>{user.display_name.clone()}</strong>
                    {mine.then(|| view! { " " <span class="tag info">{t("你")}</span> })}
                    <br />
                    <span class="muted mono">{user.username.clone()}</span>
                    {source_label(user.source).map(|label| view! { " " <span class="tag plain">{label}</span> })}
                </td>
                <td>{role_label(&user.role_name)}</td>
                <td>
                    {status_tag(&user)}
                    {user
                        .mfa
                        .then(|| {
                            view! {
                                " "
                                <span class="tag info" title=t("已啟用兩階段驗證")>
                                    <Icon name="shield" />
                                    <span class="sr-only">{t("已啟用兩階段驗證")}</span>
                                </span>
                            }
                        })}
                </td>
                <td>{user.connections}</td>
                <td>{user.last_login_at.as_deref().map_or_else(|| t("還沒登入過").to_owned(), local_time)}</td>
                <td class="row-actions">
                    <button class="icon-btn" title=t("編輯") aria-label=t("編輯") on:click=open(|user| Dialog::User(Some(user)), &user)>
                        <Icon name="edit" />
                    </button>
                    {(!mine && user.source == AuthSource::Local)
                        .then(|| {
                            view! {
                                <button class="icon-btn" title=t("重設密碼") aria-label=t("重設密碼") on:click=open(Dialog::Password, &user)>
                                    <Icon name="key" />
                                </button>
                            }
                        })}
                    {(!mine)
                        .then(|| {
                            view! {
                                <button class="icon-btn" title=t("刪除") aria-label=t("刪除") on:click=open(Dialog::DeleteUser, &user)>
                                    <Icon name="trash" />
                                </button>
                            }
                        })}
                </td>
            </tr>
        }
    };
    view! {
        <div class="table-wrap" data-tour="users-list">
            <table class="data">
                <thead>
                    <tr>
                        <th>{t("帳號")}</th>
                        <th>{t("角色")}</th>
                        <th>{t("狀態")}</th>
                        <th>{t("連線數")}</th>
                        <th>{t("最後登入")}</th>
                        <th><span class="sr-only">{t("操作")}</span></th>
                    </tr>
                </thead>
                <tbody>{move || accounts.users.get().into_iter().map(row).collect_view()}</tbody>
            </table>
        </div>
    }
}

/// 權限清單，沒有的權限用淡色列出，比較角色時一眼看得出差別
fn permission_list(granted: &[Permission]) -> impl IntoView + use<> {
    let granted = granted.to_vec();
    let line = move |permission: Permission| {
        let has = granted.contains(&permission);
        view! {
            <li class:off=!has>
                <Icon name=if has { "check" } else { "close" } />
                <span class="sr-only">{if has { t("可以：") } else { t("不可以：") }}</span>
                {server_text(permission.label())}
            </li>
        }
    };
    view! { <ul class="permission-list">{Permission::ALL.into_iter().map(line).collect_view()}</ul> }
}

#[component]
fn RoleCards(accounts: Accounts) -> impl IntoView {
    let card = move |role: RoleInfo| {
        let (for_edit, for_delete) = (role.clone(), role.clone());
        view! {
            <section class="panel role-card">
                <header class="panel-head">
                    <h2>{role_label(&role.name)}</h2>
                    {role.builtin.then(|| view! { <span class="tag plain">{t("內建")}</span> })}
                    <span class="muted">{tf("{0} 個帳號", &[&role.user_count])}</span>
                    <span class="spacer"></span>
                    {(!role.builtin)
                        .then(|| {
                            view! {
                                <button class="icon-btn" title=t("編輯") aria-label=t("編輯") on:click=move |_| accounts.dialog.set(Dialog::Role(Some(for_edit.clone())))>
                                    <Icon name="edit" />
                                </button>
                                <button class="icon-btn" title=t("刪除") aria-label=t("刪除") on:click=move |_| accounts.dialog.set(Dialog::DeleteRole(for_delete.clone()))>
                                    <Icon name="trash" />
                                </button>
                            }
                        })}
                </header>
                {permission_list(&role.permissions)}
            </section>
        }
    };
    view! {
        <p class="muted">{t("這裡只管 pgMote 的功能；能不能讀寫資料由 PostgreSQL 的角色決定。")}</p>
        <div class="role-cards">{move || accounts.roles.get().into_iter().map(card).collect_view()}</div>
    }
}

/// 新增或編輯帳號
#[component]
fn UserForm(accounts: Accounts, user: Option<UserInfo>) -> impl IntoView {
    let me = ctx().user.with_untracked(|me| me.as_ref().map(|me| me.id));
    let mine = user.as_ref().is_some_and(|user| Some(user.id) == me);
    let id = user.as_ref().map(|user| user.id);
    let username = RwSignal::new(String::new());
    let display_name = RwSignal::new(user.as_ref().map(|user| user.display_name.clone()).unwrap_or_default());
    // 新帳號預設給權限最少的內建角色
    let least = accounts.roles.with_untracked(|all| {
        all.iter().filter(|role| role.builtin).min_by_key(|role| role.permissions.len()).map(|role| role.id)
    });
    let role = RwSignal::new(user.as_ref().map(|user| user.role_id).or(least).unwrap_or_default());
    let disabled = RwSignal::new(user.as_ref().is_some_and(|user| user.disabled));
    let has_mfa = user.as_ref().is_some_and(|user| user.mfa);
    let locked = user.as_ref().is_some_and(|user| user.role_locked);
    let reset_mfa = RwSignal::new(false);
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let picked = move || accounts.roles.with(|all| all.iter().find(|item| item.id == role.get()).cloned());

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let (display_name, role_id) = (display_name.get_untracked(), role.get_untracked());
        spawn_local(async move {
            let result = match id {
                Some(id) => {
                    let body = UserUpdate {
                        display_name,
                        role_id,
                        disabled: disabled.get_untracked(),
                        reset_mfa: reset_mfa.get_untracked(),
                    };
                    api::put::<_, UserInfo>(&format!("/api/users/{id}"), &body).await
                }
                None => {
                    let password = password.get_untracked();
                    let body = UserCreate { username: username.get_untracked(), display_name, password, role_id };
                    api::post::<_, UserInfo>("/api/users", &body).await
                }
            };
            accounts.finish(result, error, busy);
        });
    };

    let title = match &user {
        Some(user) => tf("編輯帳號「{0}」", &[&user.username]),
        None => t("新增帳號").to_owned(),
    };
    view! {
        <Modal title=title on_close=move |_| accounts.close()>
            <form on:submit=submit>
                {id.is_none()
                    .then(|| {
                        view! {
                            <label>
                                {t("帳號名稱")}
                                <input type="text" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="32" autofocus required bind:value=username />
                                <small>{t("登入時要輸入。1 到 32 個英數、句點、底線或連字號，建立後不能改。")}</small>
                            </label>
                        }
                    })}
                <label>
                    {t("顯示名稱（選填）")}
                    <input type="text" autocomplete="off" maxlength="64" bind:value=display_name />
                </label>
                <label>
                    {t("角色")}
                    <select
                        disabled=mine || locked
                        prop:value=move || role.get().to_string()
                        on:change=move |e| role.set(event_target_value(&e).parse().unwrap_or_default())
                    >
                        {accounts
                            .roles
                            .get_untracked()
                            .into_iter()
                            .map(|item| {
                                let selected = item.id == role.get_untracked();
                                view! { <option value=item.id.to_string() selected=selected>{role_label(&item.name)}</option> }
                            })
                            .collect_view()}
                    </select>
                    {locked.then(|| view! { <small>{t("角色由公司帳號的群組決定，對方每次登入都會重新套用。")}</small> })}
                </label>
                {move || picked().map(|role| permission_list(&role.permissions))}
                {id.is_none()
                    .then(|| {
                        view! {
                            <label>
                                {t("第一組密碼")}
                                <input type="password" autocomplete="new-password" minlength="12" maxlength="128" required bind:value=password />
                                <small>{t("至少 12 個字元。對方第一次登入會先換成自己的密碼。")}</small>
                            </label>
                        }
                    })}
                {(id.is_some() && !mine)
                    .then(|| {
                        view! {
                            <label class="check">
                                <input type="checkbox" bind:checked=disabled />
                                {t("停用這個帳號")}
                            </label>
                            {has_mfa
                                .then(|| {
                                    view! {
                                        <label class="check">
                                            <input type="checkbox" bind:checked=reset_mfa />
                                            {t("清掉對方的兩階段驗證（手機遺失時用）")}
                                        </label>
                                    }
                                })}
                            <p class="notice info">{t("換角色、停用或清掉兩階段驗證會立刻登出對方，沒存檔的內容會消失。")}</p>
                        }
                    })}
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| accounts.close()>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {if id.is_some() { t("儲存") } else { t("新增帳號") }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn ResetPassword(accounts: Accounts, user: UserInfo) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let id = user.id;
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let body = UserPassword { password: password.get_untracked() };
        spawn_local(async move {
            let result = api::post::<_, IdResponse<i64>>(&format!("/api/users/{id}/password"), &body).await;
            accounts.finish(result, error, busy);
        });
    };
    view! {
        <Modal title=tf("重設「{0}」的密碼", &[&user.username]) on_close=move |_| accounts.close()>
            <form on:submit=submit>
                <label>
                    {t("新密碼")}
                    <input type="password" autocomplete="new-password" minlength="12" maxlength="128" autofocus required bind:value=password />
                    <small>{t("至少 12 個字元。對方下次登入會先換成自己的密碼。")}</small>
                </label>
                <p class="notice info">{t("重設後對方會立刻被登出。對方的連線與已存的密碼都會保留。")}</p>
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| accounts.close()>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {t("重設密碼")}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn DeleteUser(accounts: Accounts, user: UserInfo) -> impl IntoView {
    let id = user.id;
    let others = accounts.users.with_untracked(|all| all.iter().filter(|other| other.id != id).cloned().collect::<Vec<_>>());
    let me = ctx().user.with_untracked(|me| me.as_ref().map(|me| me.id));
    // 預設留給自己，不會因為沒注意就把連線刪掉
    let heir = RwSignal::new(me.map(|id| id.to_string()).unwrap_or_default());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let confirm = move |_| {
        busy.set(true);
        let body = UserDelete { transfer_to: heir.get_untracked().parse().ok() };
        spawn_local(async move {
            let result = api::delete_with::<_, IdResponse<i64>>(&format!("/api/users/{id}"), &body).await;
            accounts.finish(result, error, busy);
        });
    };
    view! {
        <Modal title=tf("刪除帳號「{0}」", &[&user.username]) on_close=move |_| accounts.close()>
            <ul class="plain">
                <li>
                    {if user.source == AuthSource::Local {
                        t("對方會立刻被登出，之後不能再登入。")
                    } else {
                        t("對方會立刻被登出；之後用公司帳號登入會重新建立帳號。不想讓對方進來，請改用「停用」。")
                    }}
                </li>
                <li>{t("對方的偏好、查詢歷史與常用語句一起刪除，無法復原。")}</li>
                <li>{t("稽核紀錄會保留。")}</li>
            </ul>
            <label>
                {if user.connections > 0 {
                    tf("對方的 {0} 條連線與檔案空間裡的檔案", &[&user.connections])
                } else {
                    t("對方檔案空間裡的檔案").to_owned()
                }}
                <select bind:value=heir>
                    {others
                        .into_iter()
                        .map(|other| {
                            let selected = Some(other.id) == me;
                            view! {
                                <option value=other.id.to_string() selected=selected>
                                    {tf("轉給 {0}", &[&other.username])}
                                </option>
                            }
                        })
                        .collect_view()}
                    <option value="">{t("一起刪除")}</option>
                </select>
            </label>
            <Show
                when=move || heir.with(String::is_empty)
                fallback=|| view! { <p class="muted">{t("檔案會放進接手帳號的檔案空間，資料夾名稱是 from- 加上被刪除的帳號。")}</p> }
            >
                <p class="notice warn">{t("連線設定、已存的密碼與私鑰、檔案空間裡的檔案會一併刪除，無法復原。")}</p>
            </Show>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| accounts.close()>
                    {t("取消")}
                </button>
                <button class="btn danger" disabled=move || busy.get() on:click=confirm>
                    {t("刪除帳號")}
                </button>
            </div>
        </Modal>
    }
}

/// 查一個 LDAP 帳號登入後會是誰、有哪些群組、拿到什麼角色
#[component]
fn LdapTest(accounts: Accounts) -> impl IntoView {
    let username = RwSignal::new(String::new());
    let found = RwSignal::new(None::<AuthTestResult>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        found.set(None);
        error.set(None);
        let body = AuthTest { username: username.get_untracked() };
        spawn_local(async move {
            match api::post::<_, AuthTestResult>("/api/auth/test", &body).await {
                Ok(result) => _ = found.try_set(Some(result)),
                Err(e) => _ = error.try_set(Some(e)),
            }
            let _ = busy.try_set(false);
        });
    };
    let result = |found: AuthTestResult| {
        let groups = found.groups.iter().map(|group| view! { <li class="mono">{group.clone()}</li> }).collect_view();
        view! {
            <dl class="pairs">
                <dt>{t("角色")}</dt>
                <dd>
                    {match &found.role {
                        Some(role) => view! { <span class="tag ok">{role_label(role)}</span> }.into_any(),
                        None => view! { <span class="tag warn">{t("沒有對應的角色，不能登入")}</span> }.into_any(),
                    }}
                </dd>
                <dt>{t("帳號名稱")}</dt>
                <dd class="mono">{found.username}</dd>
                <dt>{t("顯示名稱")}</dt>
                <dd>{found.display_name}</dd>
                <dt>"DN"</dt>
                <dd class="mono">{found.dn}</dd>
                <dt>{t("群組")}</dt>
                <dd>
                    {if found.groups.is_empty() {
                        view! { <span class="muted">{t("沒有查到群組")}</span> }.into_any()
                    } else {
                        view! { <ul class="plain">{groups}</ul> }.into_any()
                    }}
                </dd>
            </dl>
        }
    };
    view! {
        <Modal title=t("測試 LDAP 對應") on_close=move |_| accounts.close()>
            <form on:submit=submit>
                <label>
                    {t("LDAP 帳號")}
                    <input type="text" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="256" autofocus required bind:value=username />
                    <small>{t("只查詢，不會登入也不會建立帳號，不需要對方的密碼。")}</small>
                </label>
                <ErrorBox error=error />
                {move || found.get().map(result)}
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| accounts.close()>
                        {t("關閉")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {move || if busy.get() { t("查詢中…") } else { t("查詢") }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

/// 新增或編輯自訂角色
#[component]
fn RoleForm(accounts: Accounts, role: Option<RoleInfo>) -> impl IntoView {
    let id = role.as_ref().map(|role| role.id);
    let used = role.as_ref().is_some_and(|role| role.user_count > 0);
    let name = RwSignal::new(role.as_ref().map(|role| role.name.clone()).unwrap_or_default());
    let permissions = RwSignal::new(role.map(|role| role.permissions).unwrap_or_default());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let body = RoleWrite { name: name.get_untracked(), permissions: permissions.get_untracked() };
        spawn_local(async move {
            let result = match id {
                Some(id) => api::put::<_, RoleInfo>(&format!("/api/roles/{id}"), &body).await,
                None => api::post::<_, RoleInfo>("/api/roles", &body).await,
            };
            accounts.finish(result, error, busy);
        });
    };
    let choice = move |permission: Permission| {
        let toggle = move |e| {
            let on = event_target_checked(&e);
            permissions.update(|list| {
                list.retain(|item| *item != permission);
                if on {
                    list.push(permission);
                }
            });
        };
        view! {
            <label class="check">
                <input type="checkbox" prop:checked=move || permissions.with(|list| list.contains(&permission)) on:change=toggle />
                {server_text(permission.label())}
            </label>
        }
    };
    view! {
        <Modal title=if id.is_some() { t("編輯角色") } else { t("新增角色") } on_close=move |_| accounts.close()>
            <form on:submit=submit>
                <label>
                    {t("角色名稱")}
                    <input type="text" autocomplete="off" maxlength="32" autofocus required bind:value=name />
                </label>
                <fieldset class="permission-pick">
                    <legend>{t("可以使用的功能")}</legend>
                    {Permission::ALL.into_iter().map(choice).collect_view()}
                </fieldset>
                <Show when=move || permissions.with(|list| list.contains(&Permission::UsersManage))>
                    <p class="notice warn">{t("能管理帳號的人可以把自己以外的帳號換成任何角色，等同管理員。")}</p>
                </Show>
                {used.then(|| view! { <p class="notice info">{t("儲存後，使用這個角色的人會立刻被登出，重新登入就是新的權限。")}</p> })}
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| accounts.close()>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {if id.is_some() { t("儲存") } else { t("新增角色") }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn DeleteRole(accounts: Accounts, role: RoleInfo) -> impl IntoView {
    let id = role.id;
    let used = role.user_count > 0;
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let confirm = move |_| {
        busy.set(true);
        spawn_local(async move {
            let result = api::delete::<IdResponse<i64>>(&format!("/api/roles/{id}")).await;
            accounts.finish(result, error, busy);
        });
    };
    view! {
        <Modal title=tf("刪除角色「{0}」", &[&role.name]) on_close=move |_| accounts.close()>
            <p>
                {if used {
                    tf("還有 {0} 個帳號使用這個角色，先把這些帳號換到別的角色才能刪除。", &[&role.user_count])
                } else {
                    t("沒有帳號使用這個角色，刪除後無法復原。").to_owned()
                }}
            </p>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| accounts.close()>
                    {t("取消")}
                </button>
                <button class="btn danger" disabled=move || busy.get() || used on:click=confirm>
                    {t("刪除")}
                </button>
            </div>
        </Modal>
    }
}
