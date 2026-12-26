//! 我的檔案頁

use crate::i18n::{t, tf};
use leptos::{ev, html, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, FileEntry, FileRename};
use wasm_bindgen::JsCast;

use crate::{
    api,
    files::{Crumbs, FilePicker, Folder, NewFolder, Pick, Picked, download_link, join, split},
    guide::{FILES, PageGuide},
    icons::Icon,
    ui::{ErrorBox, Modal, bytes, local_time},
};

#[derive(Clone)]
enum Dialog {
    Move(String),
    Delete(String, FileEntry),
}

fn listed(files: Option<web_sys::FileList>) -> Vec<web_sys::File> {
    files.map(|files| (0..files.length()).filter_map(|index| files.get(index)).collect()).unwrap_or_default()
}

#[component]
pub fn FilesView() -> impl IntoView {
    let folder = Folder::open(String::new());
    let dialog = RwSignal::new(None::<Dialog>);
    let over = RwSignal::new(false);
    let input = NodeRef::<html::Input>::new();
    let choose = move |_| {
        if let Some(input) = input.get_untracked() {
            input.click();
        }
    };
    let picked = move |_| {
        if let Some(input) = input.get_untracked() {
            let files = listed(input.files());
            // 選同一個檔案也要再觸發一次
            input.set_value("");
            folder.upload(files);
        }
    };
    let dropped = move |ev: ev::DragEvent| {
        ev.prevent_default();
        over.set(false);
        folder.upload(listed(ev.data_transfer().and_then(|data| data.files())));
    };
    let left = move |ev: ev::DragEvent| {
        // 移到區塊裡面的元素不算離開
        let inside = ev.related_target().and_then(|to| to.dyn_into::<web_sys::Node>().ok()).is_some_and(|to| {
            ev.current_target().and_then(|at| at.dyn_into::<web_sys::Node>().ok()).is_some_and(|at| at.contains(Some(&to)))
        });
        if !inside {
            over.set(false);
        }
    };

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("我的檔案")}</h1><PageGuide guide=&FILES /></div>
                {move || {
                    folder
                        .list
                        .with(|list| list.as_ref().map(|list| (list.used, list.quota)))
                        .map(|(used, quota)| {
                            view! {
                                <div class="usage" data-tour="files-usage">
                                    <span>{tf("已用 {0}，上限 {1}", &[&bytes(used as i64), &bytes(quota as i64)])}</span>
                                    <progress max="1000" value=(used.saturating_mul(1000) / quota.max(1)).to_string()></progress>
                                </div>
                            }
                        })
                }}
            </header>
            <ErrorBox error=folder.error />
            <section
                class="panel files"
                class:over=move || over.get()
                on:dragover=move |ev: ev::DragEvent| {
                    ev.prevent_default();
                    over.set(true);
                }
                on:dragleave=left
                on:drop=dropped
            >
                <div class="picker-bar">
                    <Crumbs folder=folder />
                    <span class="spacer"></span>
                    <NewFolder folder=folder />
                    <input class="hidden" type="file" multiple node_ref=input on:change=picked />
                    <button
                        class="btn primary"
                        data-tour="files-upload"
                        disabled=move || folder.uploading.with(Option::is_some)
                        on:click=choose
                    >
                        <Icon name="upload" />
                        {t("上傳檔案")}
                    </button>
                </div>
                {move || folder.uploading.get().map(|text| view! { <p class="notice info" role="status">{text}</p> })}
                <div class="table-wrap" data-tour="files-list">
                    <table class="data">
                        <thead>
                            <tr>
                                <th>{t("名稱")}</th>
                                <th>{t("大小")}</th>
                                <th>{t("時間")}</th>
                                <th></th>
                            </tr>
                        </thead>
                        <tbody>
                            {move || {
                                folder
                                    .list
                                    .get()
                                    .map(|list| {
                                        list.items
                                            .into_iter()
                                            .map(|item| view! { <Row folder=folder dialog=dialog path=join(&list.path, &item.name) item=item /> })
                                            .collect_view()
                                    })
                            }}
                        </tbody>
                    </table>
                    <Show when=move || folder.list.with(|list| list.as_ref().is_some_and(|list| list.items.is_empty()))>
                        <p class="empty">{t("這個資料夾是空的。把檔案拖進來，或按「上傳檔案」。")}</p>
                    </Show>
                </div>
            </section>
            {move || {
                dialog
                    .get()
                    .map(|open| match open {
                        Dialog::Move(path) => view! { <MoveDialog folder=folder dialog=dialog path=path /> }.into_any(),
                        Dialog::Delete(path, item) => {
                            view! { <DeleteDialog folder=folder dialog=dialog path=path item=item /> }.into_any()
                        }
                    })
            }}
        </section>
    }
}

