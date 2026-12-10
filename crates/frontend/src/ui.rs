//! 共用的小元件

use leptos::prelude::*;
use pgmote_shared::{ApiError, Diagnosis};
use wasm_bindgen::JsCast;

/// 顯示錯誤：訊息、欄位、資料庫原始訊息、下一步
/// 品牌標誌與字標
#[component]
pub fn Brand() -> impl IntoView {
    view! {
        <p class="brand">
            <svg class="logo" viewBox="0 0 24 24" aria-hidden="true">
                <rect class="logo-bg" width="24" height="24" rx="6" />
                <path class="logo-mark" d="M7 17V7.5l5 5.5 5-5.5V17" />
            </svg>
            <span class="wordmark">"pg"<span>"Mote"</span></span>
        </p>
    }
}

#[component]
pub fn ErrorBox(#[prop(into)] error: Signal<Option<ApiError>>) -> impl IntoView {
    view! {
        <Show when=move || error.with(Option::is_some)>
            {move || {
                error
                    .get()
                    .map(|e| {
                        let wait = e.retry_after_secs.map(|secs| format!("請等 {} 後再試。", wait_text(secs)));
                        let sqlstate = e.sqlstate.clone().map(|code| format!("SQLSTATE {code}"));
                        view! {
                            <div class="error-box" role="alert">
                                <p class="error-title">{e.message.clone()}</p>
                                {wait.map(|text| view! { <p>{text}</p> })}
                                <ul class="error-fields">
                                    {e
                                        .fields
                                        .iter()
                                        .map(|f| view! { <li>{field_label(&f.field)} "：" {f.message.clone()}</li> })
                                        .collect_view()}
                                </ul>
                                {(!e.details.is_empty()).then(|| view! { <pre class="error-raw">{e.details.join("\n")}</pre> })}
                                {e.backup.clone().map(|path| view! { <p>"備份檔：" <code class="mono">{path}</code></p> })}
                                {e.server_message.clone().map(|text| view! { <pre class="error-raw">{text}</pre> })}
                                {sqlstate.map(|text| view! { <p class="muted">{text}</p> })}
                                {e.hint.clone().map(|text| view! { <p>"下一步：" {text}</p> })}
                            </div>
                        }
                    })
            }}
        </Show>
    }
}

fn wait_text(secs: u64) -> String {
    if secs >= 60 { format!("{} 分鐘", secs.div_ceil(60)) } else { format!("{secs} 秒") }
}

/// 欄位代號的中文名稱
pub fn field_label(field: &str) -> String {
    let label = match field {
        "setup_code" => "設定碼",
        "password" => "密碼",
        "new_password" => "新密碼",
        "name" => "名稱",
        "host" => "主機",
        "port" => "埠號",
        "database" => "資料庫",
        "username" => "使用者",
        "password_mode" => "密碼儲存方式",
        "passfile_path" => "密碼檔路徑",
        "ssl_mode" => "TLS 模式",
        "ssl_root_cert" => "根憑證",
        "ssl_client_cert" => "用戶端憑證",
        "ssl_client_key" => "用戶端私鑰",
        "schemas" => "Schema",
        "source_cidr" => "來源網段",
        "method" => "認證方式",
        "privilege" => "權限",
        "row_limit" => "列數上限",
        "theme" => "主題",
        "sql" => "SQL",
        "q" => "搜尋文字",
        "content" => "規則檔",
        "base_sha256" => "讀取時的版本",
        other => other,
    };
    label.to_owned()
}

/// 把 UTC 時間字串轉成本地時間顯示
pub fn local_time(utc: &str) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(utc));
    if date.get_time().is_nan() {
        return utc.to_owned();
    }
    let pad = |n: u32| format!("{n:02}");
    format!(
        "{}-{}-{} {}:{}:{}",
        date.get_full_year(),
        pad(date.get_month() + 1),
        pad(date.get_date()),
        pad(date.get_hours()),
        pad(date.get_minutes()),
        pad(date.get_seconds())
    )
}

