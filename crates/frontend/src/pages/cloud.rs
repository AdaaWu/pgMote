//! 雲端頁：帳戶、執行個體清單、匯入、允許連入與部署

use std::collections::HashMap;

use crate::i18n::{server_text, t, tf};
use leptos::{ev, html, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CloudAccount, CloudAccountCreate, CloudAllow, CloudChoice, CloudCredentials, CloudDeploy,
    CloudDeployStarted, CloudImport, CloudInstance, CloudIp, CloudOptions, CloudProvider, ConnectionInfo, Empty, Items,
    JobDetail, Permission,
};
use wasm_bindgen_futures::JsFuture;

use crate::{
    api,
    ctx::{can, navigate},
    guide::{CLOUD, PageGuide},
    icons::Icon,
    ui::{ErrorBox, Modal, copy_text},
    workspace::Ws,
};

#[derive(Clone)]
enum Dialog {
    Add(CloudProvider),
    Remove(CloudAccount),
    Import(CloudAccount, CloudInstance),
    Allow(CloudAccount, CloudInstance),
}

/// 這一頁送出的部署；密碼只留在這裡
#[derive(Clone)]
struct Started {
    job: String,
    name: String,
    password: Option<String>,
}

#[derive(Clone, Copy)]
struct Clouds {
    accounts: RwSignal<Option<Vec<CloudAccount>>>,
    chosen: RwSignal<Option<i64>>,
    dialog: RwSignal<Option<Dialog>>,
    started: RwSignal<Vec<Started>>,
    notice: RwSignal<Option<String>>,
    error: RwSignal<Option<ApiError>>,
}

impl Clouds {
    fn load(self, pick: Option<i64>) {
        spawn_local(async move {
            match api::get::<Items<CloudAccount>>("/api/cloud/accounts").await {
                Ok(list) => {
                    let known = |id: &i64| list.items.iter().any(|account| account.id == *id);
                    let current = pick.or(self.chosen.try_get_untracked().flatten()).filter(known);
                    self.chosen.try_set(current.or(list.items.first().map(|account| account.id)));
                    self.accounts.try_set(Some(list.items));
                }
                Err(e) => _ = self.error.try_set(Some(e)),
            }
        });
    }
}

/// 一種憑證的輸入欄位：代號、名稱、是否遮蔽、是否必填
type Entry = (&'static str, &'static str, bool, bool);

const AWS_ENTRIES: &[Entry] = &[
    ("access_key_id", "存取金鑰 ID", false, true),
    ("secret_access_key", "私密存取金鑰", true, true),
    ("session_token", "工作階段權杖（臨時憑證才有）", true, false),
];
const AZURE_ENTRIES: &[Entry] = &[
    ("tenant_id", "租用戶 ID", false, true),
    ("client_id", "應用程式（用戶端）ID", false, true),
    ("client_secret", "用戶端密碼的值", true, true),
    ("subscription_id", "訂閱 ID", false, true),
];
const STARFLEET_ENTRIES: &[Entry] = &[("client_id", "用戶端 ID", false, true), ("client_secret", "用戶端密碼", true, true)];

fn entries(provider: CloudProvider) -> &'static [Entry] {
    match provider {
        CloudProvider::Aws => AWS_ENTRIES,
        CloudProvider::Azure => AZURE_ENTRIES,
        CloudProvider::Gcp => &[],
        CloudProvider::Starfleet => STARFLEET_ENTRIES,
    }
}

/// 憑證從哪裡來、要給什麼權限
fn advice(provider: CloudProvider) -> [&'static str; 2] {
    match provider {
        CloudProvider::Aws => [
            t("列出與匯入要 rds:DescribeDBInstances 與 ec2:DescribeRegions。"),
            t("部署另外要 rds:DescribeDBEngineVersions、rds:DescribeOrderableDBInstanceOptions、rds:CreateDBInstance，以及建立、修改、刪除安全群組的權限。"),
        ],
        CloudProvider::Azure => [
            t("在 Microsoft Entra ID 註冊應用程式並建立用戶端密碼，再到訂閱的存取控制指派角色。"),
            t("只列出與匯入用「讀者」；允許連入與部署用「參與者」。"),
        ],
        CloudProvider::Gcp => [
            t("在專案啟用 Cloud SQL Admin API，建立服務帳號並下載 JSON 金鑰檔。"),
            t("只列出與匯入用「Cloud SQL 檢視者」；允許連入與部署用「Cloud SQL 管理員」。"),
        ],
        CloudProvider::Starfleet => [t("在 Starfleet 主控台的 API 用戶端建立一組。"), t("資料庫帳密由服務提供，匯入時不用另外輸入。")],
    }
}