#[component]
fn Row(folder: Folder, dialog: RwSignal<Option<Dialog>>, path: String, item: FileEntry) -> impl IntoView {
    let dir = item.dir;
    let into = path.clone();
    let link = download_link(&path);
    let moving = path.clone();
    let deleting = item.clone();
    view! {
        <tr>
            <td class="file-name">
                {if dir {
                    view! {
                        <button class="btn small ghost" on:click=move |_| folder.go(into.clone())>
                            <Icon name="folder" />
                            {item.name.clone()}
                        </button>
                    }
                        .into_any()
                } else {
                    view! { <span class="file-label"><Icon name="audit" />{item.name.clone()}</span> }.into_any()
                }}
            </td>
            <td>{(!dir).then(|| bytes(item.size as i64))}</td>
            <td class="mono">{local_time(&item.modified_at)}</td>
            <td class="row-actions">
                {(!dir)
                    .then(|| {
                        view! {
                            <a class="icon-btn" title=t("下載") aria-label=t("下載") href=link download="">
                                <Icon name="download" />
                            </a>
                        }
                    })}
                <button
                    class="icon-btn"
                    title=t("改名或搬移")
                    aria-label=t("改名或搬移")
                    on:click=move |_| dialog.set(Some(Dialog::Move(moving.clone())))
                >
                    <Icon name="edit" />
                </button>
                <button
                    class="icon-btn"
                    title=t("刪除")
                    aria-label=t("刪除")
                    on:click=move |_| dialog.set(Some(Dialog::Delete(path.clone(), deleting.clone())))
                >
                    <Icon name="trash" />
                </button>
            </td>
        </tr>
    }
}

/// 改名與搬移共用
#[component]
fn MoveDialog(folder: Folder, dialog: RwSignal<Option<Dialog>>, path: String) -> impl IntoView {
    let (from, name) = split(&path);
    let (from, name) = (from.to_owned(), name.to_owned());
    let title = tf("改名或搬移「{0}」", &[&name]);
    let done = move |picked: Picked| {
        let request = FileRename { from: path.clone(), to: picked.path };
        dialog.set(None);
        folder.error.set(None);
        spawn_local(async move {
            match api::post::<_, Empty>("/api/files/rename", &request).await {
                Ok(_) => folder.load(),
                Err(e) => _ = folder.error.try_set(Some(e)),
            }
        });
    };
    view! {
        <FilePicker
            title=title
            action=t("放在這裡")
            start=from
            pick=Pick::Save { name, replace: false }
            on_pick=done
            on_close=move |()| dialog.set(None)
        />
    }
}

#[component]
fn DeleteDialog(folder: Folder, dialog: RwSignal<Option<Dialog>>, path: String, item: FileEntry) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let url = format!("/api/files?path={}&recursive={}", api::enc(&path), item.dir);
    let remove = move |_| {
        busy.set(true);
        error.set(None);
        let url = url.clone();
        spawn_local(async move {
            match api::delete::<Empty>(&url).await {
                Ok(_) => {
                    let _ = dialog.try_set(None);
                    folder.load();
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                    let _ = busy.try_set(false);
                }
            }
        });
    };
    view! {
        <Modal title=tf("刪除「{0}」", &[&item.name]) on_close=move |_| dialog.set(None)>
            <p>
                {if item.dir {
                    t("資料夾和裡面的所有檔案都會刪除，無法復原。")
                } else {
                    t("檔案刪除後無法復原。")
                }}
            </p>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| dialog.set(None)>{t("取消")}</button>
                <button class="btn danger" disabled=move || busy.get() on:click=remove>{t("刪除")}</button>
            </div>
        </Modal>
    }
}
