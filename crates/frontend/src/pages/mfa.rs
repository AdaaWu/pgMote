//! 兩階段驗證：登入的第二步、設定與移除

use crate::i18n::{t, tf};
use std::time::Duration;

use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, AuthState, Empty, MailSent, MfaCode, MfaEmail, MfaLogin, MfaMethod, MfaPassword, MfaStatus,
    RecoveryCodes, TotpSecret,
};

use crate::{
    api,
    ctx::ctx,
    pages::auth::{AuthCard, logout},
    qr::Qr,
    ui::{ErrorBox, Modal, copy_text, download},
};

/// 重新讀登入階段；設定或移除後可能要換頁
async fn refresh_state() {
    if let Ok(state) = api::get::<AuthState>("/api/auth/state").await {
        ctx().signed(state);
    }
}

/// 出現時就取得游標的輸入欄；換步驟時瀏覽器不會處理 autofocus
fn focused() -> NodeRef<leptos::html::Input> {
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    input
}

/// 6 位數字的驗證碼
#[component]
fn CodeInput(code: RwSignal<String>, label: &'static str) -> impl IntoView {
    let input = focused();
    view! {
        <label>
            {label}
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

/// 每 60 秒只能寄一封，按鈕上倒數
const RESEND_SECS: u64 = 60;

/// 登入驗證碼的寄送狀態；換方式再換回來也留著
#[derive(Clone, Copy)]
struct Mailer {
    sent_to: RwSignal<Option<String>>,
    sending: RwSignal<bool>,
    wait: RwSignal<u64>,
    error: RwSignal<Option<ApiError>>,
}

impl Mailer {
    fn new(error: RwSignal<Option<ApiError>>) -> Self {
        let wait = RwSignal::new(0u64);
        let tick = move || {
            if wait.get_untracked() > 0 {
                wait.update(|left| *left -= 1);
            }
        };
        let timer = set_interval_with_handle(tick, Duration::from_secs(1)).ok();
        on_cleanup(move || {
            if let Some(timer) = timer {
                timer.clear();
            }
        });
        Self { sent_to: RwSignal::new(None), sending: RwSignal::new(false), wait, error }
    }

    fn send(self) {
        self.sending.set(true);
        spawn_local(async move {
            let result = api::post::<_, MailSent>("/api/auth/mfa/send", &Empty {}).await;
            self.sending.set(false);
            self.error.set(result.as_ref().err().cloned());
            match result {
                Ok(reply) => {
                    self.sent_to.set(Some(reply.sent_to));
                    self.wait.set(RESEND_SECS);
                }
                Err(e) => self.wait.set(e.retry_after_secs.unwrap_or(0)),
            }
        });
    }
}

#[component]
fn SendCode(mailer: Mailer) -> impl IntoView {
    let Mailer { sent_to, sending, wait, .. } = mailer;
    view! {
        {move || sent_to.get().map(|to| view! { <p class="notice ok">{tf("驗證碼已寄到 {0}，10 分鐘內有效。", &[&to])}</p> })}
        <button class="btn wide" type="button" disabled=move || sending.get() || (wait.get() > 0) on:click=move |_| mailer.send()>
            {move || match (sending.get(), wait.get()) {
                (true, _) => t("寄送中…").to_owned(),
                (_, secs) if secs > 0 => tf("{0} 秒後可以重寄", &[&secs]),
                _ if sent_to.with(Option::is_some) => t("重寄驗證碼").to_owned(),
                _ => t("把驗證碼寄到信箱").to_owned(),
            }}
        </button>
    }
}

fn switch_label(method: MfaMethod) -> &'static str {
    match method {
        MfaMethod::Totp => t("改用驗證器 App"),
        MfaMethod::Email => t("改用信箱驗證碼"),
        MfaMethod::Recovery => t("手機不在身邊？改用備用碼"),
    }
}

/// 密碼通過後輸入驗證碼
#[component]
pub fn MfaLoginPage() -> impl IntoView {
    let methods = ctx().methods.get_untracked();
    let first = methods.first().copied().unwrap_or(MfaMethod::Totp);
    let code = RwSignal::new(String::new());
    let method = RwSignal::new(first);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let mailer = Mailer::new(error);
    if first == MfaMethod::Email {
        mailer.send();
    }

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        let request = MfaLogin { method: method.get_untracked(), code: code.get_untracked() };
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
    let switch = move |to: MfaMethod| {
        code.set(String::new());
        error.set(None);
        method.set(to);
    };
    let fields = move || match method.get() {
        MfaMethod::Totp => view! { <CodeInput code=code label=t("驗證器 App 上的 6 位數字") /> }.into_any(),
        MfaMethod::Email => {
            view! {
                <SendCode mailer=mailer />
                <CodeInput code=code label=t("信裡的 6 位數字") />
            }
                .into_any()
        }
        MfaMethod::Recovery => {
            view! {
                <label>
                    {t("備用碼")}
                    <input class="mono" type="text" autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="32" placeholder="XXXX-XXXX-XXXX-XXXX" node_ref=focused() required bind:value=code />
                    <small>{t("啟用時存下來的那 10 組，每組只能用一次。")}</small>
                </label>
            }
                .into_any()
        }
    };

    view! {
        <AuthCard title=t("兩階段驗證") lead=t("密碼正確，再輸入驗證碼就完成登入。")>
            <form on:submit=submit>
                {fields}
                <ErrorBox error=error />
                <button class="btn primary" type="submit" disabled=move || busy.get()>
                    {move || if busy.get() { t("驗證中…") } else { t("登入") }}
                </button>
                <p class="mfa-links">
                    {methods
                        .into_iter()
                        .map(|to| {
                            view! {
                                <button class="link-btn" type="button" hidden=move || method.get() == to on:click=move |_| switch(to)>
                                    {switch_label(to)}
                                </button>
                            }
                        })
                        .collect_view()}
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
    /// 正在讀目前的狀態
    Loading,
    /// 最後一種方式移除了
    Closed,
    /// 列出兩種方式
    Overview(MfaStatus),
    Start(MfaMethod),
    Secret(TotpSecret),
    /// 信已寄出
    Mailed(String),
    Codes(Vec<String>),
    Remove(MfaMethod, MfaStatus),
}

impl Step {
    /// 已經有另一種方式時沒有新的備用碼，回到清單
    fn after_enabling(reply: RecoveryCodes) -> Self {
        if reply.recovery_codes.is_empty() { Self::Loading } else { Self::Codes(reply.recovery_codes) }
    }
}

#[derive(Clone, Copy)]
struct Panel {
    step: RwSignal<Step>,
    error: RwSignal<Option<ApiError>>,
    busy: RwSignal<bool>,
    /// 有清單可以返回
    listed: RwSignal<bool>,
    on_close: Callback<()>,
    cancel: &'static str,
}

impl Panel {
    /// 沒啟用過、也沒有郵件伺服器時只有一條路，直接開始
    fn load(self) {
        spawn_local(async move {
            match api::get::<MfaStatus>("/api/me/mfa").await {
                Ok(status) if !status.enabled() && !status.mail_ready => self.go(Step::Start(MfaMethod::Totp)),
                Ok(status) => {
                    self.listed.set(true);
                    self.go(Step::Overview(status));
                }
                Err(e) => self.error.set(Some(e)),
            }
        });
    }

    fn go(self, step: Step) {
        self.busy.set(false);
        self.error.set(None);
        self.step.set(step);
    }

    fn back(self) {
        if self.listed.get_untracked() { self.load() } else { self.on_close.run(()) }
    }

    /// 送出後依結果換到下一步
    fn run(self, next: impl Future<Output = Result<Step, ApiError>> + 'static) {
        self.busy.set(true);
        spawn_local(async move {
            match next.await {
                Ok(Step::Closed) => self.on_close.run(()),
                Ok(Step::Loading) => self.load(),
                Ok(step) => self.go(step),
                Err(e) => {
                    self.busy.set(false);
                    self.error.set(Some(e));
                }
            }
        });
    }
}

#[component]
fn MfaPanel(#[prop(into)] on_close: Callback<()>, cancel: &'static str) -> impl IntoView {
    let panel = Panel {
        step: RwSignal::new(Step::Loading),
        error: RwSignal::new(None),
        busy: RwSignal::new(false),
        listed: RwSignal::new(false),
        on_close,
        cancel,
    };
    panel.load();

    view! {
        {move || match panel.step.get() {
            Step::Loading | Step::Closed => view! { <ErrorBox error=panel.error /> }.into_any(),
            Step::Overview(status) => view! { <Overview status=status panel=panel /> }.into_any(),
            Step::Start(method) => view! { <Start method=method panel=panel /> }.into_any(),
            Step::Secret(secret) => view! { <Confirm secret=secret panel=panel /> }.into_any(),
            Step::Mailed(to) => view! { <ConfirmMail to=to panel=panel /> }.into_any(),
            Step::Codes(codes) => view! { <Codes codes=codes on_close=on_close /> }.into_any(),
            Step::Remove(method, status) => view! { <Remove method=method status=status panel=panel /> }.into_any(),
        }}
    }
}

#[component]
fn Actions(panel: Panel, #[prop(into)] submit: String, #[prop(optional)] danger: bool) -> impl IntoView {
    view! {
        <ErrorBox error=panel.error />
        <div class="actions">
            <button class="btn" type="button" on:click=move |_| panel.back()>
                {if panel.listed.get_untracked() { t("返回") } else { panel.cancel }}
            </button>
            <button class="btn" class:primary=!danger class:danger=danger type="submit" disabled=move || panel.busy.get()>
                {submit}
            </button>
        </div>
    }
}

/// 兩種方式各一列，標出狀態與可以做的事
#[component]
fn Overview(status: MfaStatus, panel: Panel) -> impl IntoView {
    let few = status.recovery_left <= 3;
    let on = status.enabled();
    let status = StoredValue::new(status);
    let row = move |method: MfaMethod, name: &'static str, enabled: bool, detail: String, ready: bool| {
        view! {
            <li>
                <div>
                    <strong>{name}</strong>
                    {enabled.then(|| view! { <span class="tag ok">{t("已啟用")}</span> })}
                    <p class="muted">{detail}</p>
                </div>
                {if enabled {
                    view! {
                        <button class="btn small" type="button" on:click=move |_| panel.go(Step::Remove(method, status.get_value()))>
                            {t("移除")}
                        </button>
                    }
                        .into_any()
                } else {
                    view! {
                        <button class="btn small primary" type="button" disabled=!ready on:click=move |_| panel.go(Step::Start(method))>
                            {t("開始設定")}
                        </button>
                    }
                        .into_any()
                }}
            </li>
        }
    };
    let MfaStatus { totp, email, recovery_left, mail_ready, .. } = status.get_value();
    let mail_detail = match (&email, mail_ready) {
        (Some(address), _) => address.clone(),
        (None, true) => t("登入時把 6 位數字寄給你；拿到你信箱的人也收得到。").to_owned(),
        (None, false) => t("這裡沒有設定郵件伺服器，請管理員填設定檔的 [smtp]。").to_owned(),
    };
    view! {
        {if on {
            view! {
                <p class="notice" class:ok=!few class:warn=few>
                    {tf("還有 {0} 組備用碼沒用過。", &[&recovery_left])}
                </p>
            }
                .into_any()
        } else {
            view! { <p>{t("啟用後，登入除了密碼還要輸入 6 位數字；別人知道你的密碼也進不來。")}</p> }.into_any()
        }}
        <ul class="mfa-methods">
            {row(MfaMethod::Totp, t("驗證器 App"), totp, t("手機上每 30 秒換一組數字，不用網路。建議優先用這個。").to_owned(), true)}
            {row(MfaMethod::Email, t("信箱驗證碼"), email.is_some(), mail_detail, mail_ready)}
        </ul>
        <ErrorBox error=panel.error />
        <div class="actions">
            <button class="btn" type="button" on:click=move |_| panel.on_close.run(())>
                {if on { t("關閉") } else { panel.cancel }}
            </button>
        </div>
    }
}

/// 輸入密碼開始設定
#[component]
fn Start(method: MfaMethod, panel: Panel) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let by_mail = method == MfaMethod::Email;
    let (first, second) = if by_mail { (focused(), NodeRef::new()) } else { (NodeRef::new(), focused()) };
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let password = password.get_untracked();
        panel.run(async move {
            if by_mail {
                let request = MfaEmail { email: email.get_untracked(), password };
                let sent = api::post::<_, MailSent>("/api/me/mfa/email", &request).await?;
                return Ok(Step::Mailed(sent.sent_to));
            }
            api::post::<_, TotpSecret>("/api/me/mfa/totp", &MfaPassword { password }).await.map(Step::Secret)
        });
    };
    view! {
        <form on:submit=submit>
            {if by_mail {
                view! {
                    <p>{t("先寄一封信確認收得到，再正式啟用。")}</p>
                    <label>
                        {t("信箱")}
                        <input type="email" autocomplete="email" maxlength="254" placeholder="name@example.com" node_ref=first required bind:value=email />
                    </label>
                }
                    .into_any()
            } else {
                view! {
                    <p>{t("啟用後，登入除了密碼還要輸入手機上的 6 位數字；別人知道你的密碼也進不來。")}</p>
                    <p class="muted">{t("先在手機裝好驗證器 App，例如 Google Authenticator、Microsoft Authenticator 或 1Password。")}</p>
                }
                    .into_any()
            }}
            <label>
                {t("你的 pgMote 密碼")}
                <input type="password" autocomplete="current-password" node_ref=second required bind:value=password />
            </label>
            <Actions panel=panel submit=if by_mail { t("寄驗證碼") } else { t("開始設定") } />
        </form>
    }
}

