//! 檔案空間的共用操作與選檔視窗

use std::cell::RefCell;

use crate::i18n::{t, tf};
use gloo_net::http::Request;
use leptos::{ev, html, prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Empty, FileEntry, FileList, FileMkdir, file_name_ok};

use crate::{
    api::{self, ApiResult},
    icons::Icon,
    ui::{ErrorBox, Modal, bytes, local_time},
};

thread_local! {
    /// 上次選檔的資料夾
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

fn failed(message: impl Into<String>) -> ApiError {
    ApiError { code: "files".into(), message: message.into(), ..ApiError::default() }
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") }
}

pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub fn shown(path: &str) -> String {
    if path.is_empty() { t("我的檔案").to_owned() } else { format!("{} / {}", t("我的檔案"), path.replace('/', " / ")) }
}

pub fn download_link(path: &str) -> String {
    format!("/api/files/download?path={}", api::enc(path))
}

/// 換掉檔名裡不能用的符號
pub fn clean(name: &str) -> String {
    let name: String = js_sys::JsString::from(name).normalize("NFC").into();
    let keep = |c: char| if c.is_alphanumeric() || " .-_()".contains(c) { c } else { '_' };
    name.chars().map(keep).collect::<String>().trim_matches([' ', '.']).to_owned()
}

pub async fn send(path: &str, body: impl Into<wasm_bindgen::JsValue>, overwrite: bool) -> ApiResult<FileEntry> {
    let (folder, name) = split(path);
    let url = format!("/api/files/upload?path={}&name={}&overwrite={overwrite}", api::enc(folder), api::enc(name));
    let request = Request::post(&url).header("Content-Type", "application/octet-stream").body(body);
    let sent = match request {
        Ok(request) => request.send().await.ok(),
        Err(_) => None,
    };
    match sent {
        Some(response) if response.ok() => response.json().await.map_err(|_| failed(t("伺服器的回應格式不符"))),
        Some(response) => Err(api::error_of(response).await),
        None => Err(failed(t("無法連到 pgMote 伺服器"))),
    }
}

/// 只開 UTF-8，避免存回去時內容壞掉
pub async fn read_text(path: &str) -> ApiResult<String> {
    let response = Request::get(&download_link(path)).send().await.map_err(|_| failed(t("無法連到 pgMote 伺服器")))?;
    if !response.ok() {
        return Err(api::error_of(response).await);
    }
    let bytes = response.binary().await.map_err(|_| failed(t("無法連到 pgMote 伺服器")))?;
    String::from_utf8(bytes).map_err(|_| failed(t("這個檔案不是 UTF-8 文字檔，不能在這裡開啟")))
}

#[derive(Clone, Copy)]
pub struct Folder {
    pub path: RwSignal<String>,
    pub list: RwSignal<Option<FileList>>,
    pub error: RwSignal<Option<ApiError>>,
    pub uploading: RwSignal<Option<String>>,
}

impl Folder {
    pub fn open(path: String) -> Self {
        let folder = Self {
            path: RwSignal::new(path),
            list: RwSignal::new(None),
            error: RwSignal::new(None),
            uploading: RwSignal::new(None),
        };
        folder.load();
        folder
    }

    pub fn load(self) {
        let path = self.path.get_untracked();
        spawn_local(async move {
            let found = api::get::<FileList>(&format!("/api/files?path={}", api::enc(&path))).await;
            // 等待期間可能換了資料夾或離開這一頁
            if self.path.try_get_untracked().as_ref() != Some(&path) {
                return;
            }
            match found {
                Ok(list) => self.list.set(Some(list)),
                // 記住的資料夾已經不在了
                Err(e) if e.code == "not_found" && !path.is_empty() => self.go(String::new()),
                Err(e) => self.error.set(Some(e)),
            }
        });
    }

    pub fn go(self, path: String) {
        self.error.set(None);
        self.path.set(path);
        self.load();
    }

    pub fn find(self, name: &str) -> Option<FileEntry> {
        self.list.with(|list| list.as_ref()?.items.iter().find(|item| item.name.eq_ignore_ascii_case(name)).cloned())
    }

    /// 上傳前先檢查大小
    fn fits(self, name: &str, size: u64) -> Result<(), ApiError> {
        self.list.with_untracked(|list| {
            let Some(list) = list else { return Ok(()) };
            let limit = |bytes_: u64| bytes(bytes_ as i64);
            if size > list.upload_limit {
                return Err(failed(tf("「{0}」超過單檔上限 {1}", &[&name, &limit(list.upload_limit)])));
            }
            if list.used + size > list.quota {
                let left = list.quota.saturating_sub(list.used);
                return Err(failed(tf("「{0}」放不下，檔案空間只剩 {1}", &[&name, &limit(left)])));
            }
            Ok(())
        })
    }

    pub fn upload(self, files: Vec<web_sys::File>) {
        if self.uploading.with_untracked(Option::is_some) || files.is_empty() {
            return;
        }
        self.error.set(None);
        spawn_local(async move {
            let total = files.len();
            let folder = self.path.get_untracked();
            for (index, file) in files.into_iter().enumerate() {
                let name = clean(&file.name());
                let exists = untrack(|| self.find(&name)).is_some();
                if exists && !confirm(&tf("「{0}」已存在，要覆蓋嗎？", &[&name])) {
                    continue;
                }
                let sent = match self.fits(&name, file.size() as u64) {
                    Ok(()) => {
                        let text = tf("上傳中 {0} / {1}：{2}", &[&(index + 1), &total, &name]);
                        if self.uploading.try_set(Some(text)).is_some() {
                            return;
                        }
                        send(&join(&folder, &name), file, exists).await.map(|_| ())
                    }
                    Err(e) => Err(e),
                };
                if let Err(e) = sent {
                    let _ = self.error.try_set(Some(e));
                    break;
                }
            }
            if self.uploading.try_set(None).is_none() {
                self.load();
            }
        });
    }

    fn mkdir(self, name: String, enter: bool) {
        let path = join(&self.path.get_untracked(), &name);
        self.error.set(None);
        spawn_local(async move {
            match api::post::<_, Empty>("/api/files/mkdir", &FileMkdir { path: path.clone() }).await {
                Ok(_) if enter => self.go(path),
                Ok(_) => self.load(),
                Err(e) => _ = self.error.try_set(Some(e)),
            }
        });
    }
}

fn confirm(text: &str) -> bool {
    window().confirm_with_message(text).unwrap_or(false)
}

#[component]
pub fn Crumbs(folder: Folder) -> impl IntoView {
    view! {
        <nav class="crumbs" aria-label=t("目前的資料夾")>
            <button class="btn small ghost" type="button" on:click=move |_| folder.go(String::new())>
                <Icon name="files" />
                {t("我的檔案")}
            </button>
            {move || {
                let path = folder.path.get();
                let ends = path.match_indices('/').map(|(at, _)| at).chain((!path.is_empty()).then_some(path.len()));
                ends.map(|end| {
                        let to = path[..end].to_owned();
                        let name = split(&to).1.to_owned();
                        view! {
                            <span class="muted" aria-hidden="true">"/"</span>
                            <button class="btn small ghost" type="button" on:click=move |_| folder.go(to.clone())>
                                {name}
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </nav>
    }
}

#[component]
pub fn NewFolder(
    folder: Folder,
    #[prop(optional)]
    enter: bool,
) -> impl IntoView {
    let naming = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let input = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    let submit = move || {
        let text = name.get_untracked().trim().to_owned();
        if !text.is_empty() {
            folder.mkdir(text, enter);
            naming.set(false);
            name.set(String::new());
        }
    };
    view! {
        <Show
            when=move || naming.get()
            fallback=move || {
                view! {
                    <button class="btn" type="button" on:click=move |_| naming.set(true)>
                        <Icon name="add" />
                        {t("新增資料夾")}
                    </button>
                }
            }
        >
            <span class="inline-form">
                <input
                    node_ref=input
                    placeholder=t("資料夾名稱")
                    aria-label=t("資料夾名稱")
                    bind:value=name
                    on:keydown=move |ev: ev::KeyboardEvent| {
                        match ev.key().as_str() {
                            // 組字中的 Enter 是選字
                            "Enter" if !ev.is_composing() => {
                                ev.prevent_default();
                                submit();
                            }
                            "Escape" => {
                                ev.stop_propagation();
                                naming.set(false);
                            }
                            _ => {}
                        }
                    }
                />
                <button class="btn primary" type="button" on:click=move |_| submit()>
                    {t("建立")}
                </button>
                <button class="btn" type="button" on:click=move |_| naming.set(false)>
                    {t("取消")}
                </button>
            </span>
        </Show>
    }
}

#[derive(Clone, PartialEq)]
pub enum Pick {
    /// 超過上限的檔案不能選
    File { limit: Option<u64> },
    Folder,
    /// `replace` 代表可以覆蓋同名檔案
    Save { name: String, replace: bool },
}

#[derive(Clone)]
pub struct Picked {
    pub path: String,
    pub overwrite: bool,
}

#[component]
pub fn FilePicker(
    #[prop(into)] title: String,
    action: &'static str,
    /// 沒給就從上次的資料夾開始
    #[prop(optional, into)]
    start: Option<String>,
    pick: Pick,
    #[prop(into)] on_pick: Callback<Picked>,
    #[prop(into)] on_close: Callback<()>,
) -> impl IntoView {
    let start = start.unwrap_or_else(|| LAST.with_borrow(Clone::clone));
    // 改名前的位置，停在這裡代表還沒改
    let origin = match &pick {
        Pick::Save { name, replace: false } => Some(join(&start, name)),
        _ => None,
    };
    let folder = Folder::open(start);
    let saving = matches!(pick, Pick::Save { .. });
    let replace = !matches!(pick, Pick::Save { replace: false, .. });
    let chosen = RwSignal::new(match &pick {
        Pick::Save { name, .. } => name.clone(),
        _ => String::new(),
    });
    let pick = StoredValue::new(pick);
    let enter = move |path: String| {
        if !saving {
            chosen.set(String::new());
        }
        folder.go(path);
    };
    let too_big = move |item: &FileEntry| {
        pick.with_value(|pick| matches!(pick, Pick::File { limit: Some(limit) } if item.size > *limit))
    };
    let same_name = Memo::new(move |_| if saving { folder.find(chosen.get().trim()) } else { None });
    // 不能確定的原因；沒有選時只停用按鈕
    let blocked = Memo::new(move |_| {
        let name = chosen.get();
        let name = name.trim();
        pick.with_value(|pick| match pick {
            Pick::Folder => folder.list.with(Option::is_none).then(String::new),
            Pick::File { .. } => name.is_empty().then(String::new),
            Pick::Save { .. } if name.is_empty() || origin.as_ref() == Some(&join(&folder.path.get(), name)) => Some(String::new()),
            Pick::Save { .. } if !file_name_ok(name) => {
                Some(t("名稱只能有文字、數字、空白、點、減號、底線、括號，不可以點或空白開頭或結尾").into())
            }
            Pick::Save { replace, .. } => {
                same_name.get().filter(|item| item.dir || !replace).map(|_| t("同名的檔案或資料夾已存在").into())
            }
        })
    });
    let submit = move || {
        if blocked.get_untracked().is_some() {
            return;
        }
        let at = folder.path.get_untracked();
        let name = chosen.get_untracked();
        let path = pick.with_value(|pick| if *pick == Pick::Folder { at.clone() } else { join(&at, name.trim()) });
        LAST.set(at);
        on_pick.run(Picked { path, overwrite: same_name.get_untracked().is_some() });
    };
    view! {
        <Modal title=title on_close=on_close>
            <div class="picker">
                <div class="picker-bar">
                    <Crumbs folder=folder />
                    <span class="spacer"></span>
                    <NewFolder folder=folder enter=true />
                </div>
                <ErrorBox error=folder.error />
                <ul class="picker-list">
                    {move || {
                        folder
                            .list
                            .get()
                            .map(|list| {
                                let empty = list.items.is_empty();
                                view! {
                                    {empty.then(|| view! { <li class="empty">{t("這個資料夾是空的")}</li> })}
                                    {list
                                        .items
                                        .into_iter()
                                        .map(|item| {
                                            let name = item.name.clone();
                                            let into = join(&list.path, &item.name);
                                            let dir = item.dir;
                                            let off = !dir && (pick.with_value(|pick| *pick == Pick::Folder) || too_big(&item));
                                            let title = too_big(&item).then(|| t("檔案太大，不能在這裡開啟"));
                                            let this = name.clone();
                                            view! {
                                                <li>
                                                    <button
                                                        type="button"
                                                        class="picker-row"
                                                        class:chosen=move || !dir && chosen.with(|c| *c == this)
                                                        disabled=off
                                                        title=title
                                                        on:click=move |_| if dir { enter(into.clone()) } else { chosen.set(name.clone()) }
                                                        on:dblclick=move |_| if !dir { submit() }
                                                    >
                                                        <Icon name=if dir { "folder" } else { "audit" } />
                                                        <span class="picker-name">{item.name.clone()}</span>
                                                        <span class="muted">{(!dir).then(|| bytes(item.size as i64))}</span>
                                                        <span class="muted mono">{local_time(&item.modified_at)}</span>
                                                    </button>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                }
                            })
                    }}
                </ul>
                {saving
                    .then(|| {
                        view! {
                            <label class="field">
                                <span>{t("名稱")}</span>
                                <input
                                    autofocus
                                    bind:value=chosen
                                    on:keydown=move |ev: ev::KeyboardEvent| {
                                        if ev.key() == "Enter" && !ev.is_composing() {
                                            ev.prevent_default();
                                            submit();
                                        }
                                    }
                                />
                            </label>
                        }
                    })}
                {move || blocked.get().filter(|text| !text.is_empty()).map(|text| view! { <p class="notice warn">{text}</p> })}
                {move || {
                    (blocked.get().is_none() && same_name.get().is_some())
                        .then(|| view! { <p class="notice warn">{t("同名檔案的內容會被換掉，無法復原。")}</p> })
                }}
            </div>
            <div class="actions">
                <button class="btn" type="button" on:click=move |_| on_close.run(())>
                    {t("取消")}
                </button>
                <button
                    type="button"
                    class=move || if replace && same_name.get().is_some() { "btn danger" } else { "btn primary" }
                    disabled=move || blocked.get().is_some()
                    on:click=move |_| submit()
                >
                    {move || if replace && same_name.get().is_some() { t("覆蓋") } else { action }}
                </button>
            </div>
        </Modal>
    }
}
