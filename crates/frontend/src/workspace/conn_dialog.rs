//! 連線設定對話框：新增、編輯、臨時連線、測試

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CONNECTION_COLORS, ConnectionExtra, ConnectionInfo, ConnectionInput, ConnectionMeta, GroupInfo, GroupWrite,
    LinkInfo, OpenLinkRequest, Permission, TestRequest, TestResult,
};

use super::{
    Ws,
    ssh_section::{SshErrorBox, SshSection},
};
use crate::{
    api,
    ctx::can,
    ui::{DiagnosisView, Modal},
};

#[derive(Clone)]
pub enum Mode {
    New,
    Temp,
    Edit(ConnectionInfo),
    /// 編輯並直接打開 SSH 區塊，附上開啟連線時的錯誤
    Ssh(ConnectionInfo, Option<ApiError>),
}

/// 連線的位置；主機由服務檔提供時顯示服務名稱
pub fn place(info: &ConnectionInfo) -> String {
    match &info.extra.service_name {
        Some(service) if info.host.is_empty() => tf("服務 {0}", &[service]),
        // 別人共用的連線，還沒填自己的帳號
        _ if info.username.is_empty() => format!("{}:{}/{}", info.host, info.port, info.database),
        _ => format!("{}@{}:{}/{}", info.username, info.host, info.port, info.database),
    }
}

/// 連線顏色的名稱
pub fn color_label(color: &str) -> &'static str {
    match color {
        "red" => t("紅"),
        "orange" => t("橙"),
        "yellow" => t("黃"),
        "green" => t("綠"),
        "teal" => t("藍綠"),
        "blue" => t("藍"),
        "pink" => t("粉紅"),
        _ => t("灰"),
    }
}

/// 分組選單裡「新增分組」的值
const NEW_GROUP: &str = "new";

const SSL_MODES: [(&str, &str); 5] = [
    ("verify-full", "verify-full：加密，驗證憑證與主機名稱"),
    ("verify-ca", "verify-ca：加密，只驗證憑證鏈"),
    ("require", "require：加密，不驗證憑證"),
    ("prefer", "prefer：伺服器支援才加密"),
    ("disable", "disable：不加密"),
];

fn is_local(host: &str) -> bool {
    host.starts_with('/') || host == "localhost" || host == "127.0.0.1" || host == "::1"
}

