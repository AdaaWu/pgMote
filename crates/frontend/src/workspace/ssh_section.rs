//! 連線編輯視窗的 SSH 區塊，以及遠端設定檔共用的 SSH 錯誤顯示

use crate::i18n::{t, tf};
use leptos::{html, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty};
use serde::{Deserialize, Serialize};

use crate::{api, ui::ErrorBox};

#[derive(Deserialize, Clone, Default)]
struct SshInfo {
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    username: String,
    #[serde(default)]
    auth: String,
    #[serde(default)]
    has_private_key: bool,
    #[serde(default)]
    has_passphrase: bool,
    #[serde(default)]
    has_password: bool,
    #[serde(default)]
    fingerprint: Option<String>,
    #[serde(default)]
    tunnel: bool,
}

#[derive(Serialize)]
struct SshInput {
    host: String,
    port: u16,
    username: String,
    auth: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passphrase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    tunnel: bool,
}

#[derive(Deserialize, Clone)]
struct Probe {
    fingerprint: String,
    key_type: String,
    #[serde(default)]
    trusted: bool,
}

#[derive(Serialize)]
struct TrustBody {
    fingerprint: String,
}

#[derive(Deserialize)]
struct Done {}

/// SSH 相關錯誤：主機金鑰未確認、主機金鑰改變要醒目顯示，其餘走一般錯誤框
#[component]
pub fn SshErrorBox(#[prop(into)] error: Signal<Option<ApiError>>) -> impl IntoView {
    view! {
        {move || {
            let e = error.get()?;
            Some(match e.code.as_str() {
                "ssh_host_unknown" => {
                    view! { <p class="notice warn">{t("還沒確認主機金鑰，請到連線設定的 SSH 區塊確認")}</p> }.into_any()
                }
                "ssh_host_changed" => {
                    view! {
                        <div class="notice error ssh-changed" role="alert">
                            <p class="error-title">{t("主機金鑰和先前確認的不同，已停止連線，沒有送出任何憑證")}</p>
                            <p>{t("可能是主機重灌換了金鑰，也可能是連線被冒充。請先向主機管理者核對新指紋，再到連線設定重新確認。")}</p>
                            {(!e.details.is_empty()).then(|| view! { <pre class="error-raw">{e.details.join("\n")}</pre> })}
                        </div>
                    }
                        .into_any()
                }
                _ => view! { <ErrorBox error=error /> }.into_any(),
            })
        }}
    }
}

