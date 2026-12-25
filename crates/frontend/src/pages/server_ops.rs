//! 伺服器頁的操作分頁：重載、還原點、重播、變更連線角色密碼

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty};
use serde::{Deserialize, Serialize};

use crate::{api, icons::Icon, ui::ErrorBox};

#[derive(Deserialize, Clone)]
struct ServerStatus {
    in_recovery: bool,
    replay_paused: Option<bool>,
    wal_level: String,
    user: String,
    is_superuser: bool,
    version: String,
}

#[derive(Deserialize)]
struct Done {}

#[derive(Deserialize)]
struct RestorePoint {
    lsn: String,
}

#[derive(Deserialize)]
struct PasswordChanged {
    saved: bool,
}

#[derive(Serialize)]
struct NameBody {
    name: String,
}

#[derive(Serialize)]
struct ReplayBody {
    paused: bool,
}

#[derive(Serialize)]
struct PasswordBody {
    password: String,
}

fn local(code: &str, message: &str) -> ApiError {
    ApiError { code: code.into(), message: message.into(), ..ApiError::default() }
}

#[component]
pub fn ServerOpsPanel(link_id: String, on_closed: Callback<()>) -> impl IntoView {
    let base = StoredValue::new(format!("/api/links/{}/server", api::enc(&link_id)));
    let status = RwSignal::new(None::<ServerStatus>);
    let error = RwSignal::new(None::<ApiError>);
    let notice = RwSignal::new(None::<String>);
    let point = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let again = RwSignal::new(String::new());

    let load = move || {
        spawn_local(async move {
            let Some(base) = base.try_get_value() else { return };
            match api::get::<ServerStatus>(&format!("{base}/status")).await {
                Ok(found) => status.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    load();

    let reset = move || {
        error.set(None);
        notice.set(None);
    };
    let do_reload = move |_| {
        reset();
        spawn_local(async move {
            match api::post::<_, Done>(&format!("{}/reload", base.get_value()), &Empty {}).await {
                Ok(_) => notice.set(Some(t("✓ 已送出重載，重載即生效的參數已套用").into())),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let do_point = move |_| {
        reset();
        let body = NameBody { name: point.get_untracked() };
        spawn_local(async move {
            match api::post::<_, RestorePoint>(&format!("{}/restore-point", base.get_value()), &body).await {
                Ok(found) => notice.set(Some(tf("✓ 已建立還原點，位置 {0}", &[&found.lsn]))),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let do_replay = move |paused: bool| {
        reset();
        spawn_local(async move {
            match api::post::<_, Done>(&format!("{}/replay", base.get_value()), &ReplayBody { paused }).await {
                Ok(_) => {
                    notice.set(Some(if paused { t("✓ 已暫停重播").into() } else { t("✓ 已恢復重播").into() }));
                    load();
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let do_password = move |_| {
        reset();
        let first = password.get_untracked();
        if first.is_empty() || first != again.get_untracked() {
            return error.set(Some(local("mismatch", t("兩次輸入的新密碼不一致或空白"))));
        }
        spawn_local(async move {
            match api::post::<_, PasswordChanged>(&format!("{}/password", base.get_value()), &PasswordBody { password: first }).await {
                Ok(result) => {
                    password.set(String::new());
                    again.set(String::new());
                    notice.set(Some(if result.saved {
                        t("✓ 已變更密碼並更新儲存的連線設定；這條連線已關閉，請回工作區重新開啟").into()
                    } else {
                        t("✓ 已變更密碼；這條連線已關閉，下次開啟請輸入新密碼").into()
                    }));
                    let _ = on_closed.try_run(());
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    view! {
        <div class="server-ops" data-tour="srv-ops-panel">
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}
            {move || {
                status.get().map(|s| {
                    view! {
                        <p class="muted small" data-tour="srv-ops-status">{s.version.clone()}</p>
                        <p class="muted small">
                            {tf("角色 {0}{1} · wal_level {2} · {3}", &[&s.user, &(if s.is_superuser { t("（superuser）") } else { "" }), &s.wal_level, &(if s.in_recovery { t("備援伺服器（復原模式）") } else { t("主伺服器") })])}
                        </p>
                    }
                })
            }}

            <div class="card-grid">
            <div class="panel" data-tour="srv-ops-reload">
                <h2 class="with-icon"><Icon name="refresh" />{t("重載設定")}</h2>
                <p class="muted small">{t("讓伺服器重新讀取設定檔與存取規則；需要重啟的參數不會因此生效。")}</p>
                <div class="actions"><button class="btn primary" on:click=do_reload>{t("重載")}</button></div>
            </div>

            <div class="panel" data-tour="srv-ops-point">
                <h2 class="with-icon"><Icon name="clock" />{t("建立還原點")}</h2>
                <p class="muted small">{t("在 WAL 留下有名字的位置，時間點還原時可以指定還原到這裡。")}</p>
                <label class="field">
                    <span>{t("名稱")}</span>
                    <input class="mono" prop:value=move || point.get() on:input=move |e| point.set(event_target_value(&e)) />
                </label>
                <div class="actions"><button class="btn primary" on:click=do_point>{t("建立")}</button></div>
            </div>

            {move || {
                status.get().filter(|s| s.in_recovery).map(|s| {
                    let paused = s.replay_paused.unwrap_or(false);
                    view! {
                        <div class="panel" data-tour="srv-ops-replay">
                            <h2 class="with-icon"><Icon name="play" />{t("WAL 重播")}</h2>
                            <p class="muted small">{if paused { t("目前已暫停") } else { t("目前正在重播") }}</p>
                            <div class="actions">
                                <button class="btn" on:click=move |_| do_replay(true)>{t("暫停重播")}</button>
                                <button class="btn primary" on:click=move |_| do_replay(false)>{t("恢復重播")}</button>
                            </div>
                        </div>
                    }
                })
            }}

            <div class="panel danger-zone" data-tour="srv-ops-password">
                <h2 class="with-icon"><Icon name="key" />{t("變更這條連線的登入密碼")}</h2>
                <p class="muted small">{t("變更目前登入角色在伺服器上的密碼；成功後這條連線會關閉。")}</p>
                <label class="field">
                    <span>{t("新密碼")}</span>
                    <input type="password" autocomplete="new-password" prop:value=move || password.get() on:input=move |e| password.set(event_target_value(&e)) />
                </label>
                <label class="field">
                    <span>{t("再輸入一次")}</span>
                    <input type="password" autocomplete="new-password" prop:value=move || again.get() on:input=move |e| again.set(event_target_value(&e)) />
                </label>
                <div class="actions"><button class="btn danger" on:click=do_password>{t("變更密碼")}</button></div>
            </div>
            </div>
        </div>
    }
}
