//! 兩階段驗證：登入的第二步、設定與移除

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, AuthState, Empty, MfaCode, MfaLogin, MfaMethod, MfaPassword, MfaStatus, RecoveryCodes, TotpSecret,
};

use crate::{
    api,
    ctx::ctx,
    pages::auth::{AuthCard, logout},
    ui::{ErrorBox, Modal, copy_text, download},
};

/// 重新讀登入階段；設定或移除後可能要換頁
async fn refresh_state() {
    if let Ok(state) = api::get::<AuthState>("/api/auth/state").await {
        ctx().signed(state);
    }
}

/// 驗證器 App 的 6 位數字
#[component]
fn CodeInput(code: RwSignal<String>) -> impl IntoView {
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    view! {
        <label>
            {t("驗證器 App 上的 6 位數字")}
            <input
                node_ref=input
                class="mfa-code"
                type="text"
                inputmode="numeric"
                autocomplete="one-time-code"
                maxlength="7"
                required
                bind:value=code
            />
        </label>
    }
}

/// 密碼通過後輸入驗證碼
#[component]
pub fn MfaLoginPage() -> impl IntoView {
    let code = RwSignal::new(String::new());
    let recovery = RwSignal::new(false);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let has_recovery = move || ctx().methods.with(|methods| methods.contains(&MfaMethod::Recovery));

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let method = if recovery.get_untracked() { MfaMethod::Recovery } else { MfaMethod::Totp };
        let request = MfaLogin { method, code: code.get_untracked() };
        spawn_local(async move {
            match api::post::<_, AuthState>("/api/auth/mfa", &request).await {
                Ok(state) => ctx().signed(state),
                Err(e) => {
                    code.set(String::new());
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    let switch = move |_| {
        code.set(String::new());
        error.set(None);
        recovery.update(|value| *value = !*value);
    };

    view! {
        <AuthCard title=t("兩階段驗證") lead=t("密碼正確，再輸入驗證碼就完成登入。")>
            <form on:submit=submit>
                <Show when=move || recovery.get() fallback=move || view! { <CodeInput code=code /> }>
                    <label>
                        {t("備用碼")}
                        <input class="mono" type="text" autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="32" placeholder="XXXX-XXXX-XXXX-XXXX" autofocus required bind:value=code />
                        <small>{t("啟用時存下來的那 10 組，每組只能用一次。")}</small>
                    </label>
                </Show>
                <ErrorBox error=error />
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {move || if busy.get() { t("驗證中…") } else { t("登入") }}
                </button>
                <p class="mfa-links">
                    <Show when=has_recovery>
                        <button class="link-btn" type="button" on:click=switch>
                            {move || if recovery.get() { t("改用驗證器 App") } else { t("手機不在身邊？改用備用碼") }}
                        </button>
                    </Show>
                    <button class="link-btn" type="button" on:click=move |_| ctx().signed(AuthState::login_required())>
                        {t("重新輸入帳號與密碼")}
                    </button>
                </p>
                <p class="muted small">{t("手機與備用碼都遺失時，請管理員在「帳號與角色」重設；管理員自己遺失時，在主機上執行 pgmote reset-admin。")}</p>
            </form>
        </AuthCard>
    }
}

#[derive(Clone)]
enum Step {
    Loading,
    Off,
    Secret(TotpSecret),
    Codes(Vec<String>),
    On(MfaStatus),
}

#[component]
fn MfaPanel(#[prop(into)] on_close: Callback<()>, cancel: &'static str) -> impl IntoView {
    let step = RwSignal::new(Step::Loading);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    spawn_local(async move {
        match api::get::<MfaStatus>("/api/me/mfa").await {
            Ok(status) => step.set(if status.totp { Step::On(status) } else { Step::Off }),
            Err(e) => error.set(Some(e)),
        }
    });

    view! {
        {move || match step.get() {
            Step::Loading => ().into_any(),
            Step::Off => view! { <Start step=step error=error busy=busy on_close=on_close cancel=cancel /> }.into_any(),
            Step::Secret(secret) => view! { <Confirm secret=secret step=step error=error busy=busy on_close=on_close cancel=cancel /> }.into_any(),
            Step::Codes(codes) => view! { <Codes codes=codes on_close=on_close /> }.into_any(),
            Step::On(status) => view! { <Enabled status=status error=error busy=busy on_close=on_close /> }.into_any(),
        }}
    }
}

/// 輸入密碼開始設定
#[component]
fn Start(
    step: RwSignal<Step>,
    error: RwSignal<Option<ApiError>>,
    busy: RwSignal<bool>,
    on_close: Callback<()>,
    cancel: &'static str,
) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let request = MfaPassword { password: password.get_untracked() };
        spawn_local(async move {
            let result = api::post::<_, TotpSecret>("/api/me/mfa/totp", &request).await;
            busy.set(false);
            error.set(result.as_ref().err().cloned());
            if let Ok(secret) = result {
                step.set(Step::Secret(secret));
            }
        });
    };
    view! {
        <form on:submit=submit>
            <p>{t("啟用後，登入除了密碼還要輸入手機上的 6 位數字；別人知道你的密碼也進不來。")}</p>
            <p class="muted">{t("先在手機裝好驗證器 App，例如 Google Authenticator、Microsoft Authenticator 或 1Password。")}</p>
            <label>
                {t("你的 pgMote 密碼")}
                <input type="password" autocomplete="current-password" autofocus required bind:value=password />
            </label>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_close.run(())>
                    {cancel}
                </button>
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {t("開始設定")}
                </button>
            </div>
        </form>
    }
}

/// 把密鑰登記到手機，再用驗證碼確認
#[component]
fn Confirm(
    secret: TotpSecret,
    step: RwSignal<Step>,
    error: RwSignal<Option<ApiError>>,
    busy: RwSignal<bool>,
    on_close: Callback<()>,
    cancel: &'static str,
) -> impl IntoView {
    let code = RwSignal::new(String::new());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let request = MfaCode { code: code.get_untracked() };
        spawn_local(async move {
            let result = api::post::<_, RecoveryCodes>("/api/me/mfa/totp/verify", &request).await;
            busy.set(false);
            error.set(result.as_ref().err().cloned());
            match result {
                Ok(reply) => step.set(Step::Codes(reply.recovery_codes)),
                Err(_) => code.set(String::new()),
            }
        });
    };
    let letters = secret.secret.chars().collect::<Vec<_>>();
    let shown = letters.chunks(4).map(|part| part.iter().collect::<String>()).collect::<Vec<_>>().join(" ");
    let account = ctx().user.with_untracked(|user| user.as_ref().map(|user| user.username.clone())).unwrap_or_default();
    view! {
        <form on:submit=submit>
            <ol class="mfa-steps">
                <li>
                    <p>{tf("在驗證器 App 選「手動輸入金鑰」，帳號填 {0}，類型選「依時間」，金鑰填：", &[&format!("pgMote:{account}")])}</p>
                    <p class="mfa-secret">
                        <code>{shown}</code>
                        <button class="btn small" type="button" on:click=move |_| copy_text(&secret.secret)>
                            {t("複製")}
                        </button>
                    </p>
                    <p class="muted small">
                        {t("驗證器裝在這台電腦上時：")}
                        <a href=secret.uri>{t("直接開啟")}</a>
                    </p>
                </li>
                <li>
                    <CodeInput code=code />
                </li>
            </ol>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_close.run(())>
                    {cancel}
                </button>
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {t("啟用")}
                </button>
            </div>
        </form>
    }
}

/// 只出現一次的備用碼
#[component]
fn Codes(codes: Vec<String>, on_close: Callback<()>) -> impl IntoView {
    let text = StoredValue::new(codes.join("\n") + "\n");
    view! {
        <p class="notice ok">{t("已啟用兩階段驗證。")}</p>
        <p>{t("手機不在身邊時用這 10 組備用碼登入，每組只能用一次。只會顯示這一次，請存在安全的地方。")}</p>
        <ul class="recovery-codes">{codes.into_iter().map(|code| view! { <li>{code}</li> }).collect_view()}</ul>
        <div class="actions">
            <button class="btn" type="button" on:click=move |_| text.with_value(|text| copy_text(text))>
                {t("全部複製")}
            </button>
            <button class="btn" type="button" on:click=move |_| text.with_value(|text| download("pgmote-recovery-codes.txt", "text/plain", text))>
                {t("存成檔案")}
            </button>
            <button class="btn primary" type="button" on:click=move |_| on_close.run(())>
                {t("我已經存好了")}
            </button>
        </div>
    }
}

#[component]
fn Enabled(
    status: MfaStatus,
    error: RwSignal<Option<ApiError>>,
    busy: RwSignal<bool>,
    on_close: Callback<()>,
) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let request = MfaPassword { password: password.get_untracked() };
        spawn_local(async move {
            match api::delete_with::<_, Empty>("/api/me/mfa/totp", &request).await {
                Ok(_) => on_close.run(()),
                Err(e) => {
                    error.set(Some(e));
                    busy.set(false);
                }
            }
        });
    };
    let few = status.recovery_left <= 3;
    view! {
        <p class="notice" class:ok=!few class:warn=few>
            {tf("已啟用驗證器 App，還有 {0} 組備用碼沒用過。", &[&status.recovery_left])}
        </p>
        <form on:submit=submit>
            <h3>{t("移除")}</h3>
            <p>{t("要換手機或重新產生備用碼時，先移除再重新設定。移除後登入只需要密碼，備用碼一起失效。")}</p>
            {status
                .required
                .then(|| view! { <p class="notice warn">{t("這裡規定每個帳號都要啟用。移除後會立刻離開目前的畫面，重新設定完才能繼續，沒存檔的內容會消失。")}</p> })}
            <label>
                {t("你的 pgMote 密碼")}
                <input type="password" autocomplete="current-password" required bind:value=password />
            </label>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_close.run(())>
                    {t("關閉")}
                </button>
                <button class="btn danger" type="submit" disabled=move || busy.get()>
                    {t("移除兩階段驗證")}
                </button>
            </div>
        </form>
    }
}

/// 管理自己的兩階段驗證
#[component]
pub fn MfaDialog(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let close = Callback::new(move |()| {
        on_close.run(());
        spawn_local(refresh_state());
    });
    view! {
        <Modal title=t("兩階段驗證") guide=&crate::guide::MFA on_close=close>
            <MfaPanel on_close=close cancel=t("取消") />
        </Modal>
    }
}

/// 規定要啟用時，設定完才進得去
#[component]
pub fn MfaSetup() -> impl IntoView {
    let enabled = move || spawn_local(async {
        match api::get::<MfaStatus>("/api/me/mfa").await {
            Ok(status) if status.totp => refresh_state().await,
            _ => logout(),
        }
    });
    view! {
        <AuthCard title=t("設定兩階段驗證") lead=t("這裡規定每個帳號都要啟用兩階段驗證，設定完就能開始使用。")>
            <MfaPanel on_close=move |()| enabled() cancel=t("登出") />
        </AuthCard>
    }
}