#[component]
pub fn SshSection(
    id: i64,
    /// 一開始就展開
    open: bool,
    /// 開啟連線時遇到的 SSH 錯誤
    failure: Option<ApiError>,
) -> impl IntoView {
    let ws = use_context::<super::Ws>();
    let base = StoredValue::new(format!("/api/connections/{id}/ssh"));
    let host = RwSignal::new(String::new());
    let port = RwSignal::new("22".to_owned());
    let username = RwSignal::new(String::new());
    let auth = RwSignal::new("key".to_owned());
    let private_key = RwSignal::new(String::new());
    let passphrase = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let info = RwSignal::new(None::<SshInfo>);
    let probe = RwSignal::new(None::<Probe>);
    let tunnel = RwSignal::new(false);
    let failed = failure.is_some();
    let warning = NodeRef::<html::Div>::new();
    let error = RwSignal::new(failure);
    let notice = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let load = move || {
        spawn_local(async move {
            let Some(url) = base.try_get_value() else { return };
            match api::get::<SshInfo>(&url).await {
                Ok(found) => {
                    host.set(found.host.clone());
                    port.set(found.port.unwrap_or(22).to_string());
                    username.set(found.username.clone());
                    auth.set(if found.auth.is_empty() { "key".into() } else { found.auth.clone() });
                    tunnel.set(found.tunnel);
                    info.set(Some(found));
                }
                Err(e) if e.code == "not_found" => info.set(None),
                Err(e) => error.set(Some(e)),
            }
            // 帶著錯誤打開時，等內容排好再把警告捲到畫面中
            if failed {
                request_animation_frame(move || {
                    if let Some(el) = warning.try_get_untracked().flatten() {
                        el.scroll_into_view_with_bool(false);
                    }
                });
            }
        });
    };
    load();

    let optional = |signal: RwSignal<String>| Some(signal.get_untracked()).filter(|text| !text.is_empty());
    let build = move || {
        let key_auth = auth.get_untracked() == "key";
        SshInput {
            host: host.get_untracked().trim().to_owned(),
            port: port.get_untracked().trim().parse().unwrap_or(0),
            username: username.get_untracked().trim().to_owned(),
            auth: auth.get_untracked(),
            private_key: if key_auth { optional(private_key) } else { None },
            passphrase: if key_auth { optional(passphrase) } else { None },
            password: if key_auth { None } else { optional(password) },
            tunnel: tunnel.get_untracked(),
        }
    };
    // 連線清單上的 SSH 標示跟著更新
    let refresh = move || {
        if let Some(ws) = ws {
            ws.reload_connections();
        }
    };
    let clear_secrets = move || {
        private_key.set(String::new());
        passphrase.set(String::new());
        password.set(String::new());
    };

    let save = move |_| {
        error.set(None);
        notice.set(None);
        busy.set(true);
        let body = build();
        spawn_local(async move {
            match api::put::<_, Done>(&base.get_value(), &body).await {
                Ok(_) => {
                    clear_secrets();
                    notice.set(Some(t("✓ 已儲存 SSH 設定").into()));
                    load();
                    refresh();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let remove = move |_| {
        error.set(None);
        notice.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::delete::<Done>(&base.get_value()).await {
                Ok(_) => {
                    clear_secrets();
                    host.set(String::new());
                    username.set(String::new());
                    tunnel.set(false);
                    probe.set(None);
                    info.set(None);
                    notice.set(Some(t("✓ 已刪除 SSH 設定").into()));
                    refresh();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    // 先儲存目前填的內容，再探測主機金鑰
    let test_host = move |_| {
        error.set(None);
        notice.set(None);
        probe.set(None);
        busy.set(true);
        let body = build();
        spawn_local(async move {
            let Some(url) = base.try_get_value() else { return };
            let saved = api::put::<_, Done>(&url, &body).await;
            let result = match saved {
                Ok(_) => {
                    clear_secrets();
                    load();
                    refresh();
                    api::post::<_, Probe>(&format!("{url}/probe"), &Empty {}).await
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(found) => probe.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let trust = move |_| {
        let Some(found) = probe.get_untracked() else { return };
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let body = TrustBody { fingerprint: found.fingerprint.clone() };
            match api::post::<_, Done>(&format!("{}/trust", base.get_value()), &body).await {
                Ok(_) => {
                    probe.set(Some(Probe { trusted: true, ..found }));
                    notice.set(Some(t("✓ 已記住這台主機的金鑰").into()));
                    load();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let key_auth = move || auth.get() == "key";
    let configured = move || info.with(|i| i.as_ref().is_some_and(|i| !i.username.is_empty()));

    view! {
        <details class="advanced ssh-section" open=move || open || configured()>
            <summary>{t("SSH（通道與遠端設定檔）")}</summary>
            <label class="check">
                <input type="checkbox" prop:checked=move || tunnel.get() on:change=move |e| tunnel.set(event_target_checked(&e)) />
                {t("資料庫連線走 SSH 通道")}
            </label>
            <p class="muted small">
                {move || if tunnel.get() {
                    t("先登入 SSH 主機，再由它連到資料庫。上面的資料庫主機填 SSH 主機看得到的位置；資料庫就在 SSH 主機上時填 localhost。")
                } else {
                    t("沒有勾選時，SSH 只用來讀寫遠端的存取規則檔與參數檔。只用 SFTP，不在遠端執行指令。")
                }}
            </p>
            <div class="row">
                <label>
                    {t("SSH 主機")}
                    <input type="text" spellcheck="false" placeholder=t("留空沿用資料庫連線的主機") bind:value=host />
                </label>
                <label class="narrow">
                    {t("埠號")}
                    <input type="number" min="1" max="65535" bind:value=port />
                </label>
            </div>
            <div class="row">
                <label>
                    {t("SSH 帳號")}
                    <input type="text" maxlength="64" spellcheck="false" autocomplete="off" bind:value=username />
                </label>
                <label>
                    {t("驗證方式")}
                    <select bind:value=auth>
                        <option value="key">{t("私鑰")}</option>
                        <option value="password">{t("密碼")}</option>
                    </select>
                </label>
            </div>
            <Show when=key_auth>
                <label>
                    {t("私鑰（OpenSSH 格式）")}
                    <textarea
                        rows="4"
                        spellcheck="false"
                        autocomplete="off"
                        placeholder=move || if info.with(|i| i.as_ref().is_some_and(|i| i.has_private_key)) { t("已設定，留空表示沿用") } else { "" }
                        bind:value=private_key
                    ></textarea>
                    <small>{t("私鑰加密後儲存，之後不會再顯示。")}</small>
                </label>
                <label>
                    {t("通關密語（私鑰有加密才需要）")}
                    <input
                        type="password"
                        autocomplete="new-password"
                        placeholder=move || if info.with(|i| i.as_ref().is_some_and(|i| i.has_passphrase)) { t("已設定，留空表示沿用") } else { "" }
                        bind:value=passphrase
                    />
                </label>
            </Show>
            <Show when=move || !key_auth()>
                <label>
                    {t("SSH 密碼")}
                    <input
                        type="password"
                        autocomplete="new-password"
                        placeholder=move || if info.with(|i| i.as_ref().is_some_and(|i| i.has_password)) { t("已設定，留空表示沿用") } else { "" }
                        bind:value=password
                    />
                </label>
            </Show>
            {move || {
                info.get()
                    .filter(|i| !i.username.is_empty())
                    .map(|i| match i.fingerprint {
                        Some(fp) => view! { <p class="muted small">{t("已確認的主機指紋：")} <code class="mono">{fp}</code></p> }.into_any(),
                        None => view! { <p class="notice warn">{t("主機金鑰尚未確認，按「測試並確認主機」。")}</p> }.into_any(),
                    })
            }}
            <div node_ref=warning class="ssh-warning"><SshErrorBox error=error /></div>
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            {move || {
                probe
                    .get()
                    .map(|found| {
                        view! {
                            <div class="ssh-probe">
                                <p>{tf("主機回報的金鑰（{0}）", &[&found.key_type])}</p>
                                <p><code class="mono">{found.fingerprint.clone()}</code></p>
                                {if found.trusted {
                                    view! { <p class="notice ok">{t("✓ 已確認，之後連線會比對這組指紋")}</p> }.into_any()
                                } else {
                                    view! {
                                        <p class="muted small">{t("請和主機上 ssh-keygen -lf 的結果核對後再確認。")}</p>
                                        <button class="btn primary" type="button" disabled=move || busy.get() on:click=trust>
                                            {t("確認這是我的主機")}
                                        </button>
                                    }
                                        .into_any()
                                }}
                            </div>
                        }
                    })
            }}
            <div class="actions">
                <Show when=configured>
                    <button class="btn danger" type="button" disabled=move || busy.get() on:click=remove>
                        {t("刪除 SSH 設定")}
                    </button>
                </Show>
                <span class="spacer"></span>
                <button class="btn" type="button" disabled=move || busy.get() on:click=test_host>
                    {t("測試並確認主機")}
                </button>
                <button class="btn primary" type="button" disabled=move || busy.get() on:click=save>
                    {t("儲存 SSH 設定")}
                </button>
            </div>
        </details>
    }
}
