//! 使用者與網段精靈分頁

use crate::i18n::{t, tf, server_text};
use crate::icons::Icon;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DatabaseItem, HbaApplied, HbaApplyRequest, HbaFile, HbaInsert, HbaInsertRequest, Items, SchemaItem,
    WizardApplied, WizardPreview, WizardRequest,
};

use crate::{
    api,
    ui::{ErrorBox, copy_text, when_settled},
};

const PASSWORD_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

/// 用瀏覽器的密碼學亂數產生密碼
fn generate_password() -> String {
    let crypto = match window().crypto() {
        Ok(crypto) => crypto,
        Err(_) => return String::new(),
    };
    let mut password = String::new();
    while password.len() < 24 {
        let mut buf = [0u8; 32];
        if crypto.get_random_values_with_u8_array(&mut buf).is_err() {
            return String::new();
        }
        // 只收落在字元表整數倍內的值，避免分布偏差
        let limit = 256 - 256 % PASSWORD_CHARS.len();
        password.extend(
            buf.iter()
                .filter(|byte| usize::from(**byte) < limit)
                .map(|byte| char::from(PASSWORD_CHARS[usize::from(*byte) % PASSWORD_CHARS.len()])),
        );
    }
    password.truncate(24);
    password
}

#[component]
fn CopyLine(#[prop(into)] label: String, text: String) -> impl IntoView {
    let copied = RwSignal::new(false);
    let stored = StoredValue::new(text.clone());
    view! {
        <div class="copy-line">
            <span class="muted small">{label}</span>
            <code class="mono">{text}</code>
            <button
                class="btn small"
                on:click=move |_| {
                    copy_text(&stored.get_value());
                    copied.set(true);
                }
            >
                {move || if copied.get() { t("已複製") } else { t("複製") }}
            </button>
        </div>
    }
}

