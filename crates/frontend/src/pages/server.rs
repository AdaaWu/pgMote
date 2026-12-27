//! 伺服器頁：即時監控、參數管理、伺服器層操作

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Items, LinkInfo, Permission, PgdStatus, SettingChange, SettingItem, SettingsApplied, SettingsPlan, SettingsRequest};

use crate::{
    ai::ReportPanel,
    api,
    ctx::can,
    guide::{PageGuide, SERVER},
    pages::{
        dbms_scheduler::DbmsSchedulerPanel, monitor::MonitorPanel, pgd::PgdPanel, remote_files::RemoteFilesPanel, replication::ReplicationPanel,
        scheduler::SchedulerPanel,
        server_ops::ServerOpsPanel,
    },
    ui::{ErrorBox, NeedLink, focused},
    workspace::Ws,
};

fn apply_label(apply: &str) -> (&'static str, &'static str) {
    match apply {
        "restart" => ("tag fail", t("需重啟")),
        "readonly" => ("tag", t("唯讀")),
        _ => ("tag ok", t("重載生效")),
    }
}

/// 選連線；回傳目前選到的 link id
fn link_picker(links: RwSignal<Vec<LinkInfo>>, link: RwSignal<String>) -> impl IntoView {
    view! {
        <label class="field">
            <span>{t("連線")}</span>
            <select prop:value=move || link.get() on:change=move |e| link.set(event_target_value(&e))>
                {move || links.get().into_iter().map(|l| view! { <option value=l.id.clone() selected=link.get_untracked() == l.id>{l.name.clone()}</option> }).collect_view()}
            </select>
        </label>
    }
}

