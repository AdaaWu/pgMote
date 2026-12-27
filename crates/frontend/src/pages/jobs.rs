//! 背景程序頁：維護、匯入、匯出的狀態、輸出與終止

use crate::i18n::{t, tf, server_text};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, Items, JobDetail, JobInfo};

use crate::{
    api,
    guide::{PageGuide, JOBS},
    icons::Icon,
    ui::{ErrorBox, local_time},
};

fn kind_view(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "maintenance" => ("settings", t("維護")),
        "import" => ("upload", t("匯入")),
        "export" => ("download", t("匯出")),
        "backup" => ("backup", t("備份")),
        "restore" => ("refresh", t("還原")),
        "cloud" => ("cloud", t("雲端")),
        _ => ("jobs", t("其他")),
    }
}

fn status_view(status: &str) -> impl IntoView + use<> {
    let (class, text) = match status {
        "running" => ("tag info", t("執行中")),
        "succeeded" => ("tag ok", t("完成")),
        "cancelled" => ("tag plain", t("已終止")),
        _ => ("tag fail", t("失敗")),
    };
    view! { <span class=class>{text}</span> }
}

/// 花了多久
fn duration(job: &JobInfo) -> Option<String> {
    let end = job.finished_at.as_deref()?;
    let secs = ((js_sys::Date::parse(end) - js_sys::Date::parse(&job.started_at)) / 1000.0).max(0.0);
    Some(if secs < 60.0 { tf("花了 {0} 秒", &[&format!("{secs:.1}")]) } else { tf("花了 {0} 分 {1} 秒", &[&((secs / 60.0) as i64), &((secs % 60.0) as i64)]) })
}

#[component]
pub fn JobsView() -> impl IntoView {
    let jobs = RwSignal::new(Vec::<JobInfo>::new());
    let selected = RwSignal::new(None::<String>);
    let detail = RwSignal::new(None::<JobDetail>);
    let error = RwSignal::new(None::<ApiError>);

    let refresh = move || {
        spawn_local(async move {
            match api::poll::<Items<JobInfo>>("/api/jobs").await {
                Ok(list) => {
                    jobs.set(list.items);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            if let Some(id) = selected.try_get_untracked().flatten() {
                match api::poll::<JobDetail>(&format!("/api/jobs/{}", api::enc(&id))).await {
                    Ok(found) => detail.set(Some(found)),
                    Err(_) => {
                        selected.set(None);
                        detail.set(None);
                    }
                }
            }
        });
    };
    refresh();
    // 開著這頁時每 2 秒更新一次
    let timer = set_interval_with_handle(refresh, std::time::Duration::from_secs(2)).ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });

    let cancel = move |id: String| {
        spawn_local(async move {
            if let Err(e) = api::post::<_, JobInfo>(&format!("/api/jobs/{}/cancel", api::enc(&id)), &Empty {}).await {
                error.set(Some(e));
            }
            refresh();
        });
    };
    let remove = move |id: String| {
        spawn_local(async move {
            match api::delete::<Empty>(&format!("/api/jobs/{}", api::enc(&id))).await {
                Ok(_) => {
                    if selected.try_get_untracked().flatten().as_deref() == Some(id.as_str()) {
                        selected.set(None);
                        detail.set(None);
                    }
                }
                Err(e) => error.set(Some(e)),
            }
            refresh();
        });
    };

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("背景程序")}</h1><PageGuide guide=&JOBS /></div>
            </header>
            <p class="muted" data-tour="jobs-intro">{t("維護、匯入匯出、備份還原與雲端部署會在這裡列出；點一筆可看伺服器輸出。登出後清單清空。")}</p>
            <ErrorBox error=error />
            <div class="job-list" data-tour="jobs-list">
                <For each=move || jobs.get() key=|job| (job.id.clone(), job.status.clone()) let:job>
                    {
                        let (id, open_id, action_id) = (job.id.clone(), job.id.clone(), job.id.clone());
                        let running = job.status == "running";
                        let (icon, kind) = kind_view(&job.kind);
                        // 雲端部署還沒有連線
                        let place = if job.link_name.is_empty() { String::new() } else { format!("{} / {}　", job.link_name, job.database) };
                        let opened = move || selected.get().as_deref() == Some(open_id.as_str());
                        let (is_open, class_open) = (opened.clone(), opened.clone());
                        view! {
                            <article class=format!("job {}", job.status) class:open=class_open>
                                <button
                                    class="job-main"
                                    aria-expanded=move || is_open().to_string()
                                    on:click=move |_| {
                                        let same = selected.get_untracked().as_deref() == Some(id.as_str());
                                        detail.set(None);
                                        selected.set((!same).then(|| id.clone()));
                                        refresh();
                                    }
                                >
                                    <span class="object-icon"><Icon name=icon /></span>
                                    <span class="job-text">
                                        <strong>{server_text(&job.title)}</strong>
                                        <span class="muted">
                                            {format!("{kind}　{place}{}　{}", local_time(&job.started_at), duration(&job).unwrap_or_default())}
                                        </span>
                                    </span>
                                    {status_view(&job.status)}
                                </button>
                                {if running {
                                    view! {
                                        <button class="btn danger small" on:click=move |_| cancel(action_id.clone())>{t("終止")}</button>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <button class="icon-btn" title=t("從清單清除") aria-label=t("從清單清除") on:click=move |_| remove(action_id.clone())>
                                            <Icon name="trash" />
                                        </button>
                                    }
                                        .into_any()
                                }}
                                {running.then(|| view! { <span class="job-progress"></span> })}
                                <Show when=opened>
                                    {move || {
                                        detail
                                            .get()
                                            .map(|found| {
                                                let mut output = found.output;
                                                // 最後一行是 pgMote 寫的結果，其餘是資料庫輸出；雲端部署整份都是
                                                let from = if found.job.kind == "cloud" { 0 } else { output.len().saturating_sub(1) };
                                                for line in &mut output[from..] {
                                                    *line = server_text(line);
                                                }
                                                view! {
                                                    <div class="job-detail">
                                                        {found.job.error.as_deref().map(|e| view! { <p class="notice fail">{server_text(e)}</p> })}
                                                        <pre class="code job-output">{output.join("\n")}</pre>
                                                    </div>
                                                }
                                            })
                                    }}
                                </Show>
                            </article>
                        }
                    }
                </For>
                <Show when=move || jobs.with(Vec::is_empty)>
                    <p class="panel empty">{t("目前沒有背景程序。備份、還原、匯入匯出與維護開始後會出現在這裡。")}</p>
                </Show>
            </div>
        </section>
    }
}
