//! 指令面板：用鍵盤找指令、分頁與資料庫物件

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{LinkInfo, Permission, SearchResult};

use super::{ObjectRef, Ws, object_view::kind_label};
use crate::{api, ctx::{can, navigate}, icons::{Icon, KindIcon}, pages::shell::pages, prefs::Prefs};

/// 選到之後要做的事
#[derive(Clone)]
enum Action {
    NewSql,
    CloseTab,
    Switch(u32),
    Hba(LinkInfo),
    Wizard(LinkInfo),
    Object(ObjectRef),
    Theme(&'static str),
    Settings,
    Page(&'static str),
}

#[derive(Clone)]
struct Item {
    icon: String,
    label: String,
    hint: String,
    action: Action,
}

fn command(icon: impl Into<String>, label: impl Into<String>, hint: impl Into<String>, action: Action) -> Item {
    Item { icon: icon.into(), label: label.into(), hint: hint.into(), action }
}

/// 搜尋範圍：目前分頁所在的資料庫，其次是側欄最近展開的資料庫，最後是第一條連線的預設資料庫
fn search_scope(ws: Ws) -> Option<(LinkInfo, String)> {
    let active = ws.active.get_untracked();
    let here = ws
        .tabs
        .with_untracked(|tabs| {
            tabs.iter().find(|tab| Some(tab.id) == active).map(|tab| {
                let (link, db) = tab.kind.location();
                (link.to_owned(), db.to_owned())
            })
        })
        .or_else(|| ws.tree_db.get_untracked());
    let links = ws.links.get_untracked();
    match here {
        Some((link_id, db)) => links.into_iter().find(|link| link.id == link_id).map(|link| (link, db)),
        None => links.into_iter().next().map(|link| {
            let db = link.database.clone();
            (link, db)
        }),
    }
}

fn commands(ws: Ws) -> Vec<Item> {
    let mut items = Vec::new();
    let links = ws.links.get_untracked();
    if !links.is_empty() {
        items.push(command("sql", t("新增 SQL 分頁"), "Ctrl+Alt+T", Action::NewSql));
    }
    if ws.active.get_untracked().is_some() {
        items.push(command("close", t("關閉目前分頁"), "Ctrl+Alt+W", Action::CloseTab));
    }
    for tab in ws.tabs.get_untracked() {
        items.push(command(tab.kind.icon(), tf("切換到 {0}", &[&tab.title]), t("分頁"), Action::Switch(tab.id)));
    }
    for link in links {
        items.push(command("rules", tf("存取規則 @ {0}", &[&link.name]), t("唯讀檢視"), Action::Hba(link.clone())));
        if can(Permission::HbaApply) {
            items.push(command("user_add", tf("新增使用者 @ {0}", &[&link.name]), t("新增使用者與存取規則"), Action::Wizard(link)));
        }
    }
    items.push(command("moon", t("主題：深色"), t("偏好設定"), Action::Theme("dark")));
    items.push(command("sun", t("主題：淺色"), t("偏好設定"), Action::Theme("light")));
    items.push(command("auto", t("主題：跟隨系統"), t("偏好設定"), Action::Theme("system")));
    items.push(command("settings", t("偏好設定"), t("主題、查詢列數上限"), Action::Settings));
    for (group, pages) in pages() {
        for (path, icon, label, _) in pages {
            items.push(command(icon, t(label), t(group), Action::Page(path)));
        }
    }
    items
}

#[component]
pub fn Palette(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let prefs = expect_context::<Prefs>();
    let text = RwSignal::new(String::new());
    let selected = RwSignal::new(0usize);
    let objects = RwSignal::new(Vec::<Item>::new());
    let scope = StoredValue::new(search_scope(ws));
    // 每次輸入遞增，回應回來時序號不符就丟棄
    let ticket = StoredValue::new(0u32);
    let searching = StoredValue::new(false);
    let enter_waiting = StoredValue::new(false);
    let input = NodeRef::<leptos::html::Input>::new();

    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });

    // 符合文字的指令在前，資料庫物件在後
    let matching = move || {
        let query = text.get().trim().to_lowercase();
        commands(ws).into_iter().filter(|item| query.is_empty() || item.label.to_lowercase().contains(&query)).collect::<Vec<_>>()
    };
    let items = move || {
        let mut list = matching();
        list.extend(objects.get());
        list
    };

    let run = move |index: usize| {
        let Some(Item { action, .. }) = untrack(items).into_iter().nth(index) else {
            return;
        };
        on_close.run(());
        // 分頁與物件都在工作區
        if !matches!(action, Action::Page(_) | Action::Theme(_) | Action::Settings) {
            navigate("/");
        }
        match action {
            Action::NewSql => ws.open_sql_here(),
            Action::CloseTab => {
                if let Some(id) = ws.active.get_untracked() {
                    ws.close_tab(id);
                }
            }
            Action::Switch(id) => ws.active.set(Some(id)),
            Action::Hba(link) => ws.open_hba(&link),
            Action::Wizard(link) => ws.open_wizard(&link),
            Action::Object(object) => ws.open_object(object),
            Action::Theme(theme) => prefs.set_theme(theme),
            Action::Settings => prefs.dialog.set(true),
            Action::Page(path) => navigate(path),
        }
    };

