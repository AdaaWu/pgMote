//! 資料表匯入匯出子分頁

use crate::i18n::{t, tf};
use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, JobInfo, Permission};
use serde::Deserialize;
use wasm_bindgen::JsCast;

use super::ObjectRef;
use crate::{
    api,
    ctx::can,
    files::{self, FilePicker, Pick, Picked},
    icons::Icon,
    ui::ErrorBox,
};

#[derive(Deserialize)]
struct Imported {
    rows: u64,
}

const ENCODINGS: [&str; 6] = ["UTF8", "BIG5", "SJIS", "EUC_JP", "LATIN1", "WIN1252"];

/// 共用的格式選項
#[derive(Clone, Copy)]
struct Options {
    format: RwSignal<String>,
    header: RwSignal<bool>,
    delimiter: RwSignal<String>,
    encoding: RwSignal<String>,
    columns: RwSignal<String>,
    null: RwSignal<String>,
    quote: RwSignal<String>,
    escape: RwSignal<String>,
    /// 一律加引號的欄位（匯出）
    force_quote: RwSignal<String>,
    /// 以下只有匯入用
    default: RwSignal<String>,
    force_not_null: RwSignal<String>,
    force_null: RwSignal<String>,
}

impl Options {
    fn new() -> Self {
        Self {
            format: RwSignal::new("csv".into()),
            header: RwSignal::new(true),
            delimiter: RwSignal::new(",".into()),
            encoding: RwSignal::new("UTF8".into()),
            columns: RwSignal::new(String::new()),
            null: RwSignal::new(String::new()),
            quote: RwSignal::new(String::new()),
            escape: RwSignal::new(String::new()),
            force_quote: RwSignal::new(String::new()),
            default: RwSignal::new(String::new()),
            force_not_null: RwSignal::new(String::new()),
            force_null: RwSignal::new(String::new()),
        }
    }

    fn query(&self) -> String {
        let format = self.format.get_untracked();
        let csv = format == "csv";
        let mut parts = vec![format!("format={}", api::enc(&format))];
        if format == "binary" {
            let columns = self.columns.get_untracked();
            if !columns.trim().is_empty() {
                parts.push(format!("columns={}", api::enc(&columns)));
            }
            return parts.join("&");
        }
        if csv {
            parts.push(format!("header={}", self.header.get_untracked()));
            for (name, value) in [
                ("quote", self.quote),
                ("escape", self.escape),
                ("force_quote", self.force_quote),
                ("force_not_null", self.force_not_null),
                ("force_null", self.force_null),
            ] {
                let value = value.get_untracked();
                if !value.trim().is_empty() {
                    parts.push(format!("{name}={}", api::enc(value.trim())));
                }
            }
        }
        let default = self.default.get_untracked();
        if !default.is_empty() {
            parts.push(format!("default={}", api::enc(&default)));
        }
        let delimiter = self.delimiter.get_untracked();
        if !delimiter.is_empty() {
            let delimiter = if delimiter == "\\t" { "\t".to_owned() } else { delimiter };
            parts.push(format!("delimiter={}", api::enc(&delimiter)));
        }
        parts.push(format!("encoding={}", api::enc(&self.encoding.get_untracked())));
        let columns = self.columns.get_untracked();
        if !columns.trim().is_empty() {
            parts.push(format!("columns={}", api::enc(&columns)));
        }
        let null = self.null.get_untracked();
        if !null.is_empty() || !csv {
            parts.push(format!("null={}", api::enc(&null)));
        }
        parts.join("&")
    }
}

