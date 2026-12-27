//! EDB 專屬功能共用的部分：實驗性說明、產生語句、物件的建立表單

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, EdbStatement, ObjectScript};

use crate::{
    api,
    ctx::navigate,
    i18n::{sql_comments, t},
    ui::ErrorBox,
    workspace::Ws,
};

/// 只有 EPAS 才有的物件種類
pub fn is_edb(kind: &str) -> bool {
    matches!(kind, "package" | "synonym" | "compound_trigger" | "resource_group")
}

#[component]
pub fn Experimental() -> impl IntoView {
    view! {
        <p class="notice info">
            <span class="tag warn">{t("實驗性")}</span>
            " "
            {t("照官方文件撰寫，還沒在真的 EDB 上測過。建立、修改、刪除只產生語句，由你在 SQL 分頁確認後執行。")}
        </p>
    }
}

/// 把操作變成語句，放進新的 SQL 分頁，不執行
pub fn write_sql(ws: Ws, link_id: String, db: String, statement: EdbStatement, error: RwSignal<Option<ApiError>>, done: Callback<()>) {
    error.set(None);
    spawn_local(async move {
        let url = format!("/api/links/{}/edb/statement", api::enc(&link_id));
        match api::post::<_, ObjectScript>(&url, &statement).await {
            Ok(found) => {
                ws.open_sql_with(&link_id, db, sql_comments(&found.sql));
                done.run(());
                navigate("/");
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        }
    });
}

pub fn text_input(label: &'static str, value: RwSignal<String>, placeholder: &'static str) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <input class="mono" placeholder=placeholder prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
        </label>
    }
}

pub fn text_area(label: &'static str, value: RwSignal<String>, placeholder: &'static str) -> impl IntoView {
    view! {
        <label class="field wide">
            <span>{label}</span>
            <textarea class="mono" rows="4" placeholder=placeholder prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e))></textarea>
        </label>
    }
}

pub fn check_input(label: &'static str, value: RwSignal<bool>) -> impl IntoView {
    view! {
        <label class="check">
            <input type="checkbox" prop:checked=move || value.get() on:change=move |e| value.set(event_target_checked(&e)) />
            {label}
        </label>
    }
}

pub fn filled(value: RwSignal<String>) -> Option<String> {
    Some(value.get_untracked()).filter(|text| !text.trim().is_empty())
}

const EVENTS: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "TRUNCATE"];

/// 建立頁裡四種 EDB 物件的表單
#[component]
pub fn EdbCreate(
    kind: &'static str,
    #[prop(into)] link_id: String,
    #[prop(into)] db: String,
    schema: RwSignal<String>,
    table: RwSignal<String>,
) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let place = StoredValue::new((link_id, db));
    let error = RwSignal::new(None::<ApiError>);
    let name = RwSignal::new(String::new());
    let target_schema = RwSignal::new(schema.get_untracked());
    let target_name = RwSignal::new(String::new());
    let events = EVENTS.map(|event| (event, RwSignal::new(event == "INSERT")));
    let (cpu, dirty) = (RwSignal::new(String::new()), RwSignal::new(String::new()));

    let submit = move |_| {
        let name = name.get_untracked();
        let limit = |value: RwSignal<String>| match filled(value) {
            None => Ok(None),
            Some(text) => text.trim().parse::<f64>().map(Some),
        };
        let schema = schema.get_untracked();
        let statement = match kind {
            "package" => EdbStatement::Package { schema, name },
            "synonym" => EdbStatement::Synonym {
                schema,
                name,
                target_schema: target_schema.get_untracked(),
                target_name: target_name.get_untracked(),
            },
            "compound_trigger" => EdbStatement::CompoundTrigger {
                schema,
                table: table.get_untracked(),
                name,
                events: events.iter().filter(|(_, on)| on.get_untracked()).map(|(event, _)| (*event).to_owned()).collect(),
            },
            _ => match (limit(cpu), limit(dirty)) {
                (Ok(cpu_rate_limit), Ok(dirty_rate_limit)) => EdbStatement::ResourceGroup { name, cpu_rate_limit, dirty_rate_limit },
                _ => {
                    let message = t("上限必須是數字，不限制就留空").to_owned();
                    return error.set(Some(ApiError { code: "validation_failed".into(), message, ..ApiError::default() }));
                }
            },
        };
        let (link_id, db) = place.get_value();
        write_sql(ws, link_id, db, statement, error, Callback::new(|()| ()));
    };

    let lead = match kind {
        "package" => t("Package 把相關的函式、程序與變數收在一起。產生的語句有規格與主體兩段骨架，照註解改成自己的內容。"),
        "synonym" => t("Synonym 是物件的別名。放在 public 時，所有人不寫 schema 也找得到。"),
        "compound_trigger" => t("Compound Trigger 把語句前後與每列前後四個時間點寫在同一個觸發器，並共用變數。"),
        _ => t("資源群組限制一群連線合計能用的 CPU 與寫入量。0 或留空代表不限。"),
    };
    view! {
        <Experimental />
        <p class="muted">{lead}</p>
        <div class="create-form">
            {text_input(t("名稱"), name, "")}
            {(kind == "synonym").then(|| view! {
                {text_input(t("指向的 schema"), target_schema, "")}
                {text_input(t("指向的物件"), target_name, "")}
            })}
            {(kind == "resource_group").then(|| view! {
                {text_input(t("CPU 上限（1 代表一顆核心）"), cpu, t("例如 0.5"))}
                {text_input(t("寫入上限（每秒 KB）"), dirty, t("例如 6144"))}
            })}
            {(kind == "compound_trigger").then(|| events.map(|(event, on)| check_input(event, on)).collect_view())}
        </div>
        <ErrorBox error=error />
        <div class="actions">
            <button class="btn primary" on:click=submit>{t("產生語句")}</button>
        </div>
    }
}
