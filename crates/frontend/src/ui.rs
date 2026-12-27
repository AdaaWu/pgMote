//! 共用的小元件

use crate::i18n::{t, tf};
use leptos::prelude::*;
use pgmote_shared::{ApiError, Diagnosis};
use wasm_bindgen::JsCast;

/// 顯示錯誤：訊息、欄位、資料庫原始訊息、下一步
/// 品牌標誌與字標
#[component]
pub fn Brand() -> impl IntoView {
    view! {
        <p class="brand">
            <img class="logo" src="/logo.svg" alt="" />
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
                        let wait = e.retry_after_secs.map(|secs| tf("請等 {0} 後再試。", &[&wait_text(secs)]));
                        let sqlstate = e.sqlstate.clone().map(|code| format!("SQLSTATE {code}"));
                        view! {
                            <div class="error-box" role="alert">
                                <p class="error-title">{e.message.clone()}</p>
                                {wait.map(|text| view! { <p>{text}</p> })}
                                <ul class="error-fields">
                                    {e
                                        .fields
                                        .iter()
                                        .map(|f| view! { <li>{tf("{0}：{1}", &[&field_label(&f.field), &f.message])}</li> })
                                        .collect_view()}
                                </ul>
                                {(!e.details.is_empty()).then(|| view! { <pre class="error-raw">{e.details.join("\n")}</pre> })}
                                {e.backup.clone().map(|path| view! { <p>{t("備份檔：")} <code class="mono">{path}</code></p> })}
                                {e.server_message.clone().map(|text| view! { <pre class="error-raw">{text}</pre> })}
                                {sqlstate.map(|text| view! { <p class="muted">{text}</p> })}
                                {e.hint.clone().map(|text| view! { <p>{t("下一步：")} {text}</p> })}
                            </div>
                        }
                    })
            }}
        </Show>
    }
}

fn wait_text(secs: u64) -> String {
    if secs >= 60 { tf("{0} 分鐘", &[&secs.div_ceil(60)]) } else { tf("{0} 秒", &[&secs]) }
}