/// 覆蓋層對話框
#[component]
pub fn Modal(#[prop(into)] title: String, #[prop(into)] on_close: Callback<()>, children: Children) -> impl IntoView {
    let modal = NodeRef::<leptos::html::Div>::new();
    // 開啟後把焦點移進對話框，鍵盤可以直接操作
    Effect::new(move |_| {
        let Some(element) = modal.get() else { return };
        let target = element.query_selector("[autofocus]").ok().flatten().or_else(|| {
            element.query_selector(".modal-body input, .modal-body select, .modal-body button").ok().flatten()
        });
        if let Some(target) = target.and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = target.focus();
        }
    });

    view! {
        <div class="overlay" on:mousedown=move |_| on_close.run(())>
            <div
                node_ref=modal
                class="modal"
                role="dialog"
                aria-modal="true"
                on:mousedown=|ev| ev.stop_propagation()
                on:keydown=move |ev| {
                    if ev.key() == "Escape" {
                        ev.stop_propagation();
                        on_close.run(());
                    }
                }
            >
                <header class="modal-head">
                    <h2>{title}</h2>
                    <button class="icon-btn" aria-label="關閉" on:click=move |_| on_close.run(())>
                        "×"
                    </button>
                </header>
                <div class="modal-body">{children()}</div>
            </div>
        </div>
    }
}

const STAGES: [(&str, &str); 4] = [("dns", "DNS 解析"), ("tcp", "埠號連通"), ("tls", "TLS"), ("auth", "認證與規則")];

fn stage_index(stage: &str) -> usize {
    match stage {
        "dns" => 0,
        "tcp" => 1,
        "tls" => 2,
        _ => 3,
    }
}

/// 把文字放進剪貼簿
pub fn copy_text(text: &str) {
    let _ = window().navigator().clipboard().write_text(text);
}

/// 連線診斷：卡在哪一階段、原因、下一步
#[component]
pub fn DiagnosisView(diagnosis: Diagnosis) -> impl IntoView {
    let failed = stage_index(&diagnosis.stage);
    let rule = diagnosis.suggested_rule.clone();
    view! {
        <div class="diagnosis" role="alert">
            <ol class="stages">
                {STAGES
                    .iter()
                    .enumerate()
                    .map(|(index, (_, label))| {
                        let class = match index.cmp(&failed) {
                            std::cmp::Ordering::Less => "stage passed",
                            std::cmp::Ordering::Equal => "stage failed",
                            std::cmp::Ordering::Greater => "stage skipped",
                        };
                        view! { <li class=class>{*label}</li> }
                    })
                    .collect_view()}
            </ol>
            <p class="error-title">{diagnosis.message.clone()}</p>
            <p class="diagnosis-label">"下一步"</p>
            <ol class="steps">{diagnosis.steps.iter().map(|step| view! { <li>{step.clone()}</li> }).collect_view()}</ol>
            {rule
                .map(|rule| {
                    let copy = rule.clone();
                    view! {
                        <div class="rule-line">
                            <code>{rule}</code>
                            <button class="btn small" type="button" on:click=move |_| copy_text(&copy)>
                                "複製"
                            </button>
                        </div>
                    }
                })}
            {diagnosis
                .server_message
                .clone()
                .map(|text| {
                    view! {
                        <p class="diagnosis-label">"原始訊息"</p>
                        <pre class="error-raw">{text}</pre>
                    }
                })}
        </div>
    }
}

/// 讓瀏覽器把文字存成檔案
pub fn download(name: &str, mime: &str, text: &str) {
    use wasm_bindgen::JsCast;

    let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(text));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options) else { return };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else { return };
    if let Some(anchor) =
        document().create_element("a").ok().and_then(|el| el.dyn_into::<web_sys::HtmlAnchorElement>().ok())
    {
        anchor.set_href(&url);
        anchor.set_download(name);
        anchor.click();
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}