/// 同機模式：把規則行放進規則檔，確認差異後安全套用
#[component]
fn DirectApply(link_id: String, line: String) -> impl IntoView {
    let link_id = StoredValue::new(link_id);
    let line = StoredValue::new(line);
    let same_host = RwSignal::new(false);
    let proposal = RwSignal::new(None::<HbaInsert>);
    let done = RwSignal::new(None::<HbaApplied>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let url = move |tail: &str| format!("/api/links/{}/hba{tail}", api::enc(&link_id.get_value()));

    spawn_local(async move {
        if let Ok(file) = api::get::<HbaFile>(&url("/file")).await {
            same_host.set(file.mode == "same_host");
        }
    });
    let propose = move |_| {
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, HbaInsert>(&url("/insert"), &HbaInsertRequest { line: line.get_value() }).await {
                Ok(out) => proposal.set(Some(out)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let confirm = move |_| {
        let Some(plan) = proposal.get_untracked() else { return };
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let body = HbaApplyRequest { content: plan.content, base_sha256: plan.base_sha256 };
            match api::post::<_, HbaApplied>(&url("/apply"), &body).await {
                Ok(out) => {
                    proposal.set(None);
                    done.set(Some(out));
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    view! {
        <Show when=move || same_host.get()>
            <div class="direct-apply">
                <h2>{t("同機模式：直接加入規則檔")}</h2>
                <ErrorBox error=error />
                {move || match (done.get(), proposal.get()) {
                    (Some(out), _) => {
                        view! {
                            <p class="notice ok">
                                {t("✓ 規則已加入並重新載入，新連線驗證成功。原檔備份在 ")}
                                <code class="mono">{out.backup.unwrap_or_default()}</code>
                            </p>
                        }
                            .into_any()
                    }
                    (None, Some(plan)) => {
                        let blocked = !plan.preview.errors.is_empty();
                        view! {
                            <p>{tf("新規則會放在第 {0} 行，排在會擋掉它的規則之前：", &[&plan.line_number])}</p>
                            {plan
                                .preview
                                .shadowed
                                .iter()
                                .filter(|s| s.line == plan.line_number)
                                .map(|s| {
                                    view! {
                                        <p class="notice warn">
                                            {tf("⚠ 新規則會被第 {0} 行遮蔽，不會生效", &[&s.by_line])}
                                        </p>
                                    }
                                })
                                .collect_view()}
                            <pre class="code diff">
                                {plan
                                    .preview
                                    .diff
                                    .iter()
                                    .filter(|d| d.op != "same")
                                    .map(|d| {
                                        let (mark, class) = if d.op == "add" { ("+ ", "diff-add") } else { ("- ", "diff-remove") };
                                        view! { <span class=class>{mark} {d.text.clone()} "\n"</span> }
                                    })
                                    .collect_view()}
                            </pre>
                            <div class="actions">
                                <button class="btn primary" disabled=move || busy.get() || blocked on:click=confirm>
                                    {t("確認並套用")}
                                </button>
                            </div>
                        }
                            .into_any()
                    }
                    (None, None) => {
                        view! {
                            <p class="muted small">
                                {t("pgMote 可以直接修改這台伺服器的規則檔：先備份、寫入、重新載入並驗證，失敗會自動還原。")}
                            </p>
                            <div class="actions">
                                <button class="btn primary" disabled=move || busy.get() on:click=propose>
                                    {t("加入規則檔並重新載入")}
                                </button>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </div>
        </Show>
    }
}

#[component]
pub fn WizardView(link_id: String, link_name: String, database: String) -> impl IntoView {
    let link_id = StoredValue::new(link_id);
    let username = RwSignal::new(String::new());
    let password = RwSignal::new(generate_password());
    let show_password = RwSignal::new(false);
    let target_db = RwSignal::new(database);
    let privilege = RwSignal::new("readwrite".to_owned());
    let schemas = RwSignal::new(vec!["public".to_owned()]);
    let source_cidr = RwSignal::new(String::new());
    let require_ssl = RwSignal::new(true);
    let method = RwSignal::new("scram-sha-256".to_owned());

    let databases = RwSignal::new(Vec::<DatabaseItem>::new());
    let schema_list = RwSignal::new(Vec::<SchemaItem>::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let preview = RwSignal::new(None::<(WizardRequest, WizardPreview)>);
    let applied = RwSignal::new(None::<WizardApplied>);

    spawn_local(async move {
        let url = format!("/api/links/{}/databases", api::enc(&link_id.get_value()));
        if let Ok(list) = api::get::<Items<DatabaseItem>>(&url).await {
            databases.set(list.items.into_iter().filter(|db| db.can_connect && !db.is_template).collect());
        }
    });
    Effect::new(move |_| {
        let db = target_db.get();
        spawn_local(async move {
            let url = format!("/api/links/{}/db/{}/schemas", api::enc(&link_id.get_value()), api::enc(&db));
            let list = api::get::<Items<SchemaItem>>(&url).await.map(|list| list.items).unwrap_or_default();
            let names: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
            schemas.update(|chosen| chosen.retain(|name| names.contains(name)));
            schema_list.set(list.into_iter().filter(|s| !s.is_system).collect());
        });
    });

    let request = move || WizardRequest {
        username: username.get(),
        password: password.get(),
        database: target_db.get(),
        privilege: privilege.get(),
        schemas: schemas.get(),
        source_cidr: source_cidr.get().trim().to_owned(),
        require_ssl: require_ssl.get(),
        method: method.get(),
    };
    // 預覽只對產生它的輸入有效，輸入改了就要重新預覽
    let current = Memo::new(move |_| {
        preview.with(|p| p.as_ref().and_then(|(req, out)| (*req == request()).then(|| out.clone())))
    });

    let ask_preview = move |by_hand: bool| {
        let body = request();
        if by_hand {
            busy.set(true);
        }
        spawn_local(async move {
            let url = format!("/api/links/{}/wizard/preview", api::enc(&link_id.get_value()));
            let found = api::post::<_, WizardPreview>(&url, &body).await;
            if by_hand {
                busy.try_set(false);
            }
            match found {
                Ok(out) => {
                    error.try_set(None);
                    applied.try_set(None);
                    preview.try_set(Some((body, out)));
                }
                Err(e) if by_hand => {
                    preview.try_set(None);
                    error.try_set(Some(e));
                }
                Err(_) => {}
            }
        });
    };
    let run_preview = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        error.set(None);
        applied.set(None);
        ask_preview(true);
    };
    // 兩個必填欄都有內容時，停手就直接看到語句
    when_settled(
        move || {
            request();
        },
        move || {
            let ready = untrack(request);
            if !ready.username.is_empty() && !ready.source_cidr.is_empty() {
                untrack(|| ask_preview(false));
            }
        },
    );
    let run_apply = move |_| {
        let body = request();
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let url = format!("/api/links/{}/wizard/apply", api::enc(&link_id.get_value()));
            match api::post::<_, WizardApplied>(&url, &body).await {
                Ok(out) => {
                    preview.set(None);
                    applied.set(Some(out));
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    view! {
        <section class="object-view wizard">
            <header class="object-head">
                <span class="object-icon"><Icon name="user_add" /></span>
                <div class="object-title">
                    <h1>{t("新增使用者與存取規則")}</h1>
                    <p class="muted">{link_name} {t(" · 建立使用者、授權資料庫，並產生允許來源網段的存取規則")}</p>
                </div>
            </header>
            <div class="object-body wizard-body">
                <form class="wizard-form" data-tour="wizard-form" on:submit=run_preview>
                    <div class="row">
                        <label>
                            {t("使用者名稱")}
                            <input type="text" required maxlength="63" spellcheck="false" bind:value=username />
                        </label>
                        <label>
                            {t("密碼")}
                            <div class="input-group">
                                <input
                                    type=move || if show_password.get() { "text" } else { "password" }
                                    autocomplete="new-password"
                                    spellcheck="false"
                                    required
                                    minlength="12"
                                    maxlength="128"
                                    bind:value=password
                                />
                                <button
                                    type="button"
                                    class="btn small"
                                    on:click=move |_| show_password.update(|v| *v = !*v)
                                >
                                    {move || if show_password.get() { t("隱藏") } else { t("顯示") }}
                                </button>
                                <button type="button" class="btn small" on:click=move |_| password.set(generate_password())>
                                    {t("重新產生")}
                                </button>
                            </div>
                            <small>{t("12 到 128 個字元；伺服器上只存 SCRAM 驗證碼，pgMote 不保留這組密碼。")}</small>
                        </label>
                    </div>
                    <div class="row">
                        <label>
                            {t("資料庫")}
                            <select prop:value=move || target_db.get() on:change=move |ev| target_db.set(event_target_value(&ev))>
                                {move || {
                                    databases
                                        .get()
                                        .into_iter()
                                        .map(|db| {
                                            let name = db.name.clone();
                                            view! {
                                                <option value=name.clone() selected=move || target_db.get() == name>
                                                    {db.name}
                                                </option>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </select>
                        </label>
                        <label>
                            {t("權限")}
                            <select bind:value=privilege>
                                <option value="readonly">{t("唯讀：讀取資料表")}</option>
                                <option value="readwrite">{t("讀寫：讀取與增刪改資料表、使用序列")}</option>
                                <option value="all">{t("全部：資料庫與 schema 的所有權限")}</option>
                            </select>
                        </label>
                    </div>
                    <fieldset class="schema-pick">
                        <legend>{t("Schema（現有與之後建立的資料表都會授權）")}</legend>
                        {move || {
                            schema_list
                                .get()
                                .into_iter()
                                .map(|schema| {
                                    let name = StoredValue::new(schema.name.clone());
                                    view! {
                                        <label class="inline">
                                            <input
                                                type="checkbox"
                                                prop:checked=move || schemas.with(|s| s.contains(&name.get_value()))
                                                on:change=move |ev| {
                                                    let on = event_target_checked(&ev);
                                                    schemas
                                                        .update(|s| {
                                                            s.retain(|n| *n != name.get_value());
                                                            if on {
                                                                s.push(name.get_value());
                                                            }
                                                        });
                                                }
                                            />
                                            <span class="mono">{schema.name}</span>
                                        </label>
                                    }
                                })
                                .collect_view()
                        }}
                    </fieldset>
                    <div class="row">
                        <label data-tour="wizard-cidr">
                            {t("來源網段")}
                            <input
                                type="text"
                                required
                                spellcheck="false"
                                placeholder="203.0.113.0/24"
                                bind:value=source_cidr
                            />
                            <small>{t("允許連入的位址範圍，單一主機用 /32（IPv6 用 /128）。")}</small>
                        </label>
                        <label>
                            {t("認證方式")}
                            <select bind:value=method>
                                <option value="scram-sha-256">{t("scram-sha-256（建議）")}</option>
                                <option value="md5">{t("md5（舊用戶端相容用）")}</option>
                            </select>
                        </label>
                    </div>
                    <label class="inline">
                        <input type="checkbox" bind:checked=require_ssl />
                        {t("只允許加密連線（hostssl）")}
                    </label>
                    <div class="actions">
                        <button class="btn primary" type="submit" data-tour="wizard-preview" disabled=move || busy.get()>
                            {t("預覽語句")}
                        </button>
                    </div>
                </form>
                <ErrorBox error=error />
                {move || {
                    current
                        .get()
                        .map(|out| {
                            let count = out.statements.len();
                            view! {
                                <div class="wizard-preview">
                                    <h2>{t("將執行的語句")}</h2>
                                    {out
                                        .warnings
                                        .iter()
                                        .map(|w| {
                                            view! { <p class="notice warn">"⚠ " {server_text(&w.message)}</p> }
                                        })
                                        .collect_view()}
                                    <pre class="code">{out.statements.join("\n")}</pre>
                                    <p class="muted small">
                                        {t("密碼以 *** 顯示；執行時送出的是 SCRAM 驗證碼。全部語句在同一個交易內執行，任何一句失敗就全部復原。")}
                                    </p>
                                    <div class="actions">
                                        <button
                                            class="btn primary"
                                            disabled=move || busy.get()
                                            on:click=run_apply
                                        >
                                            {tf("確認並執行這 {0} 句語句", &[&count])}
                                        </button>
                                    </div>
                                </div>
                            }
                        })
                }}
                {move || {
                    applied
                        .get()
                        .map(|out| {
                            view! {
                                <div class="wizard-preview">
                                    <p class="notice ok">{tf("✓ 已執行 {0} 句語句，使用者與授權已建立", &[&out.executed])}</p>
                                    {out
                                        .warnings
                                        .iter()
                                        .map(|w| view! { <p class="notice warn">"⚠ " {server_text(&w.message)}</p> })
                                        .collect_view()}
                                    {out
                                        .hba_line
                                        .clone()
                                        .map(|line| view! { <DirectApply link_id=link_id.get_value() line=line /> })}
                                    <h2>{t("或手動完成存取規則")}</h2>
                                    <ol class="steps">
                                        <li>
                                            {t("在伺服器的存取規則檔加入這一行，放在會擋掉它的規則之前：")}
                                            {match out.hba_line.clone() {
                                                Some(line) => view! { <CopyLine label=t("規則行") text=line /> }.into_any(),
                                                None => {
                                                    view! { <p class="notice warn">{t("名稱含雙引號，無法寫成規則行。")}</p> }
                                                        .into_any()
                                                }
                                            }}
                                            {out
                                                .hba_file
                                                .clone()
                                                .map(|file| view! { <CopyLine label=t("規則檔位置") text=file /> })}
                                        </li>
                                        <li>
                                            {t("以 superuser 執行重新載入：")}
                                            <CopyLine label="SQL" text=out.reload_sql.clone() />
                                        </li>
                                        <li>{t("開啟這個連線的「規則」分頁，確認新規則沒有被前面的規則遮蔽。")}</li>
                                    </ol>
                                </div>
                            }
                        })
                }}
            </div>
        </section>
    }
}
