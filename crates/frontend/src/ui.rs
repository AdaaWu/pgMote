//! 共用的小元件

use leptos::prelude::*;
use pgmote_shared::ApiError;

/// 顯示錯誤：訊息、欄位、資料庫原始訊息、下一步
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
    view! {
        <div class="overlay" on:mousedown=move |_| on_close.run(())>
            <div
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