#[component]
pub fn ServerView() -> impl IntoView {
    let links = RwSignal::new(Vec::<LinkInfo>::new());
    let link = RwSignal::new(String::new());
    let loaded = RwSignal::new(false);
    let ws = expect_context::<Ws>();
    let tab = RwSignal::new(0u8);
    let load_links = move || {
        spawn_local(async move {
            if let Ok(list) = api::get::<Items<LinkInfo>>("/api/links").await {
                let Some(current) = link.try_get_untracked() else { return };
                if !list.items.iter().any(|l| l.id == current) {
                    link.set(ws.preferred_link(&list.items));
                }
                links.set(list.items);
            }
            loaded.set(true);
        });
    };
    load_links();
    let epas = Memo::new(move |_| links.with(|list| list.iter().any(|l| l.id == link.get() && l.epas)));
    let pgd = RwSignal::new(false);
    // 換連線後，專屬分頁不適用就回到監控
    Effect::new(move |_| {
        let id = link.get();
        pgd.set(false);
        if tab.get_untracked() == 6 || (tab.get_untracked() == 5 && !epas.get_untracked()) {
            tab.set(0);
        }
        if id.is_empty() {
            return;
        }
        spawn_local(async move {
            let found = api::get::<PgdStatus>(&format!("/api/links/{}/pgd/status", api::enc(&id))).await;
            if link.try_get_untracked() == Some(id) {
                pgd.set(found.is_ok_and(|status| status.installed));
            }
        });
    });
    // 變更密碼後這條 link 會被關閉，重新讀連線清單
    let on_closed = Callback::new(move |_: ()| load_links());

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("伺服器")}</h1><PageGuide guide=&SERVER /></div>
                <div class="head-pick" data-tour="server-link">{link_picker(links, link)}</div>
            </header>
            <Show when=move || loaded.get() && links.with(Vec::is_empty)>
                <NeedLink />
            </Show>
            <nav class="subtabs" data-tour="server-tabs">
                <button class="nav-btn" data-tour-tab="monitor" class:active=move || tab.get() == 0 on:click=move |_| tab.set(0)>{t("監控")}</button>
                <button class="nav-btn" data-tour-tab="replication" class:active=move || tab.get() == 4 on:click=move |_| tab.set(4)>{t("複寫")}</button>
                <button class="nav-btn" data-tour-tab="settings" class:active=move || tab.get() == 1 on:click=move |_| tab.set(1)>{t("參數")}</button>
                <Show when=|| can(Permission::ServerOps)>
                    <button class="nav-btn" data-tour-tab="ops" class:active=move || tab.get() == 2 on:click=move |_| tab.set(2)>{t("操作")}</button>
                </Show>
                <Show when=|| can(Permission::HbaApply)>
                    <button class="nav-btn" data-tour-tab="remote" class:active=move || tab.get() == 3 on:click=move |_| tab.set(3)>{t("遠端設定檔")}</button>
                </Show>
                <Show when=|| can(Permission::Ai)>
                    <button class="nav-btn" data-tour-tab="ai" class:active=move || tab.get() == 7 on:click=move |_| tab.set(7)>{t("AI 報告")}</button>
                </Show>
                <button class="nav-btn" data-tour-tab="scheduler" class:active=move || tab.get() == 8 on:click=move |_| tab.set(8)>{t("排程工作")}</button>
                <Show when=move || epas.get()>
                    <button class="nav-btn" data-tour-tab="dbms" class:active=move || tab.get() == 5 on:click=move |_| tab.set(5)>{t("EDB 排程器")}</button>
                </Show>
                <Show when=move || pgd.get()>
                    <button class="nav-btn" data-tour-tab="pgd" class:active=move || tab.get() == 6 on:click=move |_| tab.set(6)>"PGD"</button>
                </Show>
            </nav>
            {move || {
                let id = link.get();
                if id.is_empty() {
                    return None;
                }
                Some(match tab.get() {
                    0 => view! { <MonitorPanel link_id=id /> }.into_any(),
                    1 => view! { <SettingsPanel link_id=id /> }.into_any(),
                    4 => view! { <ReplicationPanel link_id=id /> }.into_any(),
                    5 => view! { <DbmsSchedulerPanel link_id=id /> }.into_any(),
                    6 => view! { <PgdPanel link_id=id /> }.into_any(),
                    7 => view! { <ReportPanel link_id=id /> }.into_any(),
                    8 => view! { <SchedulerPanel link_id=id /> }.into_any(),
                    3 if links.with(|list| list.iter().any(|l| l.id == id && l.shared)) => {
                        view! { <p class="notice info">{t("這條連線由別人共用，遠端設定檔只有擁有者能編輯。")}</p> }.into_any()
                    }
                    3 => {
                        let temporary = links.with(|list| list.iter().find(|l| l.id == id).is_some_and(|l| l.connection_id.is_none()));
                        view! { <RemoteFilesPanel link_id=id temporary=temporary /> }.into_any()
                    }
                    _ => view! { <ServerOpsPanel link_id=id on_closed=on_closed /> }.into_any(),
                })
            }}
        </section>
    }
}