#[component]
fn QrImage(text: String) -> impl IntoView {
    const EDGE: usize = 4;
    Qr::new(&text).map(|code| {
        let side = code.size + EDGE * 2;
        view! {
            <svg class="mfa-qr" viewBox=format!("-{EDGE} -{EDGE} {side} {side}") shape-rendering="crispEdges" role="img" aria-label=t("驗證器 App 要掃的 QR 碼")>
                <rect x=format!("-{EDGE}") y=format!("-{EDGE}") width=side height=side fill="#ffffff" />
                <path d=code.path() fill="#000000" />
            </svg>
        }
    })
}

/// 把密鑰登記到手機，再用驗證碼確認
#[component]
fn Confirm(secret: TotpSecret, panel: Panel) -> impl IntoView {
    let code = RwSignal::new(String::new());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let request = MfaCode { code: code.get_untracked() };
        code.set(String::new());
        panel.run(async move {
            api::post::<_, RecoveryCodes>("/api/me/mfa/totp/verify", &request).await.map(Step::after_enabling)
        });
    };
    let letters = secret.secret.chars().collect::<Vec<_>>();
    let shown = letters.chunks(4).map(|part| part.iter().collect::<String>()).collect::<Vec<_>>().join(" ");
    let account = ctx().user.with_untracked(|user| user.as_ref().map(|user| user.username.clone())).unwrap_or_default();
    view! {
        <form on:submit=submit>
            <ol class="mfa-steps">
                <li>
                    <p>{t("用驗證器 App 掃這張 QR 碼：")}</p>
                    <QrImage text=secret.uri.clone() />
                    <details>
                        <summary>{t("不能掃描？手動輸入")}</summary>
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
                    </details>
                </li>
                <li>
                    <CodeInput code=code label=t("驗證器 App 上的 6 位數字") />
                </li>
            </ol>
            <Actions panel=panel submit=t("啟用") />
        </form>
    }
}

