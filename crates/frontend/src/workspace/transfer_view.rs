//! 資料表匯入匯出子分頁

use crate::i18n::{t, tf};
use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::ApiError;
use serde::Deserialize;
use wasm_bindgen::JsCast;

use super::ObjectRef;
use crate::{api, icons::Icon, ui::ErrorBox};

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
        }
    }

    fn query(&self) -> String {
        let csv = self.format.get_untracked() == "csv";
        let mut parts = vec![format!("format={}", api::enc(&self.format.get_untracked()))];
        if csv {
            parts.push(format!("header={}", self.header.get_untracked()));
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

fn option_fields(options: Options) -> impl IntoView {
    view! {
        <div class="create-form" data-tour="transfer-options">
            <label class="field">
                <span>{t("格式")}</span>
                <select prop:value=move || options.format.get() on:change=move |e| options.format.set(event_target_value(&e))>
                    <option value="csv">"CSV"</option>
                    <option value="text">{t("文字（Tab 分隔）")}</option>
                </select>
            </label>
            <label class="field">
                <span>{t("分隔符號（\\t 代表 Tab）")}</span>
                <input class="mono" prop:value=move || options.delimiter.get() on:input=move |e| options.delimiter.set(event_target_value(&e)) />
            </label>
            <label class="field">
                <span>{t("編碼")}</span>
                <select prop:value=move || options.encoding.get() on:change=move |e| options.encoding.set(event_target_value(&e))>
                    {ENCODINGS.iter().map(|e| view! { <option value=*e>{*e}</option> }).collect_view()}
                </select>
            </label>
            <label class="field">
                <span>{t("欄位（逗號分隔，留空全部）")}</span>
                <input class="mono" prop:value=move || options.columns.get() on:input=move |e| options.columns.set(event_target_value(&e)) />
            </label>
            <label class="field">
                <span>{t("代表 NULL 的字串")}</span>
                <input class="mono" prop:value=move || options.null.get() on:input=move |e| options.null.set(event_target_value(&e)) />
            </label>
            <label class="check">
                <input type="checkbox" prop:checked=move || options.header.get() on:change=move |e| options.header.set(event_target_checked(&e)) />
                {t("第一行是欄名（CSV）")}
            </label>
        </div>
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
    let file_input = NodeRef::<leptos::html::Input>::new();
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(None::<String>);

    let do_export = move |_| {
        let url = format!("{}/export?{}", base.get_value(), export_options.query());
        let document = window().document().expect("document");
        if let Ok(anchor) = document.create_element("a") {
            let anchor: web_sys::HtmlAnchorElement = anchor.unchecked_into();
            anchor.set_href(&url);
            anchor.set_download("");
            anchor.click();
        }
    };

    let do_import = move |_| {
        error.set(None);
        done.set(None);
        let file = file_input.get().and_then(|input| input.files()).and_then(|files| files.get(0));
        let Some(file) = file else {
            error.set(Some(ApiError { code: "no_file".into(), message: t("請先選擇檔案").into(), ..ApiError::default() }));
            return;
        };
        let url = format!("{}/import?{}&on_error={}", base.get_value(), import_options.query(), on_error.get_untracked());
        busy.set(true);
        spawn_local(async move {
            let network = || ApiError { code: "network".into(), message: t("無法連到 pgMote 伺服器").into(), ..ApiError::default() };
            let sent = match Request::post(&url).header("Content-Type", "application/octet-stream").body(file) {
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
                {option_fields(export_options)}
                <div class="actions">
                    <button class="btn primary" data-tour="transfer-download" on:click=do_export>{t("下載檔案")}</button>
                </div>
            </section>
            {can_import
                .then(|| {
                    view! {
                        <section class="panel">
                            <h2 class="with-icon" data-tour="transfer-import"><Icon name="upload" />{t("匯入")}</h2>
                            <p class="muted">{t("任一列出錯時預設整批不寫入；PostgreSQL 17 以上可改為略過錯誤列。")}</p>
                            <label class="field">
                                <span>{t("檔案")}</span>
                                <input type="file" accept=".csv,.txt,.tsv,text/csv,text/plain" node_ref=file_input />
                            </label>
                            {option_fields(import_options)}
                            <label class="field">
                                <span>{t("遇到錯誤的列")}</span>
                                <select prop:value=move || on_error.get() on:change=move |e| on_error.set(event_target_value(&e))>
                                    <option value="stop">{t("停止，整批不寫入")}</option>
                                    <option value="ignore">{t("略過該列（PG 17+）")}</option>
                                </select>
                            </label>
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
    }
}
