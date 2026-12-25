//! 背景程序頁：維護、匯入、匯出的狀態、輸出與終止

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, Items, JobDetail, JobInfo};

use crate::{
    api,
    guide::{PageGuide, JOBS},
    ui::{ErrorBox, local_time},
};

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "maintenance" => "維護",
        "import" => "匯入",
        "export" => "匯出",
        "backup" => "備份",
        "restore" => "還原",
        _ => "其他",
    }
}

fn status_view(status: &str) -> AnyView {
    let (class, text) = match status {
        "running" => ("tag", "執行中"),
        "succeeded" => ("tag ok", "完成"),
        "cancelled" => ("tag fail", "已終止"),
        _ => ("tag fail", "失敗"),
    };
    view! { <span class=class>{text}</span> }.into_any()
}

#[component]
pub fn JobsView() -> impl IntoView {
    let jobs = RwSignal::new(Vec::<JobInfo>::new());
    let selected = RwSignal::new(None::<String>);
    let detail = RwSignal::new(None::<JobDetail>);
    let error = RwSignal::new(None::<ApiError>);

    let refresh = move || {
        spawn_local(async move {
            match api::get::<Items<JobInfo>>("/api/jobs").await {
                Ok(list) => {
                    jobs.set(list.items);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            if let Some(id) = selected.try_get_untracked().flatten() {
                match api::get::<JobDetail>(&format!("/api/jobs/{}", api::enc(&id))).await {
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
                <h1>"背景程序"</h1>
            </header>
            <p class="muted" data-tour="jobs-intro">"維護、匯入匯出、備份還原會在這裡列出；點一列可看伺服器輸出。登出後清單清空。"</p>
            <PageGuide guide=&JOBS />
            <ErrorBox error=error />
            <div class="table-wrap" data-tour="jobs-list">
                <table class="data">
                    <thead>
                        <tr>
                            <th>"開始時間"</th>
                            <th>"種類"</th>
                            <th>"內容"</th>
                            <th>"連線 / 資料庫"</th>
                            <th>"狀態"</th>
                            <th></th>
                        </tr>
                    </thead>
                    <tbody>
                        <For each=move || jobs.get() key=|job| (job.id.clone(), job.status.clone()) let:job>
                            {
                                let id = job.id.clone();
                                let pick = id.clone();
                                let action_id = id.clone();
                                let running = job.status == "running";
                                view! {
                                    <tr
                                        class="clickable"
                                        class:selected=move || selected.get().as_deref() == Some(id.as_str())
                                        on:click=move |_| {
                                            selected.set(Some(pick.clone()));
                                            refresh();
                                        }
                                    >
                                        <td class="mono">{local_time(&job.started_at)}</td>
                                        <td>{kind_label(&job.kind)}</td>
                                        <td>{job.title.clone()}</td>
                                        <td>{format!("{} / {}", job.link_name, job.database)}</td>
                                        <td>{status_view(&job.status)}</td>
                                        <td>
                                            {if running {
                                                view! {
                                                    <button
                                                        class="btn danger small"
                                                        on:click=move |e| {
                                                            e.stop_propagation();
                                                            cancel(action_id.clone());
                                                        }
                                                    >
                                                        "終止"
                                                    </button>
                                                }
                                                    .into_any()
                                            } else {
                                                view! {
                                                    <button
                                                        class="btn small"
                                                        on:click=move |e| {
                                                            e.stop_propagation();
                                                            remove(action_id.clone());
                                                        }
                                                    >
                                                        "清除"
                                                    </button>
                                                }
                                                    .into_any()
                                            }}
                                        </td>
                                    </tr>
                                }
                            }
                        </For>
                    </tbody>
                </table>
                <Show when=move || jobs.with(Vec::is_empty)>
                    <p class="empty">"目前沒有背景程序。"</p>
                </Show>
            </div>
            {move || {
                detail
                    .get()
                    .map(|found| {
                        let text = found.output.join("\n");
                        view! {
                            <h3>{format!("輸出：{}", found.job.title)}</h3>
                            {found.job.error.clone().map(|e| view! { <p class="notice fail">{e}</p> })}
                            <pre class="code job-output">{text}</pre>
                        }
                    })
            }}
        </section>
    }
}