fn credentials(provider: CloudProvider, values: &HashMap<&'static str, String>) -> CloudCredentials {
    let get = |key: &str| values.get(key).map(|text| text.trim().to_owned()).unwrap_or_default();
    match provider {
        CloudProvider::Aws => CloudCredentials::Aws {
            access_key_id: get("access_key_id"),
            secret_access_key: get("secret_access_key"),
            session_token: Some(get("session_token")).filter(|text| !text.is_empty()),
        },
        CloudProvider::Azure => CloudCredentials::Azure {
            tenant_id: get("tenant_id"),
            client_id: get("client_id"),
            client_secret: get("client_secret"),
            subscription_id: get("subscription_id"),
        },
        CloudProvider::Gcp => CloudCredentials::Gcp { key_json: get("key_json") },
        CloudProvider::Starfleet => {
            CloudCredentials::Starfleet { client_id: get("client_id"), client_secret: get("client_secret") }
        }
    }
}

fn some_text(text: String) -> Option<String> {
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

#[component]
pub fn CloudView() -> impl IntoView {
    let clouds = Clouds {
        accounts: RwSignal::new(None),
        chosen: RwSignal::new(None),
        dialog: RwSignal::new(None),
        started: RwSignal::new(Vec::new()),
        notice: RwSignal::new(None),
        error: RwSignal::new(None),
    };
    clouds.load(None);
    let dialog = clouds.dialog;
    let close = move |()| dialog.set(None);
    let account = Memo::new(move |_| {
        let id = clouds.chosen.get()?;
        clouds.accounts.with(|list| list.as_ref()?.iter().find(|account| account.id == id).cloned())
    });
    let none = move || clouds.accounts.with(|list| list.as_ref().is_some_and(Vec::is_empty));

    view! {
        <section class="page">
            <header class="page-head">
                <div class="page-title"><h1>{t("雲端")}</h1><PageGuide guide=&CLOUD /></div>
                <Show when=move || account.with(Option::is_some)>
                    <button class="btn" on:click=move |_| dialog.set(Some(Dialog::Add(CloudProvider::Aws)))>
                        <Icon name="add" />
                        {t("新增雲端帳戶")}
                    </button>
                </Show>
            </header>
            <ErrorBox error=clouds.error />
            {move || {
                clouds
                    .notice
                    .get()
                    .map(|text| {
                        view! {
                            <p class="notice ok cloud-notice" role="status">
                                <span>{text}</span>
                                <button class="btn small" on:click=move |_| navigate("/")>{t("到工作區")}</button>
                                <button class="icon-btn" aria-label=t("關閉") on:click=move |_| clouds.notice.set(None)>
                                    <Icon name="close" />
                                </button>
                            </p>
                        }
                    })
            }}
            <For each=move || clouds.started.get() key=|started| started.job.clone() let:started>
                <StartedCard clouds=clouds started=started />
            </For>
            <Show when=none>
                <section class="panel cloud-start" data-tour="cloud-accounts">
                    <h2>{t("選擇雲端服務")}</h2>
                    <p class="muted">{t("先新增一個帳戶，就能把雲端上的 PostgreSQL 匯入成連線，或直接建立新的執行個體。")}</p>
                    <div class="provider-grid">
                        {CloudProvider::ALL
                            .into_iter()
                            .map(|provider| {
                                view! {
                                    <button class="provider-card" on:click=move |_| dialog.set(Some(Dialog::Add(provider)))>
                                        <Icon name="cloud" />
                                        <strong>{provider.label()}</strong>
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </section>
            </Show>
            <Show when=move || account.with(Option::is_some)>
                <div class="batch cloud-columns">
                    <section class="panel" data-tour="cloud-accounts">
                        <h2>{t("雲端帳戶")}</h2>
                        <div class="cloud-accounts">
                            {move || {
                                clouds
                                    .accounts
                                    .get()
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|account| {
                                        let id = account.id;
                                        let here = move || clouds.chosen.get() == Some(id);
                                        view! {
                                            <button
                                                class="cloud-account"
                                                class:active=here
                                                aria-pressed=move || here().to_string()
                                                on:click=move |_| clouds.chosen.set(Some(id))
                                            >
                                                <strong>{account.name}</strong>
                                                <span class="muted">{account.provider.label()}</span>
                                            </button>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </div>
                    </section>
                    {move || account.get().map(|account| view! { <AccountPanel clouds=clouds account=account /> })}
                </div>
            </Show>
            {move || {
                dialog
                    .get()
                    .map(|open| match open {
                        Dialog::Add(provider) => view! { <AddDialog clouds=clouds provider=provider on_close=close /> }.into_any(),
                        Dialog::Remove(account) => view! { <RemoveDialog clouds=clouds account=account on_close=close /> }.into_any(),
                        Dialog::Import(account, instance) => {
                            view! { <ImportDialog clouds=clouds account=account instance=instance on_close=close /> }.into_any()
                        }
                        Dialog::Allow(account, instance) => {
                            view! { <AllowDialog clouds=clouds account=account instance=instance on_close=close /> }.into_any()
                        }
                    })
            }}
        </section>
    }
}

/// 一個帳戶的執行個體清單與部署表單
#[component]
fn AccountPanel(clouds: Clouds, account: CloudAccount) -> impl IntoView {
    let needs_region = account.provider == CloudProvider::Aws;
    let url = StoredValue::new(format!("/api/cloud/accounts/{}", account.id));
    let regions = RwSignal::new(Vec::<CloudChoice>::new());
    let region = RwSignal::new(String::new());
    let items = RwSignal::new(None::<Vec<CloudInstance>>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<ApiError>);
    let deploying = RwSignal::new(false);
    let load = move || {
        let place = region.get_untracked();
        if needs_region && place.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        let url = format!("{}/instances?region={}", url.get_value(), api::enc(&place));
        spawn_local(async move {
            let found = api::get::<Items<CloudInstance>>(&url).await;
            // 等待中換了地區就不用這次的結果
            if region.try_get_untracked().is_none_or(|now| now != place) {
                return;
            }
            match found {
                Ok(list) => items.set(Some(list.items)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    if needs_region {
        let url = format!("{}/options", url.get_value());
        spawn_local(async move {
            match api::get::<CloudOptions>(&url).await {
                Ok(found) => _ = regions.try_set(found.regions),
                Err(e) => _ = error.try_set(Some(e)),
            }
        });
    } else {
        load();
    }
    let removing = account.clone();
    let account = StoredValue::new(account);
    let deployed = Callback::new(move |started: Started| {
        clouds.started.update(|list| list.insert(0, started));
        deploying.set(false);
    });

    view! {
        <section class="panel cloud-work" data-tour="cloud-work">
            <div class="panel-head">
                <div>
                    <h2>{removing.name.clone()}</h2>
                    <p class="muted cloud-identity">{removing.identity.clone()}</p>
                </div>
                <span class="spacer"></span>
                <button
                    class="icon-btn"
                    title=t("刪除雲端帳戶")
                    aria-label=t("刪除雲端帳戶")
                    on:click=move |_| clouds.dialog.set(Some(Dialog::Remove(removing.clone())))
                >
                    <Icon name="trash" />
                </button>
            </div>
            <Show when=|| can(Permission::ConnectionsManage)>
                <div class="segmented" role="group" aria-label=t("要做的事")>
                    <button class:active=move || !deploying.get() on:click=move |_| deploying.set(false)>{t("執行個體")}</button>
                    <button class:active=move || deploying.get() on:click=move |_| deploying.set(true)>{t("部署新的")}</button>
                </div>
            </Show>
            <Show
                when=move || !deploying.get()
                fallback=move || view! { <DeployForm account=account.get_value() on_started=deployed /> }
            >
                <div class="cloud-tools">
                    <Show when=move || needs_region>
                        <label class="inline">
                            {t("地區")}
                            <select
                                prop:value=move || region.get()
                                on:change=move |ev| {
                                    region.set(event_target_value(&ev));
                                    items.set(None);
                                    load();
                                }
                            >
                                <option value="">{t("請選擇")}</option>
                                {move || choices(regions.get())}
                            </select>
                        </label>
                    </Show>
                    <button class="btn" disabled=move || busy.get() || needs_region && region.with(String::is_empty) on:click=move |_| load()>
                        <Icon name="refresh" />
                        {t("重新整理")}
                    </button>
                    <Show when=move || busy.get()>
                        <span class="muted" role="status">{t("讀取中…")}</span>
                    </Show>
                </div>
                <ErrorBox error=error />
                {move || {
                    items
                        .get()
                        .map(|items| {
                            if items.is_empty() {
                                view! { <p class="empty">{t("這裡沒有 PostgreSQL 執行個體。")}</p> }.into_any()
                            } else {
                                view! { <InstanceTable clouds=clouds account=account.get_value() items=items /> }.into_any()
                            }
                        })
                }}
            </Show>
        </section>
    }
}

fn choices(list: Vec<CloudChoice>) -> impl IntoView {
    list.into_iter().map(|choice| view! { <option value=choice.id>{choice.label}</option> }).collect_view()
}

#[component]
fn InstanceTable(clouds: Clouds, account: CloudAccount, items: Vec<CloudInstance>) -> impl IntoView {
    let can_import = can(Permission::ConnectionsManage);
    let row = move |item: CloudInstance| {
        let address = item.host.clone().map(|host| format!("{host}:{}", item.port.unwrap_or(5432)));
        // Starfleet 分支的允許清單建立後就不能改
        let fixed = account.provider == CloudProvider::Starfleet && item.id.contains('/');
        let (import, allow) = ((account.clone(), item.clone()), (account.clone(), item.clone()));
        view! {
            <tr>
                <td>
                    <strong>{item.name.clone()}</strong>
                    <span class="cloud-sub muted">{format!("PostgreSQL {}　{}", item.version, item.region)}</span>
                    <span class="cloud-sub mono">{address}</span>
                </td>
                <td>
                    <span class=if item.ready { "tag ok" } else { "tag warn" }>{item.status.clone()}</span>
                    <span class="cloud-sub muted">{if item.public { t("有開放公開存取") } else { t("沒有開放公開存取") }}</span>
                </td>
                <td class="cloud-actions">
                    {can_import
                        .then(|| {
                            view! {
                                <button
                                    class="btn primary small"
                                    disabled=!item.ready
                                    on:click=move |_| clouds.dialog.set(Some(Dialog::Import(import.0.clone(), import.1.clone())))
                                >
                                    {t("匯入成連線")}
                                </button>
                            }
                        })}
                    <button
                        class="btn small"
                        disabled=!item.ready || fixed
                        title=fixed.then(|| t("分支的允許位址建立後不能修改"))
                        on:click=move |_| clouds.dialog.set(Some(Dialog::Allow(allow.0.clone(), allow.1.clone())))
                    >
                        {t("允許連入")}
                    </button>
                </td>
            </tr>
        }
    };
    view! {
        <div class="table-wrap">
            <table class="data cloud-list">
                <thead>
                    <tr>
                        <th>{t("執行個體")}</th>
                        <th>{t("狀態")}</th>
                        <th></th>
                    </tr>
                </thead>
                <tbody>{items.into_iter().map(row).collect_view()}</tbody>
            </table>
        </div>
    }
}

#[component]
fn AddDialog(clouds: Clouds, provider: CloudProvider, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let provider = RwSignal::new(provider);
    let name = RwSignal::new(String::new());
    let values = RwSignal::new(HashMap::<&'static str, String>::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let file_input = NodeRef::<html::Input>::new();
    let read_file = move |_| {
        let Some(input) = file_input.get_untracked() else { return };
        let Some(file) = input.files().and_then(|files| files.get(0)) else { return };
        input.set_value("");
        spawn_local(async move {
            if let Some(text) = JsFuture::from(file.text()).await.ok().and_then(|text| text.as_string()) {
                values.try_update(|values| values.insert("key_json", text));
            }
        });
    };
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(None);
        let credentials = values.with_untracked(|values| credentials(provider.get_untracked(), values));
        let request = CloudAccountCreate { name: name.get_untracked().trim().to_owned(), credentials };
        spawn_local(async move {
            match api::post::<_, CloudAccount>("/api/cloud/accounts", &request).await {
                Ok(account) => {
                    clouds.load(Some(account.id));
                    on_close.run(());
                }
                Err(e) => {
                    error.try_set(Some(e));
                    busy.try_set(false);
                }
            }
        });
    };
    let field = move |(key, label, secret, required): Entry| {
        view! {
            <label>
                {t(label)}
                <input
                    type=if secret { "password" } else { "text" }
                    autocomplete="off"
                    spellcheck="false"
                    required=required
                    prop:value=move || values.with(|values| values.get(key).cloned().unwrap_or_default())
                    on:input=move |ev| values.update(|values| _ = values.insert(key, event_target_value(&ev)))
                />
            </label>
        }
    };
    view! {
        <Modal title=t("新增雲端帳戶") on_close=on_close>
            <form on:submit=submit>
                <label>
                    {t("雲端服務")}
                    <select
                        prop:value=move || provider.get().code()
                        on:change=move |ev| {
                            let code = event_target_value(&ev);
                            provider.set(CloudProvider::ALL.into_iter().find(|p| p.code() == code).unwrap_or(CloudProvider::Aws));
                            values.set(HashMap::new());
                        }
                    >
                        {CloudProvider::ALL
                            .into_iter()
                            .map(|choice| {
                                let picked = provider.get_untracked() == choice;
                                view! { <option value=choice.code() selected=picked>{choice.label()}</option> }
                            })
                            .collect_view()}
                    </select>
                </label>
                <label>
                    {t("名稱")}
                    <input type="text" maxlength="64" required autofocus placeholder=t("例如：公司測試環境") bind:value=name />
                </label>
                {move || entries(provider.get()).iter().copied().map(field).collect_view()}
                <Show when=move || provider.get() == CloudProvider::Gcp>
                    <label>
                        {t("服務帳號金鑰檔的內容")}
                        <textarea
                            class="mono"
                            rows="6"
                            spellcheck="false"
                            autocomplete="off"
                            required
                            prop:value=move || values.with(|values| values.get("key_json").cloned().unwrap_or_default())
                            on:input=move |ev| values.update(|values| _ = values.insert("key_json", event_target_value(&ev)))
                        ></textarea>
                    </label>
                    <input class="hidden" type="file" accept=".json,application/json" node_ref=file_input on:change=read_file />
                    <button
                        class="btn"
                        type="button"
                        on:click=move |_| {
                            if let Some(input) = file_input.get_untracked() {
                                input.click();
                            }
                        }
                    >
                        <Icon name="upload" />
                        {t("從檔案讀取")}
                    </button>
                </Show>
                <div class="notice info">
                    {move || advice(provider.get()).map(|line| view! { <p>{line}</p> }).collect_view()}
                    <p>{t("憑證加密後存在這台 pgMote，只有你能用，之後也讀不回來。")}</p>
                </div>
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>{t("取消")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {move || if busy.get() { t("驗證中…") } else { t("驗證並儲存") }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn RemoveDialog(clouds: Clouds, account: CloudAccount, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let id = account.id;
    let remove = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api::delete::<Empty>(&format!("/api/cloud/accounts/{id}")).await {
                Ok(_) => {
                    clouds.load(None);
                    on_close.run(());
                }
                Err(e) => {
                    error.try_set(Some(e));
                    busy.try_set(false);
                }
            }
        });
    };
    view! {
        <Modal title=tf("刪除「{0}」", &[&account.name]) on_close=on_close>
            <p>{t("只刪除存在 pgMote 的憑證；雲端上的執行個體、費用與已匯入的連線都不變。")}</p>
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" on:click=move |_| on_close.run(())>{t("取消")}</button>
                <button class="btn danger" disabled=move || busy.get() on:click=remove>{t("刪除")}</button>
            </div>
        </Modal>
    }
}

#[component]
fn ImportDialog(clouds: Clouds, account: CloudAccount, instance: CloudInstance, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let provider = account.provider;
    let given = provider == CloudProvider::Starfleet;
    let name = RwSignal::new(instance.name.clone());
    let username = RwSignal::new(if given { "admin" } else if provider == CloudProvider::Gcp { "postgres" } else { "" }.to_owned());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let url = format!("/api/cloud/accounts/{}/import", account.id);
    let place = StoredValue::new((instance.region.clone(), instance.id.clone()));
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(None);
        let (region, instance) = place.get_value();
        let request = CloudImport {
            region,
            instance,
            name: name.get_untracked(),
            username: username.get_untracked(),
            password: Some(password.get_untracked()).filter(|text| !text.is_empty()),
        };
        let url = url.clone();
        spawn_local(async move {
            match api::post::<_, ConnectionInfo>(&url, &request).await {
                Ok(info) => {
                    ws.reload_connections();
                    clouds.notice.try_set(Some(tf("已新增連線「{0}」", &[&info.name])));
                    on_close.run(());
                }
                Err(e) => {
                    error.try_set(Some(e));
                    busy.try_set(false);
                }
            }
        });
    };
    let encryption = match provider {
        CloudProvider::Aws => t("連線會加密，並自動帶入這個地區的根憑證來確認伺服器身分。"),
        CloudProvider::Azure => t("連線會加密，並用公開的根憑證確認伺服器身分。"),
        CloudProvider::Gcp => t("連線會加密，並自動帶入這個執行個體的根憑證。"),
        CloudProvider::Starfleet => t("連線會加密。"),
    };
    view! {
        <Modal title=tf("匯入「{0}」", &[&instance.name]) on_close=on_close>
            <form on:submit=submit>
                <label>
                    {t("連線名稱")}
                    <input type="text" maxlength="64" required autofocus bind:value=name />
                </label>
                {if given {
                    view! {
                        <label>
                            {t("使用的身分")}
                            <select bind:value=username>
                                <option value="admin">{t("管理者")}</option>
                                <option value="application">{t("應用程式")}</option>
                                <option value="application_read_only">{t("應用程式（唯讀）")}</option>
                            </select>
                            <small>{t("帳號與密碼由服務提供，會加密後存進連線。")}</small>
                        </label>
                    }
                        .into_any()
                } else {
                    view! {
                        <div class="row">
                            <label>
                                {t("使用者")}
                                <input type="text" maxlength="63" spellcheck="false" placeholder=t("留空就用建立時的管理員") bind:value=username />
                            </label>
                            <label>
                                {t("密碼")}
                                <input type="password" autocomplete="off" maxlength="1024" placeholder=t("留空就每次連線時輸入") bind:value=password />
                            </label>
                        </div>
                    }
                        .into_any()
                }}
                <p class="muted">{encryption}</p>
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>{t("取消")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{t("匯入")}</button>
                </div>
            </form>
        </Modal>
    }
}

/// 查 pgMote 主機的 IP 並加進輸入框
#[component]
fn MyIpButton(value: RwSignal<String>, error: RwSignal<Option<ApiError>>) -> impl IntoView {
    let busy = RwSignal::new(false);
    let ask = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api::get::<CloudIp>("/api/cloud/my-ip").await {
                Ok(found) => {
                    let cidr = format!("{}/32", found.ip);
                    value.try_update(|text| {
                        if !text.contains(&cidr) {
                            let gap = if text.trim().is_empty() { "" } else { ", " };
                            *text = format!("{}{gap}{cidr}", text.trim());
                        }
                    });
                }
                Err(e) => _ = error.try_set(Some(e)),
            }
            busy.try_set(false);
        });
    };
    view! {
        <button class="btn" type="button" disabled=move || busy.get() on:click=ask>
            {t("加入 pgMote 主機的 IP")}
        </button>
    }
}

#[component]
fn AllowDialog(clouds: Clouds, account: CloudAccount, instance: CloudInstance, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let cidr = RwSignal::new(String::new());
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let url = format!("/api/cloud/accounts/{}/allow-ip", account.id);
    let place = StoredValue::new((instance.region.clone(), instance.id.clone(), instance.name.clone()));
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(None);
        let (region, instance, name) = place.get_value();
        let request = CloudAllow { region, instance, cidr: cidr.get_untracked().trim().to_owned() };
        let url = url.clone();
        spawn_local(async move {
            match api::post::<_, Empty>(&url, &request).await {
                Ok(_) => {
                    clouds.notice.try_set(Some(tf("已允許 {0} 連入「{1}」", &[&request.cidr, &name])));
                    on_close.run(());
                }
                Err(e) => {
                    error.try_set(Some(e));
                    busy.try_set(false);
                }
            }
        });
    };
    view! {
        <Modal title=tf("允許連入「{0}」", &[&instance.name]) on_close=on_close>
            <form on:submit=submit>
                <label>
                    {t("IPv4 位址或範圍")}
                    <input type="text" required autofocus spellcheck="false" placeholder="203.0.113.7/32" bind:value=cidr />
                    <small>{t("連線是從 pgMote 主機發出的，要填它對外的 IP，不是你電腦的。")}</small>
                </label>
                <MyIpButton value=cidr error=error />
                {(account.provider == CloudProvider::Aws)
                    .then(|| view! { <p class="notice warn">{t("規則加在這個執行個體的第一個安全群組；共用同一個群組的其他資源也會開放。")}</p> })}
                {(!instance.public)
                    .then(|| view! { <p class="notice warn">{t("這個執行個體沒有開放公開存取，要先到雲端主控台打開，加了位址才連得到。")}</p> })}
                <ErrorBox error=error />
                <div class="actions">
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>{t("取消")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{t("允許連入")}</button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
fn DeployForm(account: CloudAccount, on_started: Callback<Started>) -> impl IntoView {
    let provider = account.provider;
    let base = StoredValue::new(format!("/api/cloud/accounts/{}", account.id));
    let regions = RwSignal::new(Vec::<CloudChoice>::new());
    let options = RwSignal::new(None::<CloudOptions>);
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    let region = RwSignal::new(String::new());
    let version = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let class = RwSignal::new(String::new());
    let storage = RwSignal::new(String::new());
    let storage_type = RwSignal::new(String::new());
    let iops = RwSignal::new(String::new());
    let admin_user = RwSignal::new("postgres".to_owned());
    let resource_group = RwSignal::new(String::new());
    let allow = RwSignal::new(String::new());
    let high_availability = RwSignal::new(false);

    // 地區或版本換了就重查；空的地區只查地區清單
    let load = move || {
        let (place, wanted) = (region.get_untracked(), version.get_untracked());
        loading.set(true);
        error.set(None);
        let url = format!("{}/options?region={}&version={}", base.get_value(), api::enc(&place), api::enc(&wanted));
        spawn_local(async move {
            let found = api::get::<CloudOptions>(&url).await;
            let same = region.try_get_untracked().as_ref() == Some(&place) && version.try_get_untracked().as_ref() == Some(&wanted);
            if !same {
                return;
            }
            loading.set(false);
            match found {
                Ok(found) if place.is_empty() => regions.set(found.regions),
                Ok(found) => {
                    version.set(found.version.clone().unwrap_or_default());
                    let picked = class.get_untracked();
                    if !found.classes.iter().any(|known| known.id == picked) {
                        class.set(found.classes.first().map(|first| first.id.clone()).unwrap_or_default());
                    }
                    if let Some(disk) = &found.storage
                        && storage.with_untracked(String::is_empty)
                    {
                        storage.set(disk.min_gb.to_string());
                    }
                    options.set(Some(found));
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    load();

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        busy.set(true);
        error.set(None);
        let sized = options.with_untracked(|found| found.as_ref().is_some_and(|found| found.storage.is_some()));
        let request = CloudDeploy {
            region: region.get_untracked(),
            name: name.get_untracked().trim().to_owned(),
            version: version.get_untracked(),
            class: class.get_untracked(),
            storage_gb: storage.with_untracked(|text| text.trim().parse().ok()).filter(|_| sized),
            storage_type: some_text(storage_type.get_untracked()),
            iops: iops.with_untracked(|text| text.trim().parse().ok()),
            admin_user: matches!(provider, CloudProvider::Aws | CloudProvider::Azure).then(|| admin_user.get_untracked().trim().to_owned()),
            allow: allow.with_untracked(|text| text.split([',', '，', ' ', '\n']).map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned).collect()),
            high_availability: high_availability.get_untracked(),
            resource_group: (provider == CloudProvider::Azure).then(|| resource_group.get_untracked().trim().to_owned()),
        };
        spawn_local(async move {
            match api::post::<_, CloudDeployStarted>(&format!("{}/deploy", base.get_value()), &request).await {
                Ok(started) => on_started.run(Started { job: started.job.id, name: request.name, password: started.password }),
                Err(e) => {
                    error.try_set(Some(e));
                    busy.try_set(false);
                }
            }
        });
    };
    let supports_high = move || {
        let class = class.get();
        options.with(|found| found.as_ref().is_some_and(|found| found.classes.iter().any(|known| known.id == class && known.high_availability)))
    };
    Effect::new(move |_| {
        if !supports_high() {
            high_availability.set(false);
        }
    });
    let details = move |found: CloudOptions| {
        let groups = found.resource_groups.clone();
        view! {
            <div class="row">
                <label>
                    {t("名稱")}
                    <input type="text" minlength="3" maxlength="50" required spellcheck="false" placeholder="orders" bind:value=name />
                    <small>
                        {if provider == CloudProvider::Starfleet {
                            t("小寫英文或數字，英文開頭；連線也用這個名稱")
                        } else {
                            t("小寫英文、數字或連字號，英文開頭；連線也用這個名稱")
                        }}
                    </small>
                </label>
                <label>
                    {t("版本")}
                    <select
                        prop:value=move || version.get()
                        on:change=move |ev| {
                            version.set(event_target_value(&ev));
                            load();
                        }
                    >
                        {choices(found.versions.clone())}
                    </select>
                </label>
            </div>
            <label>
                {t("規格")}
                <select prop:value=move || class.get() on:change=move |ev| class.set(event_target_value(&ev))>
                    {found.classes.iter().map(|known| view! { <option value=known.id.clone()>{known.label.clone()}</option> }).collect_view()}
                </select>
            </label>
            {found
                .storage
                .map(|disk| {
                    let types = disk.types.clone();
                    view! {
                        <div class="row">
                            <label>
                                {t("磁碟大小（GB）")}
                                {if disk.sizes_gb.is_empty() {
                                    view! { <input type="number" min=disk.min_gb max=disk.max_gb required bind:value=storage /> }.into_any()
                                } else {
                                    let sizes = disk.sizes_gb.iter().map(|gb| CloudChoice { id: gb.to_string(), label: gb.to_string() }).collect();
                                    view! {
                                        <select prop:value=move || storage.get() on:change=move |ev| storage.set(event_target_value(&ev))>
                                            {choices(sizes)}
                                        </select>
                                    }
                                        .into_any()
                                }}
                            </label>
                            {(!types.is_empty())
                                .then(|| {
                                    let types = types.into_iter().map(|id| CloudChoice { label: id.clone(), id }).collect();
                                    view! {
                                        <label>
                                            {t("磁碟類型")}
                                            <select prop:value=move || storage_type.get() on:change=move |ev| storage_type.set(event_target_value(&ev))>
                                                <option value="">{t("服務預設")}</option>
                                                {choices(types)}
                                            </select>
                                        </label>
                                        <label>
                                            {t("IOPS（選填）")}
                                            <input type="number" min="100" max="256000" placeholder=t("服務預設") bind:value=iops />
                                        </label>
                                    }
                                })}
                        </div>
                    }
                })}
            <Show when=move || matches!(provider, CloudProvider::Aws | CloudProvider::Azure)>
                <label>
                    {t("管理員帳號")}
                    <input type="text" maxlength="63" required spellcheck="false" bind:value=admin_user />
                </label>
            </Show>
            {(provider == CloudProvider::Azure)
                .then(|| {
                    view! {
                        <label>
                            {t("資源群組")}
                            <input type="text" maxlength="90" required spellcheck="false" list="cloud-groups" bind:value=resource_group />
                            <datalist id="cloud-groups">{groups.into_iter().map(|name| view! { <option value=name></option> }).collect_view()}</datalist>
                            <small>{t("填不存在的名稱會建立新的")}</small>
                        </label>
                    }
                })}
            <label>
                {t("允許連入的位址（選填，用逗號分開）")}
                <input type="text" spellcheck="false" placeholder="203.0.113.7/32" bind:value=allow />
                <small>{t("留空就不開放公開存取。連線是從 pgMote 主機發出的，通常要加它的 IP。")}</small>
            </label>
            <MyIpButton value=allow error=error />
            <Show when=move || provider != CloudProvider::Starfleet>
                <label class="check cloud-high">
                    <input
                        type="checkbox"
                        disabled=move || !supports_high()
                        prop:checked=move || high_availability.get()
                        on:change=move |ev| high_availability.set(event_target_checked(&ev))
                    />
                    {move || if supports_high() { t("高可用：多一台待命，費用大約加倍") } else { t("高可用：這個規格不支援") }}
                </label>
            </Show>
            <p class="notice warn">
                {t("送出後雲端服務就開始計費。pgMote 不會刪除或修改執行個體，要停止計費請到雲端主控台。")}
            </p>
        }
    };

    view! {
        <form class="cloud-form" on:submit=submit>
            <label>
                {t("地區")}
                <select
                    required
                    prop:value=move || region.get()
                    on:change=move |ev| {
                        region.set(event_target_value(&ev));
                        version.set(String::new());
                        options.set(None);
                        if !region.with_untracked(String::is_empty) {
                            load();
                        }
                    }
                >
                    <option value="">{t("請選擇")}</option>
                    {move || choices(regions.get())}
                </select>
            </label>
            {move || options.get().map(details)}
            <Show when=move || loading.get()>
                <p class="muted" role="status">{t("讀取中…")}</p>
            </Show>
            <ErrorBox error=error />
            <Show when=move || options.with(Option::is_some)>
                <div class="actions">
                    <button class="btn primary" type="submit" disabled=move || busy.get() || loading.get()>{t("部署並開始計費")}</button>
                </div>
            </Show>
        </form>
    }
}

/// 部署進度；密碼只在這裡顯示一次
#[component]
fn StartedCard(clouds: Clouds, started: Started) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let detail = RwSignal::new(None::<JobDetail>);
    let url = StoredValue::new(format!("/api/jobs/{}", api::enc(&started.job)));
    let timer = StoredValue::new(None::<IntervalHandle>);
    let stop = move || {
        if let Some(timer) = timer.try_update_value(Option::take).flatten() {
            timer.clear();
        }
    };
    let refresh = move || {
        spawn_local(async move {
            let Some(url) = url.try_get_value() else { return };
            match api::poll::<JobDetail>(&url).await {
                Ok(found) => {
                    if found.job.status != "running" {
                        stop();
                        ws.reload_connections();
                    }
                    detail.try_set(Some(found));
                }
                Err(_) => stop(),
            }
        });
    };
    refresh();
    timer.set_value(set_interval_with_handle(refresh, std::time::Duration::from_secs(2)).ok());
    on_cleanup(stop);
    let job = started.job.clone();
    let close = move |_| clouds.started.update(|list| list.retain(|known| known.job != job));
    let password = StoredValue::new(started.password.clone());
    let state = move || detail.with(|found| found.as_ref().map(|found| found.job.status.clone()));

    view! {
        <section class="panel cloud-deployed" aria-live="polite">
            <div class="panel-head">
                <h2>{tf("部署「{0}」", &[&started.name])}</h2>
                {move || match state().as_deref() {
                    Some("succeeded") => view! { <span class="tag ok">{t("完成")}</span> }.into_any(),
                    Some("failed") => view! { <span class="tag fail">{t("失敗")}</span> }.into_any(),
                    Some("cancelled") => view! { <span class="tag plain">{t("已終止")}</span> }.into_any(),
                    _ => view! { <span class="tag info">{t("建立中，通常要 5 到 15 分鐘")}</span> }.into_any(),
                }}
                <span class="spacer"></span>
                <button class="btn small" on:click=move |_| navigate("/jobs")>{t("看背景程序")}</button>
                <button class="btn small" on:click=close>{t("關閉")}</button>
            </div>
            <Show when=move || password.with_value(Option::is_some)>
                <div class="notice warn">
                    <p>{t("管理員密碼只顯示這一次，關閉或離開這一頁就看不到了。完成後的連線會存著同一組密碼。")}</p>
                    <p class="rule-line">
                        <code>{password.get_value()}</code>
                        <button class="btn small" on:click=move |_| copy_text(&password.get_value().unwrap_or_default())>{t("複製")}</button>
                    </p>
                </div>
            </Show>
            {move || {
                detail
                    .get()
                    .map(|found| {
                        view! {
                            {found.job.error.as_deref().map(|text| view! { <p class="notice fail">{server_text(text)}</p> })}
                            <ul class="steps">{found.output.iter().map(|line| view! { <li>{server_text(line)}</li> }).collect_view()}</ul>
                        }
                    })
            }}
            <Show when=move || state().as_deref() == Some("running")>
                <p class="muted">{t("登出會停止等待並且不會建立連線，雲端上的建立不受影響。")}</p>
            </Show>
        </section>
    }
}