/// 欄位代號的中文名稱
pub fn field_label(field: &str) -> String {
    // steps[0].code 這類清單裡的欄位
    if let Some((list, rest)) = field.split_once('[')
        && let Some((index, inner)) = rest.split_once("].")
        && let Ok(index) = index.parse::<usize>()
    {
        let part = if list == "steps" { tf("步驟 {0}", &[&(index + 1)]) } else { tf("排程 {0}", &[&(index + 1)]) };
        return format!("{part} {}", field_label(inner));
    }
    let label = match field {
        "setup_code" => t("設定碼"),
        "password" => t("密碼"),
        "new_password" => t("新密碼"),
        "name" => t("名稱"),
        "host" => t("主機"),
        "port" => t("埠號"),
        "database" => t("資料庫"),
        "username" => t("使用者"),
        "password_mode" => t("密碼儲存方式"),
        "passfile_path" => t("密碼檔路徑"),
        "ssl_mode" => t("TLS 模式"),
        "ssl_root_cert" => t("根憑證"),
        "ssl_client_cert" => t("用戶端憑證"),
        "ssl_client_key" => t("用戶端私鑰"),
        "service_file" => t("服務檔路徑"),
        "service_name" => t("服務名稱"),
        "connect_timeout" => t("連線逾時（秒）"),
        "role" | "role_id" => t("角色"),
        "display_name" => t("顯示名稱"),
        "email" => t("信箱"),
        "transfer_to" => t("接收連線與檔案的帳號"),
        "permissions" => t("權限"),
        "params" => t("參數"),
        "on_connect_sql" => t("連入後執行的語句"),
        "group_id" => t("分組"),
        "tags" => t("標籤"),
        "color" => t("顏色"),
        "items" => t("共用對象"),
        "file" | "path" | "from" => t("檔案"),
        "folder" => t("資料夾"),
        "to" => t("新的位置"),
        "connection_ids" => t("連線"),
        "tunnel" => t("SSH 通道"),
        "private_key" => t("私鑰"),
        "auth" => t("驗證方式"),
        "schemas" => "Schema",
        "source_cidr" => t("來源網段"),
        "method" => t("認證方式"),
        "privilege" => t("權限"),
        "row_limit" => t("列數上限"),
        "theme" => t("主題"),
        "sql" => "SQL",
        "q" => t("搜尋文字"),
        "content" => t("規則檔"),
        "base_sha256" => t("讀取時的版本"),
        "table" => t("資料表"),
        "events" => t("事件"),
        "target_schema" => t("指向的 schema"),
        "target_name" => t("指向的物件"),
        "cpu_rate_limit" => t("CPU 上限（1 代表一顆核心）"),
        "dirty_rate_limit" => t("寫入上限（每秒 KB）"),
        "program" => t("排程程式"),
        "program_type" => t("種類"),
        "arguments" => t("參數"),
        "action" => t("動作"),
        "api_key" => t("Anthropic API 金鑰"),
        "model" => t("模型"),
        "question" => t("問題"),
        "plan" => t("執行計畫"),
        "language" => t("語系"),
        "repeat_interval" => t("重複頻率"),
        "region" => t("地區"),
        "version" => t("版本"),
        "class" => t("規格"),
        "job_class" => t("分類"),
        "schedule" => t("排程"),
        "command" => t("執行什麼"),
        "steps" => t("步驟"),
        "code" => t("執行什麼"),
        "connection" => t("連線字串"),
        "times" => t("什麼時候"),
        "start" => t("開始時間"),
        "end" => t("結束時間"),
        "exceptions" => t("例外"),
        "max_instances" => t("同時最多幾個在跑（空白不限）"),
        "storage_gb" => t("磁碟大小（GB）"),
        "storage_type" => t("磁碟類型"),
        "iops" => "IOPS",
        "admin_user" => t("管理員帳號"),
        "allow" | "cidr" => t("允許連入的位址"),
        "high_availability" => t("高可用"),
        "resource_group" => t("資源群組"),
        "access_key_id" => t("存取金鑰 ID"),
        "secret_access_key" => t("私密存取金鑰"),
        "session_token" => t("工作階段權杖（臨時憑證才有）"),
        "tenant_id" => t("租用戶 ID"),
        "client_id" => t("用戶端 ID"),
        "client_secret" => t("用戶端密碼"),
        "subscription_id" => t("訂閱 ID"),
        "key_json" => t("服務帳號金鑰檔的內容"),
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

/// 位元組數換成好讀的單位
pub fn bytes(value: i64) -> String {
    let (mut size, mut unit) = (value as f64, 0);
    while size >= 1024.0 && unit < 4 {
        size /= 1024.0;
        unit += 1;
    }
    let unit = ["B", "KB", "MB", "GB", "TB"][unit];
    if size >= 100.0 || unit == "B" { format!("{size:.0} {unit}") } else { format!("{size:.1} {unit}") }
}

/// 整數加千分位
pub fn number(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// 出現時就取得游標的欄位；後來才放進畫面的元素，瀏覽器不處理 autofocus
pub fn focused<E>() -> NodeRef<E>
where
    E: leptos::html::ElementType + 'static,
    E::Output: JsCast + Clone + 'static,
{
    let field = NodeRef::<E>::new();
    Effect::new(move |_| {
        if let Some(field) = field.get() {
            let _ = field.unchecked_into::<web_sys::HtmlElement>().focus();
        }
    });
    field
}

/// `watch` 讀到的值停止變動半秒後執行
pub fn when_settled(watch: impl Fn() + 'static, run: impl Fn() + Copy + 'static) {
    let ticket = StoredValue::new(0u32);
    Effect::new(move |_| {
        watch();
        let serial = ticket.get_value() + 1;
        ticket.set_value(serial);
        let settled = move || {
            if ticket.try_get_value() == Some(serial) {
                run();
            }
        };
        set_timeout(settled, std::time::Duration::from_millis(500));
    });
}

/// 覆蓋層對話框
#[component]
pub fn Modal(
    #[prop(into)] title: String,
    #[prop(into)] on_close: Callback<()>,
    #[prop(optional)] guide: Option<&'static crate::guide::Guide>,
    children: Children,
) -> impl IntoView {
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
                    {guide.map(|guide| view! { <crate::guide::PageGuide guide=guide /> })}
                    <span class="spacer"></span>
                    <button class="icon-btn" aria-label=t("關閉") on:click=move |_| on_close.run(())>
                        <crate::icons::Icon name="close" />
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
                        view! { <li class=class>{t(label)}</li> }
                    })
                    .collect_view()}
            </ol>
            <p class="error-title">{diagnosis.message.clone()}</p>
            <p class="diagnosis-label">{t("下一步")}</p>
            <ol class="steps">{diagnosis.steps.iter().map(|step| view! { <li>{step.clone()}</li> }).collect_view()}</ol>
            {rule
                .map(|rule| {
                    let copy = rule.clone();
                    view! {
                        <div class="rule-line">
                            <code>{rule}</code>
                            <button class="btn small" type="button" on:click=move |_| copy_text(&copy)>
                                {t("複製")}
                            </button>
                        </div>
                    }
                })}
            {diagnosis
                .server_message
                .clone()
                .map(|text| {
                    view! {
                        <p class="diagnosis-label">{t("原始訊息")}</p>
                        <pre class="error-raw">{text}</pre>
                    }
                })}
        </div>
    }
}

