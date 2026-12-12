//! 存取規則分頁：唯讀檢視；同機模式可編輯並安全套用

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, HbaApplied, HbaApplyRequest, HbaContent, HbaFile, HbaPreview, HbaRuleItem, Items};

use crate::{api, ui::ErrorBox};

fn reason_text(reason: &str) -> &'static str {
    match reason {
        "no_permission" => "目前帳號讀不到規則檔，請改用 superuser 連線",
        "not_found" => "pgMote 所在主機上沒有這個檔案，兩者不在同一台主機",
        "different_file" => "pgMote 主機上同路徑的檔案和伺服器讀到的不同，不是同一個檔案",
        "not_writable" => "pgMote 的作業系統帳號不能寫這個檔案",
        "not_utf8" => "規則檔不是 UTF-8 文字，無法在這裡編輯",
        _ => "無法判斷是否在同一台主機",
    }
}

#[component]
fn RulesTable(rules: Vec<HbaRuleItem>) -> impl IntoView {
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
                    {rules
                        .into_iter()
                        .map(|rule| {
                            let status = match (&rule.error, rule.shadowed_by) {
                                (Some(text), _) => {
                                    view! { <span class="tag fail" title=text.clone()>"✕ 錯誤：" {text.clone()}</span> }
                                        .into_any()
                                }
                                (None, Some(line)) => {
                                    view! { <span class="tag warn">{format!("⚠ 被第 {line} 行遮蔽，不會生效")}</span> }
                                        .into_any()
                                }
                                _ => view! { <span class="tag ok">"✓ 有效"</span> }.into_any(),
                            };
                            view! {
                                <tr class:shadowed=rule.shadowed_by.is_some() class:broken=rule.error.is_some()>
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
}

#[component]
pub fn HbaView(link_id: String, link_name: String) -> impl IntoView {
    let rules = RwSignal::new(None::<Vec<HbaRuleItem>>);
    let file = RwSignal::new(None::<HbaFile>);
    let error = RwSignal::new(None::<ApiError>);
    let editing = RwSignal::new(false);
    let draft = RwSignal::new(String::new());
    let preview = RwSignal::new(None::<(String, HbaPreview)>);
    let applied = RwSignal::new(None::<HbaApplied>);
    let busy = RwSignal::new(false);
    let link_id = StoredValue::new(link_id);
    let url = move |tail: &str| format!("/api/links/{}/hba{tail}", api::enc(&link_id.get_value()));

    let load = move || {
        error.set(None);
        spawn_local(async move {
            match api::get::<Items<HbaRuleItem>>(&url("")).await {
                Ok(list) => rules.set(Some(list.items)),
                Err(e) => {
                    rules.set(Some(Vec::new()));
                    error.set(Some(e));
                }
            }
            if let Ok(info) = api::get::<HbaFile>(&url("/file")).await {
                file.set(Some(info));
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
    let same_host = move || file.with(|f| f.as_ref().is_some_and(|f| f.mode == "same_host"));

    let start_edit = move |_| {
        draft.set(file.with_untracked(|f| f.as_ref().and_then(|f| f.content.clone()).unwrap_or_default()));
        preview.set(None);
        applied.set(None);
        error.set(None);
        editing.set(true);
    };
    let run_preview = move |_| {
        let content = draft.get_untracked();
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, HbaPreview>(&url("/preview"), &HbaContent { content: content.clone() }).await {
                Ok(out) => preview.set(Some((content, out))),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let run_apply = move |_| {
        let Some((content, _)) = preview.get_untracked() else { return };
        let base_sha256 = file.with_untracked(|f| f.as_ref().and_then(|f| f.sha256.clone()).unwrap_or_default());
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, HbaApplied>(&url("/apply"), &HbaApplyRequest { content, base_sha256 }).await {
                Ok(out) => {
                    applied.set(Some(out));
                    editing.set(false);
                    preview.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
            load();
        });
    };
    // 預覽只對產生它的草稿有效
    let current_preview =
        move || preview.with(|p| p.as_ref().and_then(|(content, out)| (*content == draft.get()).then(|| out.clone())));

    view! {
        <section class="object-view" data-tour="hba-view">
            <header class="object-head">
                <span class="kind-icon big">"HBA"</span>
                <div class="object-title">
                    <h1>"存取規則"</h1>
                    <p class="muted">{link_name} " · 依檔案順序列出，由上到下比對，第一條符合的規則生效"</p>
                </div>
                <Show when=move || same_host() && !editing.get()>
                    <button class="btn small primary" data-tour="hba-edit" on:click=start_edit>
                        "編輯規則檔"
                    </button>
                </Show>
                <button class="btn small" on:click=move |_| load()>
                    "重新整理"
                </button>
            </header>
            {move || {
                file.get()
                    .map(|f| {
                        let path = f.path.clone().unwrap_or_else(|| "（無權讀取位置）".into());
                        match f.reason.as_deref() {
                            None => {
                                view! {
                                    <p class="muted small">
                                        <span class="tag ok">"同機模式"</span>
                                        " 可直接修改 "
                                        <code class="mono">{path}</code>
                                    </p>
                                }
                                    .into_any()
                            }
                            Some(reason) => {
                                view! {
                                    <p class="muted small">
                                        <span class="tag plain">"僅 SQL 模式"</span>
                                        " "
                                        {reason_text(reason)}
                                        "；可用精靈產生規則行後手動貼上 "
                                        <code class="mono">{path}</code>
                                    </p>
                                }
                                    .into_any()
                            }
                        }
                    })
            }}
            <ErrorBox error=error />
            {move || {
                applied
                    .get()
                    .map(|out| match out.backup {
                        Some(backup) => {
                            view! {
                                <p class="notice ok">
                                    "✓ 已套用並重新載入，新連線驗證成功。原檔備份在 "
                                    <code class="mono">{backup}</code>
                                </p>
                            }
                                .into_any()
                        }
                        None => view! { <p class="notice info">"內容沒有變更，沒有寫入。"</p> }.into_any(),
                    })
            }}
            <Show when=move || editing.get()>
                <div class="hba-editor">
                    <textarea class="mono" spellcheck="false" rows="16" aria-label="規則檔內容" bind:value=draft></textarea>
                    <div class="actions">
                        <button class="btn" on:click=move |_| editing.set(false)>
                            "取消"
                        </button>
                        <button class="btn primary" disabled=move || busy.get() on:click=run_preview>
                            "預覽變更"
                        </button>
                    </div>
                    {move || {
                        current_preview()
                            .map(|out| {
                                let blocked = !out.errors.is_empty() || out.unchanged;
                                view! {
                                    <div class="wizard-preview">
                                        <h2>"變更內容"</h2>
                                        {out
                                            .errors
                                            .iter()
                                            .map(|e| {
                                                view! {
                                                    <p class="notice warn">
                                                        {format!("✕ 第 {} 行：{}", e.line, e.message)}
                                                    </p>
                                                }
                                            })
                                            .collect_view()}
                                        {out
                                            .shadowed
                                            .iter()
                                            .map(|s| {
                                                view! {
                                                    <p class="notice warn">
                                                        {format!("⚠ 第 {} 行會被第 {} 行遮蔽，不會生效", s.line, s.by_line)}
                                                    </p>
                                                }
                                            })
                                            .collect_view()}
                                        {out.unchanged.then(|| view! { <p class="notice info">"內容和目前的規則檔相同。"</p> })}
                                        <pre class="code diff">
                                            {out
                                                .diff
                                                .iter()
                                                .filter(|d| d.op != "same")
                                                .map(|d| {
                                                    let (mark, class) = if d.op == "add" { ("+ ", "diff-add") } else { ("- ", "diff-remove") };
                                                    view! { <span class=class>{mark} {d.text.clone()} "\n"</span> }
                                                })
                                                .collect_view()}
                                        </pre>
                                        <p class="muted small">
                                            "套用時先備份原檔，寫入後由伺服器檢查並重新載入，再開新連線驗證；任何一步失敗都會還原原本的規則。"
                                        </p>
                                        <div class="actions">
                                            <button class="btn primary" disabled=move || busy.get() || blocked on:click=run_apply>
                                                "確認並套用"
                                            </button>
                                        </div>
                                    </div>
                                }
                            })
                    }}
                </div>
            </Show>
            <p class="muted small">{summary}</p>
            <div class="object-body">
                {move || match rules.get() {
                    None => view! { <p class="muted">"載入中…"</p> }.into_any(),
                    Some(list) if list.is_empty() => view! { <span></span> }.into_any(),
                    Some(list) => view! { <RulesTable rules=list /> }.into_any(),
                }}
            </div>
        </section>
    }
}