fn option_fields(options: Options, import: bool) -> impl IntoView {
    let text = |label: &'static str, value: RwSignal<String>| {
        view! {
            <label class="field">
                <span>{label}</span>
                <input class="mono" prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
            </label>
        }
    };
    let format = options.format;
    view! {
        <div class="create-form" data-tour="transfer-options">
            <label class="field">
                <span>{t("格式")}</span>
                <select prop:value=move || options.format.get() on:change=move |e| options.format.set(event_target_value(&e))>
                    <option value="csv">"CSV"</option>
                    <option value="text">{t("文字（Tab 分隔）")}</option>
                    <option value="binary">{t("二進位（只能在相同型別的資料表之間搬）")}</option>
                </select>
            </label>
            <label class="field" class:hidden=move || format.get() == "binary">
                <span>{t("分隔符號（\\t 代表 Tab）")}</span>
                <input class="mono" prop:value=move || options.delimiter.get() on:input=move |e| options.delimiter.set(event_target_value(&e)) />
            </label>
            <label class="field" class:hidden=move || format.get() == "binary">
                <span>{t("編碼")}</span>
                <select prop:value=move || options.encoding.get() on:change=move |e| options.encoding.set(event_target_value(&e))>
                    {ENCODINGS.iter().map(|e| view! { <option value=*e>{*e}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>{t("欄位（逗號分隔，留空全部）")}</span>
                <input class="mono" prop:value=move || options.columns.get() on:input=move |e| options.columns.set(event_target_value(&e)) />
            </label>
            <label class="field" class:hidden=move || format.get() == "binary">
                <span>{t("代表 NULL 的字串")}</span>
                <input class="mono" prop:value=move || options.null.get() on:input=move |e| options.null.set(event_target_value(&e)) />
            </label>
            <label class="check" class:hidden=move || format.get() != "csv">
                <input type="checkbox" prop:checked=move || options.header.get() on:change=move |e| options.header.set(event_target_checked(&e)) />
                {t("第一行是欄名（CSV）")}
            </label>
        </div>
        <details class="advanced" class:hidden=move || format.get() == "binary">
            <summary>{t("引號、預設值與空值的處理")}</summary>
            <div class="create-form">
                <Show when=move || format.get() == "csv">
                    {text(t("引號字元（留空為雙引號）"), options.quote)}
                    {text(t("跳脫字元（留空同引號字元）"), options.escape)}
                    {if import {
                        view! {
                            {text(t("空值字串照原文匯入的欄位（逗號分隔）"), options.force_not_null)}
                            {text(t("加了引號的空值字串也當成 NULL 的欄位（逗號分隔）"), options.force_null)}
                        }
                            .into_any()
                    } else {
                        text(t("一律加引號的欄位（逗號分隔，填 * 為全部）"), options.force_quote).into_any()
                    }}
                </Show>
                {import.then(|| text(t("代表「用欄位預設值」的字串（PostgreSQL 16 起）"), options.default))}
            </div>
        </details>
    }
}

#[component]
pub fn TransferView(object: ObjectRef) -> impl IntoView {
    let base = format!(
        "/api/links/{}/db/{}/tables/{}",
        api::enc(&object.link_id),
        api::enc(&object.db),
        object.oid
    );
    let base = StoredValue::new(base);
    let can_import = object.kind == "table";
    let export_options = Options::new();
    let import_options = Options::new();
    let on_error = RwSignal::new("stop".to_owned());
    let verbose = RwSignal::new(false);
    let reject_limit = RwSignal::new(String::new());
    let export_error = RwSignal::new(None::<ApiError>);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(None::<String>);
    let exported = RwSignal::new(None::<String>);
    // 沒有值代表用自己電腦上的檔案
    let server_file = RwSignal::new(None::<String>);
    let picking = RwSignal::new(None::<&'static str>);
    let name = StoredValue::new(object.name.clone());

    let do_export = move |_| {
        let url = format!("{}/export?{}", base.get_value(), export_options.query());
        export_error.set(None);
        spawn_local(async move {
            // 先檢查設定，錯誤才能顯示在畫面上
            if let Err(e) = api::get::<Empty>(&format!("{url}&check=true")).await {
                return export_error.set(Some(e));
            }
            let document = window().document().expect("document");
            if let Ok(anchor) = document.create_element("a") {
                let anchor: web_sys::HtmlAnchorElement = anchor.unchecked_into();
                anchor.set_href(&url);
                anchor.set_download("");
                anchor.click();
            }
        });
    };

    let save_export = move |picked: Picked| {
        picking.set(None);
        export_error.set(None);
        exported.set(None);
        let url = format!(
            "{}/export?{}&file={}&overwrite={}",
            base.get_value(),
            export_options.query(),
            api::enc(&picked.path),
            picked.overwrite
        );
        spawn_local(async move {
            match api::post::<_, JobInfo>(&url, &Empty {}).await {
                Ok(_) => exported.set(Some(tf("正在存到 {0}，進度在「背景程序」頁", &[&files::shown(&picked.path)]))),
                Err(e) => export_error.set(Some(e)),
            }
        });
    };
    let export_name = move || {
        let ext = match export_options.format.get_untracked().as_str() {
            "binary" => "bin",
            "text" => "txt",
            _ => "csv",
        };
        files::clean(&format!("{}.{ext}", name.get_value()))
    };

    let do_import = move |_| {
        error.set(None);
        done.set(None);
        let stored = server_file.get_untracked();
        let file = file_input.get().and_then(|input| input.files()).and_then(|files| files.get(0));
        if stored.is_none() && file.is_none() {
            error.set(Some(ApiError { code: "no_file".into(), message: t("請先選擇檔案").into(), ..ApiError::default() }));
            return;
        }
        let mut url = format!("{}/import?{}", base.get_value(), import_options.query());
        if import_options.format.get_untracked() != "binary" {
            url.push_str(&format!("&on_error={}", on_error.get_untracked()));
            if on_error.get_untracked() == "ignore" {
                if verbose.get_untracked() {
                    url.push_str("&log_verbosity=verbose");
                }
                let limit = reject_limit.get_untracked();
                if !limit.trim().is_empty() {
                    url.push_str(&format!("&reject_limit={}", api::enc(limit.trim())));
                }
            }
        }
        let body = match &stored {
            Some(path) => {
                url.push_str(&format!("&file={}", api::enc(path)));
                "".into()
            }
            None => wasm_bindgen::JsValue::from(file),
        };
        busy.set(true);
        spawn_local(async move {
            let network = || ApiError { code: "network".into(), message: t("無法連到 pgMote 伺服器").into(), ..ApiError::default() };
            let sent = match Request::post(&url).header("Content-Type", "application/octet-stream").body(body) {
                Ok(request) => request.send().await.map_err(|_| network()),
                Err(_) => Err(network()),
            };
            match sent {
                Ok(response) if response.ok() => match response.json::<Imported>().await {
                    Ok(found) => done.set(Some(tf("✓ 已匯入 {0} 列", &[&found.rows]))),
                    Err(_) => error.set(Some(network())),
                },
                Ok(response) => error.set(Some(api::error_of(response).await)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="card-grid" data-tour="transfer-panel">
            <section class="panel">
                <h2 class="with-icon"><Icon name="download" />{t("匯出")}</h2>
                {option_fields(export_options, false)}
                <ErrorBox error=export_error />
                {move || exported.get().map(|text| view! { <p class="notice ok">{text}</p> })}
                <div class="actions">
                    {can(Permission::Files)
                        .then(|| {
                            view! {
                                <button class="btn" on:click=move |_| picking.set(Some("save"))>
                                    <Icon name="files" />
                                    {t("存到檔案空間…")}
                                </button>
                            }
                        })}
                    <button class="btn primary" data-tour="transfer-download" on:click=do_export>{t("下載檔案")}</button>
                </div>
            </section>
            {can_import
                .then(|| {
                    view! {
                        <section class="panel">
                            <h2 class="with-icon" data-tour="transfer-import"><Icon name="upload" />{t("匯入")}</h2>
                            <p class="muted">{t("任一列出錯時預設整批不寫入；PostgreSQL 17 以上可改為略過錯誤列。")}</p>
                            <div class="field">
                                <span>{t("檔案")}</span>
                                <input
                                    type="file"
                                    accept=".csv,.txt,.tsv,.bin,text/csv,text/plain"
                                    aria-label=t("檔案")
                                    class:hidden=move || server_file.with(Option::is_some)
                                    node_ref=file_input
                                />
                                {can(Permission::Files)
                                    .then(|| {
                                        view! {
                                            <span class="pick-row">
                                                <button class="btn pick-btn" type="button" on:click=move |_| picking.set(Some("file"))>
                                                    <Icon name="files" />
                                                    <span>
                                                        {move || server_file.get().map_or_else(|| t("改用檔案空間裡的檔案…").to_owned(), |path| files::shown(&path))}
                                                    </span>
                                                </button>
                                                <Show when=move || server_file.with(Option::is_some)>
                                                    <button
                                                        class="icon-btn"
                                                        type="button"
                                                        title=t("改用自己電腦上的檔案")
                                                        aria-label=t("改用自己電腦上的檔案")
                                                        on:click=move |_| server_file.set(None)
                                                    >
                                                        <Icon name="close" />
                                                    </button>
                                                </Show>
                                            </span>
                                        }
                                    })}
                            </div>
                            {option_fields(import_options, true)}
                            <label class="field" class:hidden=move || import_options.format.get() == "binary">
                                <span>{t("遇到錯誤的列")}</span>
                                <select prop:value=move || on_error.get() on:change=move |e| on_error.set(event_target_value(&e))>
                                    <option value="stop">{t("停止，整批不寫入")}</option>
                                    <option value="ignore">{t("略過該列（PG 17+）")}</option>
                                </select>
                            </label>
                            <Show when=move || on_error.get() == "ignore" && import_options.format.get() != "binary">
                                <label class="field">
                                    <span>{t("最多略過幾列，超過就整批不寫入（留空不限，PostgreSQL 18 起）")}</span>
                                    <input type="number" min="1" class="mono" prop:value=move || reject_limit.get() on:input=move |e| reject_limit.set(event_target_value(&e)) />
                                </label>
                                <label class="check">
                                    <input type="checkbox" prop:checked=move || verbose.get() on:change=move |e| verbose.set(event_target_checked(&e)) />
                                    {t("把略過的列寫進背景程序的輸出")}
                                </label>
                            </Show>
                            <ErrorBox error=error />
                            <div class="actions">
                                <button class="btn primary" disabled=move || busy.get() on:click=do_import>
                                    {move || if busy.get() { t("匯入中…") } else { t("開始匯入") }}
                                </button>
                            </div>
                            {move || done.get().map(|text| view! { <p class="notice ok">{text}</p> })}
                        </section>
                    }
                })}
        </div>
        {move || {
            let close = move |()| picking.set(None);
            Some(match picking.get()? {
                "save" => {
                    view! {
                        <FilePicker
                            title=t("把匯出檔存到檔案空間")
                            action=t("開始匯出")
                            pick=Pick::Save { name: export_name(), replace: true }
                            on_pick=save_export
                            on_close=close
                        />
                    }
                        .into_any()
                }
                _ => {
                    let chosen = move |picked: Picked| {
                        server_file.set(Some(picked.path));
                        picking.set(None);
                    };
                    view! {
                        <FilePicker
                            title=t("選擇要匯入的檔案")
                            action=t("選這個檔案")
                            pick=Pick::File { limit: None }
                            on_pick=chosen
                            on_close=close
                        />
                    }
                        .into_any()
                }
            })
        }}
    }
}