/// 圖示按鈕加彈出區塊，點外面或按 Esc 收起
#[component]
pub fn Popover(icon: &'static str, title: &'static str, children: ChildrenFn) -> impl IntoView {
    let open = RwSignal::new(false);
    let outside = window_event_listener(leptos::ev::mousedown, move |_| open.set(false));
    on_cleanup(move || outside.remove());
    let children = StoredValue::new(children);
    view! {
        <div
            class="menu-anchor"
            on:mousedown=|event| event.stop_propagation()
            on:keydown=move |event| {
                if event.key() == "Escape" {
                    open.set(false);
                }
            }
        >
            <button
                class="icon-btn"
                class:active=move || open.get()
                title=title
                aria-label=title
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|value| *value = !*value)
            >
                <crate::icons::Icon name=icon />
            </button>
            <Show when=move || open.get()>
                <div class="menu popover">{children.with_value(|children| children())}</div>
            </Show>
        </div>
    }
}

/// 按鈕加下拉清單，選了一項就收起來
#[component]
pub fn Menu(
    label: &'static str,
    icon: &'static str,
    /// 只顯示圖示，名稱放在提示
    #[prop(optional)]
    compact: bool,
    /// 代號與顯示的文字
    items: Vec<(&'static str, &'static str)>,
    on_pick: Callback<&'static str>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let outside = window_event_listener(leptos::ev::mousedown, move |_| open.set(false));
    on_cleanup(move || outside.remove());
    let items = StoredValue::new(items);
    view! {
        <div
            class="menu-anchor"
            on:mousedown=|event| event.stop_propagation()
            on:keydown=move |event| {
                if event.key() == "Escape" {
                    open.set(false);
                }
            }
        >
            <button
                class=if compact { "icon-btn" } else { "btn small" }
                title=compact.then_some(label)
                aria-label=compact.then_some(label)
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|value| *value = !*value)
            >
                <crate::icons::Icon name=icon />
                {(!compact).then_some(label)}
            </button>
            <Show when=move || open.get()>
                <div class="menu" role="menu">
                    {items
                        .get_value()
                        .into_iter()
                        .map(|(value, text)| {
                            view! {
                                <button
                                    class="menu-item"
                                    role="menuitem"
                                    on:click=move |_| {
                                        open.set(false);
                                        on_pick.run(value);
                                    }
                                >
                                    {text}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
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

/// 下載伺服器產生的檔案
pub fn download_url(url: &str) {
    use wasm_bindgen::JsCast;

    if let Some(anchor) =
        document().create_element("a").ok().and_then(|el| el.dyn_into::<web_sys::HtmlAnchorElement>().ok())
    {
        anchor.set_href(url);
        anchor.set_download("");
        anchor.click();
    }
}

/// 需要連線才能用的頁面：帶使用者回工作區開連線
#[component]
pub fn NeedLink() -> impl IntoView {
    view! {
        <section class="panel need-link">
            <crate::icons::KindIcon kind="database" />
            <p>{t("這一頁要先連上資料庫。")}</p>
            <button class="btn primary" on:click=move |_| crate::ctx::navigate("/")>
                {t("到工作區開啟連線")}
            </button>
        </section>
    }
}

/// 元素目前的寬高；側欄拖寬、視窗縮放都會更新
pub fn measured(target: NodeRef<leptos::html::Div>) -> RwSignal<(f64, f64)> {
    use wasm_bindgen::prelude::Closure;
    let size = RwSignal::new((0.0, 0.0));
    Effect::new(move |_| {
        let Some(element) = target.get() else { return };
        let watched = element.clone();
        let update = Closure::<dyn FnMut()>::new(move || {
            let next = (watched.client_width() as f64, watched.client_height() as f64);
            if next.0 > 0.0 && size.try_get_untracked().is_some_and(|old| old != next) {
                size.set(next);
            }
        });
        if let Ok(observer) = web_sys::ResizeObserver::new(update.as_ref().unchecked_ref()) {
            observer.observe(&element);
            let kept = StoredValue::new_local((observer, update));
            on_cleanup(move || kept.with_value(|(observer, _)| observer.disconnect()));
        }
    });
    size
}
