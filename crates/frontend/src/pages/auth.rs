//! 首次設定與登入頁

use crate::i18n::{server_text, t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, AuthProvider, AuthSource, AuthState, Items, LoginProblem, LoginRequest, PasswordChangeRequest, SetupRequest,
};
use wasm_bindgen::JsValue;

use crate::{
    api,
    ctx::{ctx, last_source, last_username, navigate},
    icons::Icon,
    ui::{Brand, ErrorBox, Modal},
};

fn mismatch() -> ApiError {
    ApiError { code: "mismatch".into(), message: t("兩次輸入的密碼不一樣").into(), ..ApiError::default() }
}

#[component]
pub fn AuthCard(#[prop(into)] title: String, #[prop(into)] lead: String, children: Children) -> impl IntoView {
    view! {
        <main class="auth-page">
            <section class="auth-card">
                <Brand />
                <h1>{title}</h1>
                <p class="muted">{lead}</p>
                {children()}
            </section>
        </main>
    }
}

#[component]
pub fn Setup() -> impl IntoView {
    let code = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let confirm = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        if password.get_untracked() != confirm.get_untracked() {
            error.set(Some(mismatch()));
            return;
        }
        busy.set(true);
        let request = SetupRequest { setup_code: code.get_untracked(), password: password.get_untracked() };
        spawn_local(async move {
            match api::post::<_, AuthState>("/api/auth/setup", &request).await {
                Ok(state) => {
                    password.set(String::new());
                    confirm.set(String::new());
                    navigate("/");
                    ctx().signed(state);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthCard title=t("首次設定") lead=t("設定碼印在啟動 pgMote 的終端機上，只能用一次。")>
            <form on:submit=submit>
                <label>
                    {t("設定碼")}
                    <input
                        class="mono"
                        type="text"
                        autocomplete="off"
                        spellcheck="false"
                        placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"
                        required
                        bind:value=code
                    />
                </label>
                <label>
                    {t("管理員密碼")}
                    <input type="password" autocomplete="new-password" minlength="12" maxlength="128" required bind:value=password />
                    <small>{t("至少 12 個字元，登入時的帳號是 admin。連線密碼會用它衍生的金鑰加密，忘記就要重設。")}</small>
                </label>
                <label>
                    {t("再輸入一次")}
                    <input type="password" autocomplete="new-password" required bind:value=confirm />
                </label>
                <ErrorBox error=error />
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {move || if busy.get() { t("設定中…") } else { t("建立管理員") }}
                </button>
            </form>
        </AuthCard>
    }
}

/// 外部登入沒有成功時，網址帶著原因；讀完就從網址拿掉
fn take_problem() -> Option<ApiError> {
    let hash = window().location().hash().ok()?;
    let problem = LoginProblem::from_key(hash.strip_prefix("#login=")?)?;
    if let Ok(history) = window().history() {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some("/"));
    }
    Some(ApiError { code: problem.key().into(), message: server_text(problem.message()), ..ApiError::default() })
}

fn provider_name(provider: &AuthProvider) -> String {
    match (provider.id, provider.label.is_empty()) {
        (AuthSource::Local, _) => t("pgMote 帳號").to_owned(),
        (_, false) => provider.label.clone(),
        (AuthSource::Ldap, _) => t("LDAP 帳號").to_owned(),
        _ => t("公司帳號").to_owned(),
    }
}

/// 轉到公司的登入服務；登入前的頁面不能用程式送出，直接用連結
fn provider_link(provider: &AuthProvider) -> impl IntoView + use<> {
    let href = match provider.id {
        AuthSource::Proxy => "/api/auth/proxy",
        _ => "/api/auth/oidc/start",
    };
    view! {
        <a class="btn wide" href=href>
            <Icon name="key" />
            {tf("用「{0}」登入", &[&provider_name(provider)])}
        </a>
    }
}

#[component]
pub fn Login() -> impl IntoView {
    // 登出或登入過期後，不把上一個人寫的 SQL 留在瀏覽器
    crate::workspace::layout::forget();
    let problem = RwSignal::new(take_problem());
    let providers = RwSignal::new(None::<Vec<AuthProvider>>);
    spawn_local(async move {
        let found = match api::get::<Items<AuthProvider>>("/api/auth/providers").await {
            Ok(list) => list.items,
            Err(e) => {
                problem.set(Some(e));
                vec![AuthProvider { id: AuthSource::Local, label: String::new() }]
            }
        };
        let _ = providers.try_set(Some(found));
    });
    move || {
        providers.get().map(|all| {
            let (typed, linked) = all.into_iter().partition::<Vec<_>, _>(|provider| provider.id.asks_password());
            let lead = if typed.is_empty() { t("用公司的帳號登入。") } else { t("輸入帳號與密碼，解開已儲存的連線。") };
            let both = !typed.is_empty() && !linked.is_empty();
            view! {
                <AuthCard title=t("登入") lead=lead>
                    <ErrorBox error=problem />
                    {(!typed.is_empty()).then(|| view! { <LoginForm providers=typed problem=problem /> })}
                    {both.then(|| view! { <p class="or-line">{t("或")}</p> })}
                    {linked.iter().map(provider_link).collect_view()}
                </AuthCard>
            }
        })
    }
}

/// 帳號與密碼的表單；同時開放 pgMote 帳號與 LDAP 時先選一種
#[component]
fn LoginForm(providers: Vec<AuthProvider>, problem: RwSignal<Option<ApiError>>) -> impl IntoView {
    let known = last_username();
    let ask_name = known.is_empty();
    let last = last_source();
    let first = providers.iter().map(|provider| provider.id).find(|id| Some(*id) == last).unwrap_or(providers[0].id);
    let source = RwSignal::new(first);
    let username = RwSignal::new(known);
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        problem.set(None);
        let request = LoginRequest { username: username.get_untracked(), password: password.get_untracked() };
        let path = if source.get_untracked() == AuthSource::Ldap { "/api/auth/ldap" } else { "/api/auth/login" };
        spawn_local(async move {
            match api::post::<_, AuthState>(path, &request).await {
                Ok(state) => {
                    password.set(String::new());
                    ctx().signed(state);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let choice = move |provider: &AuthProvider| {
        let id = provider.id;
        view! {
            <button
                type="button"
                class:active=move || source.get() == id
                aria-pressed=move || (source.get() == id).to_string()
                on:click=move |_| {
                    source.set(id);
                    error.set(None);
                }
            >
                {provider_name(provider)}
            </button>
        }
    };
    let local = providers.iter().any(|provider| provider.id == AuthSource::Local);

    view! {
        <form on:submit=submit>
            {(providers.len() > 1).then(|| view! { <div class="segmented">{providers.iter().map(choice).collect_view()}</div> })}
            <label>
                {t("帳號")}
                <input
                    type="text"
                    autocomplete="username"
                    autocapitalize="none"
                    spellcheck="false"
                    maxlength=move || if source.get() == AuthSource::Ldap { "256" } else { "32" }
                    autofocus=ask_name
                    required
                    bind:value=username
                />
            </label>
            <label>
                {t("密碼")}
                <input type="password" autocomplete="current-password" autofocus=!ask_name required bind:value=password />
            </label>
            <ErrorBox error=error />
            <button class="btn primary" type="submit" disabled=move || busy.get()>
                {move || if busy.get() { t("驗證中…") } else { t("登入") }}
            </button>
            {local
                .then(|| {
                    view! {
                        <p class="muted small" class:hidden=move || source.get() != AuthSource::Local>
                            {t("忘記密碼請找管理員重設；管理員自己忘記時，在主機上執行 pgmote reset-admin。")}
                        </p>
                    }
                })}
        </form>
    }
}

/// 輸入目前與新的密碼；成功後伺服器會登出這個帳號的所有瀏覽器
#[component]
fn PasswordForm(#[prop(into)] on_cancel: Callback<()>, cancel: &'static str) -> impl IntoView {
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let confirm = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        if new.get_untracked() != confirm.get_untracked() {
            error.set(Some(mismatch()));
            return;
        }
        busy.set(true);
        let request =
            PasswordChangeRequest { current_password: current.get_untracked(), new_password: new.get_untracked() };
        spawn_local(async move {
            match api::post::<_, AuthState>("/api/auth/password", &request).await {
                Ok(state) => ctx().signed(state),
                Err(e) => {
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };

    view! {
        <form on:submit=submit>
            <label>
                {t("目前的密碼")}
                <input type="password" autocomplete="current-password" autofocus required bind:value=current />
            </label>
            <label>
                {t("新密碼")}
                <input type="password" autocomplete="new-password" minlength="12" maxlength="128" required bind:value=new />
                <small>{t("至少 12 個字元。")}</small>
            </label>
            <label>
                {t("再輸入一次新密碼")}
                <input type="password" autocomplete="new-password" required bind:value=confirm />
            </label>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_cancel.run(())>
                    {cancel}
                </button>
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {t("變更密碼")}
                </button>
            </div>
        </form>
    }
}

/// 變更自己密碼的對話框
#[component]
pub fn PasswordDialog(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    view! {
        <Modal title=t("變更密碼") guide=&crate::guide::PASSWORD on_close=on_close>
            <p class="notice warn">{t("變更後你在所有瀏覽器都會被登出，已開啟的資料庫連線會關閉。")}</p>
            <PasswordForm on_cancel=on_close cancel=t("取消") />
        </Modal>
    }
}

/// 第一次用管理員給的密碼登入時，先換成自己的密碼
#[component]
pub fn FirstPassword() -> impl IntoView {
    view! {
        <AuthCard title=t("設定你自己的密碼") lead=t("目前的密碼是管理員設的。換成只有你知道的密碼，再用新密碼登入就能開始使用。")>
            <PasswordForm on_cancel=move |_| logout() cancel=t("登出") />
        </AuthCard>
    }
}

/// 登出並回到登入頁
pub fn logout() {
    spawn_local(async move {
        let _ = api::post::<_, AuthState>("/api/auth/logout", &pgmote_shared::Empty {}).await;
        ctx().signed(AuthState::login_required());
    });
}