/// 用信裡的驗證碼確認收得到
#[component]
fn ConfirmMail(to: String, panel: Panel) -> impl IntoView {
    let code = RwSignal::new(String::new());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let request = MfaCode { code: code.get_untracked() };
        code.set(String::new());
        panel.run(async move {
            api::post::<_, RecoveryCodes>("/api/me/mfa/email/verify", &request).await.map(Step::after_enabling)
        });
    };
    view! {
        <form on:submit=submit>
            <p class="notice ok">{tf("驗證碼已寄到 {0}，10 分鐘內有效。", &[&to])}</p>
            <CodeInput code=code label=t("信裡的 6 位數字") />
            <p class="muted">
                {t("沒收到時先看垃圾郵件，或")}
                <button class="link-btn" type="button" on:click=move |_| panel.go(Step::Start(MfaMethod::Email))>
                    {t("重新填信箱")}
                </button>
            </p>
            <Actions panel=panel submit=t("啟用") />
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

/// 輸入密碼移除一種方式
#[component]
fn Remove(method: MfaMethod, status: MfaStatus, panel: Panel) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let by_mail = method == MfaMethod::Email;
    let last = !(status.totp && status.email.is_some());
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let request = MfaPassword { password: password.get_untracked() };
        panel.run(async move {
            let url = if by_mail { "/api/me/mfa/email" } else { "/api/me/mfa/totp" };
            api::delete_with::<_, Empty>(url, &request).await?;
            Ok(if last { Step::Closed } else { Step::Loading })
        });
    };
    view! {
        <form on:submit=submit>
            <h3>{if by_mail { t("移除信箱驗證碼") } else { t("移除驗證器 App") }}</h3>
            <p>
                {if last {
                    t("這是最後一種方式。移除後登入只需要密碼，備用碼一起失效；換手機或重新產生備用碼時，移除後再設定一次。")
                } else {
                    t("移除後用另一種方式登入，備用碼照樣有效。")
                }}
            </p>
            {(last && status.required)
                .then(|| view! { <p class="notice warn">{t("這裡規定每個帳號都要啟用。移除後會立刻離開目前的畫面，重新設定完才能繼續，沒存檔的內容會消失。")}</p> })}
            <label>
                {t("你的 pgMote 密碼")}
                <input type="password" autocomplete="current-password" node_ref=focused() required bind:value=password />
            </label>
            <Actions panel=panel submit=t("移除") danger=true />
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
            Ok(status) if status.enabled() => refresh_state().await,
            _ => logout(),
        }
    });
    view! {
        <AuthCard title=t("設定兩階段驗證") lead=t("這裡規定每個帳號都要啟用兩階段驗證，設定完就能開始使用。")>
            <MfaPanel on_close=move |()| enabled() cancel=t("登出") />
        </AuthCard>
    }
}