    Effect::new(move |_| {
        let query = text.get().trim().to_owned();
        selected.set(0);
        let serial = ticket.get_value() + 1;
        ticket.set_value(serial);
        enter_waiting.set_value(false);
        searching.set_value(false);
        let Some((link, db)) = scope.get_value() else { return };
        if query.is_empty() || query.chars().count() > 100 {
            objects.set(Vec::new());
            return;
        }
        let url =
            format!("/api/links/{}/db/{}/search?q={}&limit=20", api::enc(&link.id), api::enc(&db), api::enc(&query));
        searching.set_value(true);
        spawn_local(async move {
            let found = api::get::<SearchResult>(&url).await.map(|r| r.items).unwrap_or_default();
            if ticket.try_get_value() != Some(serial) {
                return;
            }
            let items = found
                .into_iter()
                .map(|item| {
                    let name = if item.kind == "schema" {
                        item.name.clone()
                    } else {
                        format!("{}.{}", item.schema, item.name)
                    };
                    let target = ObjectRef {
                        link_id: link.id.clone(),
                        link_name: link.name.clone(),
                        db: db.clone(),
                        kind: item.kind.clone(),
                        oid: item.oid,
                        name: name.clone(),
                    };
                    command(
                        item.kind.clone(),
                        name,
                        format!("{} · {} @ {}", kind_label(&item.kind), db, link.name),
                        Action::Object(target),
                    )
                })
                .collect();
            objects.set(items);
            searching.set_value(false);
            if enter_waiting.get_value() {
                run(0);
            }
        });
    });

    let on_key = move |ev: leptos::ev::KeyboardEvent| {
        let count = untrack(items).len();
        match ev.key().as_str() {
            "ArrowDown" if count > 0 => {
                ev.prevent_default();
                selected.update(|i| *i = (*i + 1) % count);
            }
            "ArrowUp" if count > 0 => {
                ev.prevent_default();
                selected.update(|i| *i = (*i + count - 1) % count);
            }
            "Enter" => {
                ev.prevent_default();
                let index = selected.get_untracked();
                // 畫面上還是上一次搜尋的物件，等這次的結果回來再開
                if index == 0 && searching.get_value() && untrack(matching).is_empty() {
                    enter_waiting.set_value(true);
                } else {
                    run(index);
                }
            }
            "Escape" => {
                ev.prevent_default();
                on_close.run(());
            }
            _ => {}
        }
    };

    let placeholder = scope.with_value(|scope| match scope {
        Some((link, db)) => tf("輸入指令，或搜尋 {0} @ {1} 的物件", &[&db, &link.name]),
        None => t("輸入指令；開啟連線後也能搜尋物件").to_owned(),
    });

    view! {
        <div class="overlay palette-overlay" on:mousedown=move |_| on_close.run(())>
            <div class="palette" role="dialog" aria-modal="true" aria-label=t("指令面板") on:mousedown=|ev| ev.stop_propagation()>
                <div class="palette-field">
                    <Icon name="search" />
                    <input
                        node_ref=input
                        class="palette-input"
                        type="text"
                        spellcheck="false"
                        maxlength="100"
                        role="combobox"
                        aria-expanded="true"
                        aria-controls="palette-list"
                        aria-activedescendant=move || format!("palette-item-{}", selected.get())
                        placeholder=placeholder
                        bind:value=text
                        on:keydown=on_key
                    />
                </div>
                <ul class="palette-list" id="palette-list" role="listbox">
                    {move || {
                        let list = items();
                        if list.is_empty() {
                            return view! { <li class="palette-empty muted">{t("沒有符合的項目")}</li> }.into_any();
                        }
                        list.into_iter()
                            .enumerate()
                            .map(|(index, Item { icon, label, hint, .. })| {
                                view! {
                                    <li
                                        id=format!("palette-item-{index}")
                                        role="option"
                                        class="palette-item"
                                        class:selected=move || selected.get() == index
                                        aria-selected=move || (selected.get() == index).to_string()
                                        on:mousemove=move |_| selected.set(index)
                                        on:click=move |_| run(index)
                                    >
                                        <KindIcon kind=icon />
                                        <span class="palette-label">{label}</span>
                                        <span class="palette-hint muted">{hint}</span>
                                    </li>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                </ul>
                <p class="palette-foot muted">{t("↑↓ 選擇 · Enter 執行 · Esc 關閉")}</p>
            </div>
        </div>
    }
}