#[component]
fn SettingsPanel(link_id: String) -> impl IntoView {
    let base = StoredValue::new(format!("/api/links/{}/settings", api::enc(&link_id)));
    let items = RwSignal::new(Vec::<SettingItem>::new());
    let search = RwSignal::new(String::new());
    let only_changed = RwSignal::new(false);
    let editing = RwSignal::new(None::<SettingItem>);
    let value = RwSignal::new(String::new());
    let pending = RwSignal::new(Vec::<SettingChange>::new());
    let plan = RwSignal::new(None::<SettingsPlan>);
    let error = RwSignal::new(None::<ApiError>);
    let notice = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let load = move || {
        spawn_local(async move {
            let Some(url) = base.try_get_value() else { return };
            match api::get::<Items<SettingItem>>(&url).await {
                Ok(list) => items.set(list.items),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    load();

    let filtered = move || {
        let needle = search.get().to_lowercase();
        let changed = only_changed.get();
        items
            .get()
            .into_iter()
            .filter(|i| {
                (needle.is_empty()
                    || i.name.to_lowercase().contains(&needle)
                    || i.category.to_lowercase().contains(&needle)
                    || i.description.to_lowercase().contains(&needle))
                    && (!changed || i.file_value.is_some() || i.pending_restart || (i.source != "default" && i.source != "override"))
            })
            .collect::<Vec<_>>()
    };

    // 變更清單一動就重新預覽；只採用最後一次的結果
    let ticket = StoredValue::new(0u32);
    let preview = move || {
        plan.set(None);
        error.set(None);
        notice.set(None);
        let serial = ticket.get_value() + 1;
        ticket.set_value(serial);
        let request = SettingsRequest { changes: pending.get_untracked() };
        if request.changes.is_empty() {
            return;
        }
        spawn_local(async move {
            let found = api::post::<_, SettingsPlan>(&format!("{}/preview", base.get_value()), &request).await;
            if ticket.try_get_value() != Some(serial) {
                return;
            }
            match found {
                Ok(found) => plan.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let queue = move |change: SettingChange| {
        pending.update(|list| {
            list.retain(|c| c.name != change.name);
            list.push(change);
        });
        editing.set(None);
        preview();
    };
    let do_apply = move |_| {
        error.set(None);
        let request = SettingsRequest { changes: pending.get_untracked() };
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, SettingsApplied>(&format!("{}/apply", base.get_value()), &request).await {
                Ok(applied) => {
                    let text = if applied.restart_required.is_empty() {
                        t("✓ 已套用並重載設定").to_owned()
                    } else {
                        tf("✓ 已寫入；{0} 要重啟伺服器才會生效", &[&applied.restart_required.join(t("、"))])
                    };
                    notice.set(Some(text));
                    pending.set(Vec::new());
                    plan.set(None);
                    load();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="settings-panel" data-tour="srv-set-panel">
            <div class="actions left" data-tour="srv-set-search">
                <input
                    class="search-wide"
                    node_ref=focused()
                    placeholder=t("搜尋名稱、分類或說明")
                    prop:value=move || search.get()
                    on:input=move |e| search.set(event_target_value(&e))
                />
                <label class="check">
                    <input type="checkbox" prop:checked=move || only_changed.get() on:change=move |e| only_changed.set(event_target_checked(&e)) />
                    {t("只看改過的")}
                </label>
                <span class="muted small">{move || tf("{0} 個參數", &[&filtered().len()])}</span>
            </div>
            <ErrorBox error=error />
            {move || notice.get().map(|text| view! { <p class="notice ok">{text}</p> })}

            <Show when=move || !pending.with(Vec::is_empty)>
                <div class="op-form">
                    <h3>{t("待套用的變更")}</h3>
                    <ul class="plain">
                        {move || {
                            pending
                                .get()
                                .into_iter()
                                .map(|c| {
                                    let name = c.name.clone();
                                    view! {
                                        <li class="mono">
                                            {format!("{} → {}", c.name, c.value.clone().unwrap_or_else(|| t("恢復預設").into()))}
                                            " "
                                            <button class="btn small" on:click=move |_| {
                                                pending.update(|list| list.retain(|x| x.name != name));
                                                preview();
                                            }>{t("移除")}</button>
                                        </li>
                                    }
                                })
                                .collect_view()
                        }}
                    </ul>
                    {move || {
                        plan.get().map(|found| {
                            view! {
                                <pre class="code">{found.statements.join("\n")}</pre>
                                {(!found.restart_required.is_empty())
                                    .then(|| view! { <p class="notice fail">{tf("需要重啟伺服器才會生效：{0}", &[&found.restart_required.join(t("、"))])}</p> })}
                                <div class="actions">
                                    <button class="btn primary" disabled=move || busy.get() on:click=do_apply>{t("確認並套用")}</button>
                                </div>
                            }
                        })
                    }}
                </div>
            </Show>

            {move || {
                editing.get().map(|item| {
                    let name = item.name.clone();
                    let reset_name = item.name.clone();
                    let input = match item.vartype.as_str() {
                        "bool" => view! {
                            <select node_ref=focused() prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                                <option value="on">"on"</option>
                                <option value="off">"off"</option>
                            </select>
                        }
                        .into_any(),
                        "enum" => {
                            let options = item.enumvals.clone();
                            view! {
                                <select node_ref=focused() prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                                    {options.into_iter().map(|v| view! { <option value=v.clone()>{v.clone()}</option> }).collect_view()}
                                </select>
                            }
                            .into_any()
                        }
                        _ => view! {
                            <input node_ref=focused() class="mono" prop:value=move || value.get() on:input=move |e| value.set(event_target_value(&e)) />
                        }
                        .into_any(),
                    };
                    let range = match (&item.min, &item.max) {
                        (Some(min), Some(max)) => tf("範圍 {0} 到 {1}{2}", &[&min, &max, &item.unit.as_deref().map(|u| tf("（單位 {0}）", &[&u])).unwrap_or_default()]),
                        _ => String::new(),
                    };
                    view! {
                        <form
                            class="op-form"
                            on:submit=move |ev| {
                                ev.prevent_default();
                                queue(SettingChange { name: name.clone(), value: Some(value.get_untracked()) });
                            }
                        >
                            <h3 class="mono">{item.name.clone()}</h3>
                            <p class="muted small">{item.description.clone()}</p>
                            <p class="muted small">{tf("目前 {0} · 預設 {1}{2} · 來源 {3} {4}", &[&item.setting, &item.boot_value.clone().unwrap_or_default(), &item.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default(), &item.source, &range])}</p>
                            <label class="field">
                                <span>{t("新值")}</span>
                                {input}
                            </label>
                            <div class="actions">
                                <button type="button" class="btn" on:click=move |_| editing.set(None)>{t("取消")}</button>
                                <button type="button" class="btn" on:click=move |_| queue(SettingChange { name: reset_name.clone(), value: None })>{t("恢復預設")}</button>
                                <button type="submit" class="btn primary">{t("加入變更")}</button>
                            </div>
                        </form>
                    }
                })
            }}

            <div class="table-wrap" data-tour="srv-set-table">
                <table class="data">
                    <thead>
                        <tr>
                            <th>{t("名稱")}</th>
                            <th>{t("目前值")}</th>
                            <th data-tour="srv-set-apply">{t("生效方式")}</th>
                            <th>{t("來源")}</th>
                            <th>{t("自動設定檔")}</th>
                            <th>{t("分類")}</th>
                        </tr>
                    </thead>
                    <tbody>
                        <For each=filtered key=|i| (i.name.clone(), i.setting.clone(), i.file_value.clone(), i.pending_restart) let:item>
                            {
                                let (class, label) = apply_label(&item.apply);
                                let readonly = item.apply == "readonly" || !can(Permission::ServerOps);
                                let pick = item.clone();
                                view! {
                                    <tr
                                        class:clickable=!readonly
                                        title=item.description.clone()
                                        on:click=move |_| {
                                            if !readonly {
                                                value.set(pick.setting.clone());
                                                editing.set(Some(pick.clone()));
                                            }
                                        }
                                    >
                                        <td class="mono">{item.name.clone()}</td>
                                        <td class="mono">
                                            {item.setting.clone()}
                                            {item.pending_restart.then(|| view! { " " <span class="tag fail">{t("待重啟")}</span> })}
                                        </td>
                                        <td><span class=class>{label}</span></td>
                                        <td>{item.source.clone()}</td>
                                        <td class="mono">{item.file_value.clone().unwrap_or_default()}</td>
                                        <td class="muted small">{item.category.clone()}</td>
                                    </tr>
                                }
                            }
                        </For>
                    </tbody>
                </table>
            </div>
        </div>
    }
}
