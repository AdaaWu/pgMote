//! 選擇物件樹要顯示哪些資料庫或 schema

use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, DatabaseItem, Empty, Items, LinkInfo, SchemaItem, TreeShown};

use super::Ws;
use crate::{
    api::{self, ApiResult},
    i18n::{t, tf},
    ui::{ErrorBox, Modal},
};

/// 正在設定的範圍：None 是整條連線的資料庫，Some 是那個資料庫的 schema
pub type Scope = Option<String>;

/// 物件樹共用，任何一層都能打開設定
#[derive(Clone, Copy)]
pub struct ShownPicker(pub RwSignal<Option<Scope>>);

/// 名稱與是否顯示
async fn read(base: &str, scope: &Scope) -> ApiResult<Vec<(String, bool)>> {
    Ok(match scope {
        None => {
            let list = api::get::<Items<DatabaseItem>>(&format!("{base}/databases")).await?;
            list.items.into_iter().map(|d| (d.name, !d.hidden)).collect()
        }
        Some(db) => {
            let list = api::get::<Items<SchemaItem>>(&format!("{base}/db/{}/schemas", api::enc(db))).await?;
            list.items.into_iter().filter(|s| !s.is_system).map(|s| (s.name, !s.hidden)).collect()
        }
    })
}

#[component]
pub fn ShownDialog(link: StoredValue<LinkInfo>, scope: Scope) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let ShownPicker(open) = expect_context::<ShownPicker>();
    let list = RwSignal::new(None::<Vec<(String, RwSignal<bool>)>>);
    let filter = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let saving = RwSignal::new(false);
    let base = format!("/api/links/{}", api::enc(&link.with_value(|l| l.id.clone())));
    let title = match &scope {
        Some(db) => tf("{0} 要顯示哪些 schema", &[db]),
        None => t("要顯示哪些資料庫").to_owned(),
    };

    let (from, wanted) = (base.clone(), scope.clone());
    spawn_local(async move {
        match read(&from, &wanted).await {
            Ok(names) => {
                // 對話框已關閉就不用再填
                let _ = list.try_set(Some(names.into_iter().map(|(name, on)| (name, RwSignal::new(on))).collect()));
            }
            Err(e) => drop(error.try_set(Some(e))),
        }
    });

    let matches = move |name: &str| name.to_lowercase().contains(filter.get().trim().to_lowercase().as_str());
    // 只動篩選後看得到的
    let set_all = move |on: bool| {
        list.with(|list| list.iter().flatten().filter(|(name, _)| matches(name)).for_each(|(_, shown)| shown.set(on)));
    };
    let count = move |on: bool| list.with(|list| list.iter().flatten().filter(|(_, shown)| shown.get() == on).count());

    let save = move |_| {
        let mut names: Vec<String> = list.with_untracked(|list| {
            list.iter().flatten().filter(|(_, shown)| shown.get_untracked()).map(|(name, _)| name.clone()).collect()
        });
        if names.len() == list.with_untracked(|list| list.as_ref().map_or(0, Vec::len)) {
            names.clear();
        }
        let request = TreeShown { database: scope.clone(), names };
        let url = format!("{base}/shown");
        saving.set(true);
        spawn_local(async move {
            match api::put::<_, Empty>(&url, &request).await {
                Ok(_) => {
                    ws.touch(&link.with_value(|l| l.id.clone()));
                    open.set(None);
                }
                Err(e) => {
                    error.set(Some(e));
                    saving.set(false);
                }
            }
        });
    };

    view! {
        <Modal title=title on_close=move |()| open.set(None)>
            <ErrorBox error=error />
            <p class="muted">{t("只影響這裡的物件樹，而且只有你自己看得到這個設定。全部勾選時，之後新建的也會自動出現。")}</p>
            <div class="shown-tools">
                <input type="search" spellcheck="false" maxlength="100" placeholder=t("篩選名稱") aria-label=t("篩選名稱") bind:value=filter />
                <button class="btn small" on:click=move |_| set_all(true)>{t("全選")}</button>
                <button class="btn small" on:click=move |_| set_all(false)>{t("全不選")}</button>
            </div>
            {move || match list.get() {
                None => error.with(Option::is_none).then(|| view! { <p class="muted">{t("載入中…")}</p> }.into_any()),
                Some(list) => Some(
                    view! {
                        <div class="shown-list">
                            {list
                                .into_iter()
                                .map(|(name, shown)| {
                                    let label = name.clone();
                                    view! {
                                        <label class="check" class:hidden=move || !matches(&name)>
                                            <input type="checkbox" bind:checked=shown />
                                            <span class="mono">{label}</span>
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                        .into_any(),
                ),
            }}
            <div class="actions">
                <span class="muted">{move || tf("顯示 {0} 個，隱藏 {1} 個", &[&count(true), &count(false)])}</span>
                <button class="btn primary" disabled=move || saving.get() || count(true) == 0 on:click=save>{t("儲存")}</button>
            </div>
        </Modal>
    }
}