#[component]
pub fn ConnectionDialog(
    mode: Mode,
    #[prop(into)] on_close: Callback<()>,
    /// 儲存成功；臨時連線時帶回開好的 link
    #[prop(into)]
    on_done: Callback<Option<LinkInfo>>,
    /// 儲存後接著設定 SSH
    #[prop(into)]
    on_ssh: Callback<ConnectionInfo>,
) -> impl IntoView {
    let (existing, ssh_open, ssh_error) = match &mode {
        Mode::Edit(info) => (Some(info.clone()), false, None),
        Mode::Ssh(info, error) => (Some(info.clone()), true, error.clone()),
        _ => (None, false, None),
    };
    let is_temp = matches!(mode, Mode::Temp);
    let edit_id = existing.as_ref().map(|info| info.id);
    let had_key = existing.as_ref().is_some_and(|info| info.has_client_cert);
    let had_password = existing.as_ref().is_some_and(|info| info.password_mode == "stored");
    let init = |pick: fn(&ConnectionInfo) -> String, fallback: &str| {
        RwSignal::new(existing.as_ref().map(pick).unwrap_or_else(|| fallback.to_owned()))
    };

    let name = init(|i| i.name.clone(), "");
    let host = init(|i| i.host.clone(), "localhost");
    let port = init(|i| if i.port == 0 { String::new() } else { i.port.to_string() }, "5432");
    let database = init(|i| i.database.clone(), "postgres");
    let username = init(|i| i.username.clone(), "postgres");
    let password_mode = init(|i| i.password_mode.clone(), if is_temp { "prompt" } else { "stored" });
    let password = RwSignal::new(String::new());
    let passfile = init(|i| i.passfile_path.clone().unwrap_or_default(), "");
    let ssl_mode = init(|i| i.ssl_mode.clone(), "prefer");
    let root_cert = init(|i| i.ssl_root_cert.clone().unwrap_or_default(), "");
    let client_cert = init(|i| i.ssl_client_cert.clone().unwrap_or_default(), "");
    let client_key = RwSignal::new(String::new());
    let service_file = init(|i| i.extra.service_file.clone().unwrap_or_default(), "");
    let service_name = init(|i| i.extra.service_name.clone().unwrap_or_default(), "");
    let timeout = init(|i| i.extra.connect_timeout.map(|s| s.to_string()).unwrap_or_default(), "");
    let role = init(|i| i.extra.role.clone().unwrap_or_default(), "");
    let params = init(|i| i.extra.params.join("\n"), "");
    let on_connect_sql = init(|i| i.extra.on_connect_sql.clone().unwrap_or_default(), "");
    let ws = expect_context::<Ws>();
    let group = init(|i| i.meta.group_id.map(|id| id.to_string()).unwrap_or_default(), "");
    let new_group = RwSignal::new(String::new());
    let tags = init(|i| i.meta.tags.join(", "), "");
    let color = init(|i| i.meta.color.clone().unwrap_or_default(), "");
    let meta_open = existing.as_ref().is_some_and(|i| i.meta != ConnectionMeta::default());
    let extra_open = existing.as_ref().is_some_and(|i| i.extra != ConnectionExtra::default());
    // 沒有權限就不提供主機上的檔案；原本就用到的仍要顯示，才看得懂這條連線的設定
    let host_files = can(Permission::HostFiles);
    let show_passfile = host_files || existing.as_ref().is_some_and(|i| i.password_mode == "passfile");
    let show_service = host_files || existing.as_ref().is_some_and(|i| i.extra.service_name.is_some());
    // 填了服務檔，主機等欄位就可以留空
    let has_service = move || !service_name.with(|name| name.trim().is_empty());

    let error = RwSignal::new(None::<ApiError>);
    let test_result = RwSignal::new(None::<TestResult>);
    let busy = RwSignal::new(false);

    let optional = |signal: RwSignal<String>| Some(signal.get_untracked()).filter(|text| !text.trim().is_empty());
    let build = move || ConnectionInput {
        name: name.get_untracked(),
        host: host.get_untracked(),
        port: port.get_untracked().trim().parse().unwrap_or(0),
        database: database.get_untracked(),
        username: username.get_untracked(),
        password_mode: password_mode.get_untracked(),
        password: Some(password.get_untracked()).filter(|text| !text.is_empty()),
        passfile_path: optional(passfile),
        ssl_mode: ssl_mode.get_untracked(),
        ssl_root_cert: optional(root_cert),
        ssl_client_cert: optional(client_cert),
        ssl_client_key: optional(client_key),
        extra: ConnectionExtra {
            service_file: optional(service_file),
            service_name: optional(service_name),
            // 填了不是數字的內容時送出 0，由伺服器回報範圍錯誤
            connect_timeout: optional(timeout).map(|text| text.trim().parse().unwrap_or(0)),
            role: optional(role),
            params: params.with_untracked(|text| {
                text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
            }),
            on_connect_sql: optional(on_connect_sql),
        },
        meta: ConnectionMeta {
            group_id: group.with_untracked(|id| id.parse().ok()),
            tags: tags.with_untracked(|text| {
                text.split([',', '，', '、']).map(str::trim).filter(|tag| !tag.is_empty()).map(str::to_owned).collect()
            }),
            color: optional(color),
        },
    };

    let run_test = move |_| {
        let input = build();
        let stored = had_password && input.password_mode == "stored";
        if input.password_mode != "passfile" && input.password.is_none() && !stored {
            error.set(Some(ApiError {
                code: "need_password".into(),
                message: t("請先輸入密碼再測試").into(),
                ..ApiError::default()
            }));
            return;
        }
        busy.set(true);
        error.set(None);
        test_result.set(None);
        let request = TestRequest { connection_id: edit_id, password: None, params: Some(input) };
        spawn_local(async move {
            match api::post::<_, TestResult>("/api/connections/test", &request).await {
                Ok(result) => test_result.set(Some(result)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let then_ssh = RwSignal::new(false);
    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let then_ssh = then_ssh.try_update(std::mem::take).unwrap_or(false);
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            if group.with_untracked(|id| id == NEW_GROUP) {
                let body = GroupWrite { name: new_group.get_untracked() };
                match api::post::<_, GroupInfo>("/api/groups", &body).await {
                    // 之後儲存失敗再按一次，會用已經建好的這個分組
                    Ok(made) => {
                        ws.groups.update(|groups| groups.push(made.clone()));
                        group.set(made.id.to_string());
                    }
                    Err(e) => {
                        error.set(Some(e));
                        busy.set(false);
                        return;
                    }
                }
                ws.reload_groups();
            }
            let input = build();
            let result = if is_temp {
                let request = OpenLinkRequest { temporary: Some(input), ..OpenLinkRequest::default() };
                api::post::<_, LinkInfo>("/api/links", &request).await.map(Some)
            } else if let Some(id) = edit_id {
                api::put::<_, ConnectionInfo>(&format!("/api/connections/{id}"), &input).await.map(|_| None)
            } else {
                match api::post::<_, ConnectionInfo>("/api/connections", &input).await {
                    Ok(info) if then_ssh => {
                        let _ = on_ssh.try_run(info);
                        return;
                    }
                    other => other.map(|_| None),
                }
            };
            busy.set(false);
            match result {
                Ok(link) => {
                    let _ = on_done.try_run(link);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    let title = match &mode {
        Mode::New => t("新增連線"),
        Mode::Temp => t("臨時連線"),
        Mode::Edit(_) | Mode::Ssh(..) => t("編輯連線"),
    };
    // 主機由服務檔提供時還不知道是不是本機
    let unknown_host = move || has_service() && host.get().trim().is_empty();
    let downgraded = move || ssl_mode.get() != "verify-full" && !unknown_host() && !is_local(host.get().trim());

    view! {
        <Modal title=title on_close=on_close>
            <form on:submit=submit>
                <Show when=move || is_temp>
                    <p class="notice info">{t("臨時連線不會儲存，帳密只留在記憶體，關閉連線或登出後消失。")}</p>
                </Show>
                <label>
                    {t("名稱")}
                    <input type="text" maxlength="64" required autofocus bind:value=name />
                </label>
                <div class="row">
                    <label>
                        {t("主機")}
                        <input type="text" required=move || !has_service() spellcheck="false" bind:value=host />
                    </label>
                    <label class="narrow">
                        {t("埠號")}
                        <input type="number" min="1" max="65535" required=move || !has_service() bind:value=port />
                    </label>
                </div>
                <div class="row">
                    <label>
                        {t("資料庫")}
                        <input type="text" required=move || !has_service() spellcheck="false" bind:value=database />
                    </label>
                    <label>
                        {t("使用者")}
                        <input type="text" required=move || !has_service() spellcheck="false" bind:value=username />
                    </label>
                </div>
                <Show when=has_service>
                    <p class="notice info">{t("已指定服務檔：上面留空的欄位由服務檔補上，有填的以這裡為準。")}</p>
                </Show>
                <Show when=move || !is_temp>
                    <label>
                        {t("密碼的處理方式")}
                        <select bind:value=password_mode>
                            <option value="stored">{t("加密後儲存")}</option>
                            <option value="prompt">{t("不儲存，每次連線時輸入")}</option>
                            {show_passfile.then(|| view! { <option value="passfile">{t("從密碼檔讀取")}</option> })}
                        </select>
                    </label>
                </Show>
                <Show when=move || password_mode.get() != "passfile">
                    <label>
                        {t("密碼")}
                        <input type="password" autocomplete="off" maxlength="1024" bind:value=password />
                        <Show when=move || had_password && password_mode.get() == "stored">
                            <small>{t("留空表示沿用已儲存的密碼。")}</small>
                        </Show>
                        <Show when=move || !is_temp && password_mode.get() == "prompt">
                            <small>{t("這裡輸入的密碼只用來測試連線，不會儲存。")}</small>
                        </Show>
                    </label>
                </Show>
                <Show when=move || password_mode.get() == "passfile">
                    <label>
                        {t("密碼檔路徑")}
                        <input type="text" spellcheck="false" placeholder="/home/pgmote/.pgpass" bind:value=passfile />
                        <small>
                            {t("pgMote 所在主機上的絕對路徑，格式同 PostgreSQL 的密碼檔。")}
                            <Show when=has_service>{t("服務檔裡有寫密碼時可以留空。")}</Show>
                        </small>
                    </label>
                </Show>
                <label>
                    {t("TLS 模式")}
                    <select bind:value=ssl_mode>
                        {SSL_MODES.iter().map(|(value, label)| view! { <option value=*value>{t(label)}</option> }).collect_view()}
                    </select>
                </label>
                <Show when=downgraded>
                    <p class="notice warn">{t("這個主機不是本機，且沒有完整驗證伺服器憑證：連線可能被竊聽或冒充。")}</p>
                </Show>
                <Show when=move || unknown_host() && ssl_mode.get() != "verify-full">
                    <p class="notice warn">{t("主機由服務檔決定：如果不是本機，請選 verify-full，否則連線可能被竊聽或冒充。")}</p>
                </Show>
                {(!is_temp).then(|| view! {
                    <details class="advanced" data-tour-node="conn-meta" open=meta_open>
                        <summary>{t("分組、標籤與顏色（選填）")}</summary>
                        <div class="row">
                            <label>
                                {t("分組")}
                                <select bind:value=group>
                                    <option value="">{t("未分組")}</option>
                                    {move || {
                                        let current = group.get_untracked();
                                        ws.groups
                                            .get()
                                            .into_iter()
                                            .map(|item| {
                                                let id = item.id.to_string();
                                                let chosen = id == current;
                                                view! { <option value=id selected=chosen>{item.name}</option> }
                                            })
                                            .collect_view()
                                    }}
                                    <option value=NEW_GROUP>{t("新增分組…")}</option>
                                </select>
                            </label>
                            <Show when=move || group.with(|id| id == NEW_GROUP)>
                                <label>
                                    {t("分組名稱")}
                                    <input type="text" maxlength="64" required bind:value=new_group />
                                </label>
                            </Show>
                        </div>
                        <label>
                            {t("標籤，用逗號分開")}
                            <input type="text" spellcheck="false" placeholder=t("例如：正式, 訂單") bind:value=tags />
                        </label>
                        <fieldset class="color-pick">
                            <legend>{t("顏色")}</legend>
                            <label class="inline">
                                <input type="radio" name="conn-color" prop:checked=move || color.with(String::is_empty) on:change=move |_| color.set(String::new()) />
                                {t("不標示")}
                            </label>
                            {CONNECTION_COLORS
                                .iter()
                                .map(|(value, _)| {
                                    view! {
                                        <label class="inline">
                                            <input
                                                type="radio"
                                                name="conn-color"
                                                prop:checked=move || color.with(|color| color == value)
                                                on:change=move |_| color.set((*value).to_owned())
                                            />
                                            <span class=format!("swatch mark-{value}")></span>
                                            {color_label(value)}
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </fieldset>
                        <p class="muted small">{t("顏色會顯示在連線清單與它的每個分頁上，適合用來分辨正式環境。")}</p>
                    </details>
                })}
                <details class="advanced">
                    <summary>{t("憑證（選填）")}</summary>
                    <label>
                        {t("根憑證（PEM）")}
                        <textarea rows="3" spellcheck="false" placeholder=t("留空則使用內建的公開信任根") bind:value=root_cert></textarea>
                    </label>
                    <label>
                        {t("用戶端憑證（PEM）")}
                        <textarea rows="3" spellcheck="false" bind:value=client_cert></textarea>
                    </label>
                    <label>
                        {t("用戶端私鑰（PEM）")}
                        <textarea
                            rows="3"
                            spellcheck="false"
                            placeholder=if had_key { t("留空表示沿用已儲存的私鑰") } else { "" }
                            bind:value=client_key
                        ></textarea>
                        <small>{t("私鑰加密後儲存，之後不會再顯示。")}</small>
                    </label>
                </details>
                <details class="advanced" data-tour-node="conn-extra" open=extra_open>
                    <summary>{t("進階參數（選填）")}</summary>
                    {show_service.then(|| view! {
                        <div class="row">
                            <label>
                                {t("服務檔路徑")}
                                <input type="text" spellcheck="false" placeholder="/home/pgmote/.pg_service.conf" bind:value=service_file />
                            </label>
                            <label>
                                {t("服務名稱")}
                                <input type="text" spellcheck="false" maxlength="200" bind:value=service_name />
                            </label>
                        </div>
                        <p class="muted small">{t("服務檔是 pgMote 所在主機上的檔案，把主機、資料庫、使用者寫在同一段，多套工具共用。")}</p>
                    })}
                    <div class="row">
                        <label>
                            {t("連入後切換成這個角色")}
                            <input type="text" spellcheck="false" maxlength="63" bind:value=role />
                        </label>
                        <label>
                            {t("連線逾時（秒）")}
                            <input type="number" min="1" max="300" placeholder="15" bind:value=timeout />
                        </label>
                    </div>
                    <label>
                        {t("連入後設定的參數，每行一個 名稱=值")}
                        <textarea rows="3" spellcheck="false" placeholder="statement_timeout=30s" bind:value=params></textarea>
                    </label>
                    <label>
                        {t("連入後執行的語句")}
                        <textarea rows="3" spellcheck="false" placeholder="SET search_path TO app" bind:value=on_connect_sql></textarea>
                        <small>{t("每條新連線建立後執行一次，失敗就不連入。")}</small>
                    </label>
                </details>
                {match edit_id {
                    Some(id) => view! { <SshSection id=id open=ssh_open failure=ssh_error /> }.into_any(),
                    None if !is_temp => {
                        view! {
                            <details class="advanced ssh-section">
                                <summary>{t("SSH（通道與遠端設定檔）")}</summary>
                                <p class="muted small">
                                    {t("資料庫只開放內部網路時，經由 SSH 主機連進去。要先儲存這條連線，才能設定 SSH 並核對主機指紋。")}
                                </p>
                                <div class="actions">
                                    <button class="btn" type="submit" disabled=move || busy.get() on:click=move |_| then_ssh.set(true)>
                                        {t("儲存並設定 SSH")}
                                    </button>
                                </div>
                            </details>
                        }
                            .into_any()
                    }
                    None => ().into_any(),
                }}
                <SshErrorBox error=error />
                {move || {
                    test_result
                        .get()
                        .map(|result| match result.diagnosis {
                            Some(diagnosis) => view! { <DiagnosisView diagnosis=diagnosis /> }.into_any(),
                            None => {
                                let tls = if result.tls == Some(true) { t("已加密") } else { t("未加密") };
                                view! {
                                    <p class="notice ok">
                                        {tf("連線成功。PostgreSQL {0}，{1}。", &[&result.server_version.unwrap_or_default(), &tls])}
                                    </p>
                                }
                                    .into_any()
                            }
                        })
                }}
                <div class="actions">
                    <button class="btn" type="button" disabled=move || busy.get() on:click=run_test>
                        {t("測試連線")}
                    </button>
                    <span class="spacer"></span>
                    <button class="btn" type="button" on:click=move |_| on_close.run(())>
                        {t("取消")}
                    </button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>
                        {if is_temp { t("開始連線") } else { t("儲存") }}
                    </button>
                </div>
            </form>
        </Modal>
    }
}
