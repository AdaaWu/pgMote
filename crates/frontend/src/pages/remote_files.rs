//! 伺服器頁的「遠端設定檔」分頁：經 SSH 修改遠端的存取規則檔與參數檔

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, HbaContent, HbaPreview};
use serde::{Deserialize, Serialize};

use crate::{api, workspace::ssh_section::SshErrorBox};

#[derive(Deserialize, Clone)]
struct RemoteFile {
    path: String,
    content: String,
    size: u64,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Serialize)]
struct ApplyBody {
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_sha256: Option<String>,
}

#[derive(Deserialize, Clone)]
struct Applied {
    backup: String,
    #[serde(default)]
    reloaded: bool,
}

#[component]
pub fn RemoteFilesPanel(link_id: String, temporary: bool) -> impl IntoView {
    let link_id = StoredValue::new(link_id);
    let kind = RwSignal::new("hba".to_owned());
    let file = RwSignal::new(None::<RemoteFile>);
    let draft = RwSignal::new(String::new());
    let preview = RwSignal::new(None::<(String, HbaPreview)>);
    let confirming = RwSignal::new(false);
    let applied = RwSignal::new(None::<Applied>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let url = move |tail: &str| {
        format!("/api/links/{}/remote/{}{tail}", api::enc(&link_id.get_value()), kind.get_untracked())
    };
    let reset = move || {
        file.set(None);
        preview.set(None);
        confirming.set(false);
        applied.set(None);
        error.set(None);
    };
    // 主機金鑰改變時不允許套用
    let host_changed = move || error.with(|e| e.as_ref().is_some_and(|e| e.code == "ssh_host_changed"));

    let load = move |_| {
        reset();
        busy.set(true);
        let target = url("");
        spawn_local(async move {
            match api::get::<RemoteFile>(&target).await {
                Ok(found) => {
                    draft.set(found.content.clone());
                    file.set(Some(found));
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let run_preview = move |_| {
        error.set(None);
        confirming.set(false);
        applied.set(None);
        busy.set(true);
        let content = draft.get_untracked();
        let target = url("/preview");
        spawn_local(async move {
            match api::post::<_, HbaPreview>(&target, &HbaContent { content: content.clone() }).await {
                Ok(out) => preview.set(Some((content, out))),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let run_apply = move |_| {
        let Some((content, _)) = preview.get_untracked() else { return };
        let base_sha256 = file.with_untracked(|f| f.as_ref().and_then(|f| f.sha256.clone()));
        error.set(None);
        busy.set(true);
        let target = url("/apply");
        spawn_local(async move {
            match api::post::<_, Applied>(&target, &ApplyBody { content, base_sha256 }).await {
                Ok(out) => {
                    applied.set(Some(out));
                    preview.set(None);
                    confirming.set(false);
                    file.set(None);
                }
                Err(e) => {
                    confirming.set(false);
                    error.set(Some(e));
                }
            }
            busy.set(false);
        });
    };
    // 預覽只對產生它的草稿有效
    let current_preview =
        move || preview.with(|p| p.as_ref().and_then(|(content, out)| (*content == draft.get()).then(|| out.clone())));

    if temporary {
        return view! {
            <div class="remote-files" data-tour="srv-rf-panel">
                <p class="notice warn">
                    {t("臨時連線不會儲存，沒有 SSH 設定可用。請先把這條連線儲存起來，再到連線設定的 SSH 區塊填寫主機與帳號。")}
                </p>
            </div>
        }
        .into_any();
    }

    view! {
        <div class="remote-files" data-tour="srv-rf-panel">
            <p class="muted small">
                {t("透過 SSH 讀寫遠端主機上的檔案；路徑由資料庫回報，無法自行指定。套用時先備份，由資料庫檢查後重載，失敗會還原。")}
            </p>
            <div class="actions left" data-tour="srv-rf-pick">
                <label class="field">
                    <span>{t("檔案")}</span>
                    <select prop:value=move || kind.get() on:change=move |e| {
                        kind.set(event_target_value(&e));
                        reset();
                    }>
                        <option value="hba">{t("存取規則檔（pg_hba.conf）")}</option>
                        <option value="conf">{t("參數檔（postgresql.conf）")}</option>
                    </select>
                </label>
                <button class="btn primary" disabled=move || busy.get() on:click=load>{t("讀取")}</button>
            </div>
            <SshErrorBox error=error />
            {move || {
                applied
                    .get()
                    .map(|out| {
                        view! {
                            <p class="notice ok">
                                {if out.reloaded { t("✓ 已套用並重載，新連線驗證成功。") } else { t("✓ 已套用。") }}
                                {t(" 原檔備份在 ")}
                                <code class="mono">{out.backup}</code>
                            </p>
                        }
                    })
            }}
            {move || {
                file.get()
                    .map(|f| {
                        view! {
                            <p class="muted small">
                                <code class="mono">{f.path.clone()}</code>
                                {tf(" · {0} 位元組", &[&f.size])}
                            </p>
                            <div class="hba-editor" data-tour="srv-rf-editor">
                                <textarea class="mono" spellcheck="false" rows="16" aria-label=t("遠端設定檔內容") bind:value=draft></textarea>
                                <div class="actions">
                                    <button class="btn primary" disabled=move || busy.get() on:click=run_preview>{t("預覽差異")}</button>
                                </div>
                                {move || {
                                    current_preview()
                                        .map(|out| {
                                            let blocked = !out.errors.is_empty() || out.unchanged || host_changed();
                                            view! {
                                                <div class="wizard-preview">
                                                    <h2>{t("變更內容")}</h2>
                                                    {out
                                                        .errors
                                                        .iter()
                                                        .map(|e| view! { <p class="notice warn">{tf("✕ 第 {0} 行：{1}", &[&e.line, &e.message])}</p> })
                                                        .collect_view()}
                                                    {out
                                                        .shadowed
                                                        .iter()
                                                        .map(|s| {
                                                            view! {
                                                                <p class="notice warn">
                                                                    {tf("⚠ 第 {0} 行會被第 {1} 行遮蔽，不會生效", &[&s.line, &s.by_line])}
                                                                </p>
                                                            }
                                                        })
                                                        .collect_view()}
                                                    {out.unchanged.then(|| view! { <p class="notice info">{t("內容和遠端檔案相同。")}</p> })}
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
                                                    <Show
                                                        when=move || confirming.get()
                                                        fallback=move || {
                                                            view! {
                                                                <div class="actions">
                                                                    <button class="btn primary" disabled=move || busy.get() || blocked on:click=move |_| confirming.set(true)>
                                                                        {t("套用")}
                                                                    </button>
                                                                </div>
                                                            }
                                                        }
                                                    >
                                                        <p class="notice warn">{t("這會直接覆寫遠端主機上的檔案並重載設定。確定要套用嗎？")}</p>
                                                        <div class="actions">
                                                            <button class="btn" on:click=move |_| confirming.set(false)>{t("取消")}</button>
                                                            <button class="btn danger" disabled=move || busy.get() || blocked on:click=run_apply>
                                                                {t("確認覆寫遠端檔案")}
                                                            </button>
                                                        </div>
                                                    </Show>
                                                </div>
                                            }
                                        })
                                }}
                            </div>
                        }
                    })
            }}
        </div>
    }
    .into_any()
}
