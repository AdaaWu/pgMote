//! 存取規則唯讀檢視分頁

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, HbaRuleItem, Items};

use crate::{api, ui::ErrorBox};

#[component]
pub fn HbaView(link_id: String, link_name: String) -> impl IntoView {
    let rules = RwSignal::new(None::<Vec<HbaRuleItem>>);
    let error = RwSignal::new(None::<ApiError>);
    let link_id = StoredValue::new(link_id);

    let load = move || {
        error.set(None);
        spawn_local(async move {
            let url = format!("/api/links/{}/hba", api::enc(&link_id.get_value()));
            match api::get::<Items<HbaRuleItem>>(&url).await {
                Ok(list) => rules.set(Some(list.items)),
                Err(e) => {
                    rules.set(Some(Vec::new()));
                    error.set(Some(e));
                }
            }
        });
    };
    load();

    let summary = move || {
        rules.with(|list| {
            list.as_ref().map(|list| {
                let shadowed = list.iter().filter(|r| r.shadowed_by.is_some()).count();
                let broken = list.iter().filter(|r| r.error.is_some()).count();
                format!("共 {} 條規則 · {shadowed} 條被遮蔽 · {broken} 條有錯誤", list.len())
            })
        })
    };

    view! {
        <section class="object-view">
            <header class="object-head">
                <span class="kind-icon big">"HBA"</span>
                <div class="object-title">
                    <h1>"存取規則"</h1>
                    <p class="muted">{link_name} " · 依檔案順序列出，由上到下比對，第一條符合的規則生效"</p>
                </div>
                <button class="btn small" on:click=move |_| load()>
                    "重新整理"
                </button>
            </header>
            <ErrorBox error=error />
            <p class="muted small">{summary}</p>
            <div class="object-body">
                {move || match rules.get() {
                    None => view! { <p class="muted">"載入中…"</p> }.into_any(),
                    Some(list) if list.is_empty() => view! { <span></span> }.into_any(),
                    Some(list) => {
                        view! {
                            <div class="table-wrap">
                                <table class="data hba-table">
                                    <thead>
                                        <tr>
                                            <th>"行號"</th>
                                            <th>"類型"</th>
                                            <th>"資料庫"</th>
                                            <th>"使用者"</th>
                                            <th>"位址"</th>
                                            <th>"認證方式"</th>
                                            <th>"選項"</th>
                                            <th>"狀態"</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        {list
                                            .into_iter()
                                            .map(|rule| {
                                                let status = match (&rule.error, rule.shadowed_by) {
                                                    (Some(text), _) => {
                                                        view! { <span class="tag fail" title=text.clone()>"✕ 錯誤：" {text.clone()}</span> }
                                                            .into_any()
                                                    }
                                                    (None, Some(line)) => {
                                                        view! {
                                                            <span class="tag warn">{format!("⚠ 被第 {line} 行遮蔽，不會生效")}</span>
                                                        }
                                                            .into_any()
                                                    }
                                                    _ => view! { <span class="tag ok">"✓ 有效"</span> }.into_any(),
                                                };
                                                view! {
                                                    <tr
                                                        class:shadowed=rule.shadowed_by.is_some()
                                                        class:broken=rule.error.is_some()
                                                    >
                                                        <td class="mono">{rule.line}</td>
                                                        <td class="mono">{rule.conn_type.unwrap_or_default()}</td>
                                                        <td class="mono">{rule.databases.join(", ")}</td>
                                                        <td class="mono">{rule.users.join(", ")}</td>
                                                        <td class="mono">{rule.address.unwrap_or_default()}</td>
                                                        <td class="mono">{rule.method.unwrap_or_default()}</td>
                                                        <td class="mono">{rule.options.join(" ")}</td>
                                                        <td>{status}</td>
                                                    </tr>
                                                }
                                            })
                                            .collect_view()}
                                    </tbody>
                                </table>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </div>
        </section>
    }
}
