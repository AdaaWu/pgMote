//! 建立精靈：資料表、檢視、索引、函式、schema、資料庫

use crate::i18n::{t, tf};
use crate::icons::Icon;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, CreateApplied, CreateColumn, CreatePreview, CreateRequest, Items, ObjectItem, RoleItem, RowsRequest,
    SchemaItem, TableRows,
};

use super::{
    ObjectRef, Ws,
    ops_view::{CREATE_DATABASE, CREATE_FUNCTION, CREATE_VIEW, OpForm},
};
use crate::{
    api,
    edb::{EdbCreate, is_edb},
    ui::{ErrorBox, when_settled},
};

pub const TYPES: [&str; 14] = [
    "bigint",
    "integer",
    "smallint",
    "numeric(12,2)",
    "text",
    "varchar(255)",
    "boolean",
    "date",
    "timestamptz",
    "uuid",
    "jsonb",
    "bytea",
    "double precision",
    "text[]",
];

/// 表單上的一個欄位
#[derive(Clone, Copy)]
struct ColumnForm {
    id: usize,
    name: RwSignal<String>,
    type_name: RwSignal<String>,
    nullable: RwSignal<bool>,
    default: RwSignal<String>,
    primary_key: RwSignal<bool>,
    identity: RwSignal<bool>,
}

impl ColumnForm {
    fn new(id: usize, name: &str, type_name: &str, key: bool) -> Self {
        Self {
            id,
            name: RwSignal::new(name.into()),
            type_name: RwSignal::new(type_name.into()),
            nullable: RwSignal::new(!key),
            default: RwSignal::new(String::new()),
            primary_key: RwSignal::new(key),
            identity: RwSignal::new(key),
        }
    }

    fn value(&self) -> CreateColumn {
        let default = self.default.get();
        CreateColumn {
            name: self.name.get(),
            type_name: self.type_name.get(),
            nullable: self.nullable.get(),
            default: (!default.trim().is_empty()).then_some(default),
            primary_key: self.primary_key.get(),
            identity: self.identity.get(),
        }
    }
}

fn checkbox(label: &'static str, value: RwSignal<bool>) -> impl IntoView {
    view! {
        <label class="check">
            <input type="checkbox" prop:checked=move || value.get() on:change=move |e| value.set(event_target_checked(&e)) />
            {label}
        </label>
    }
}

#[component]
pub fn CreateView(link_id: String, link_name: String, database: String) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let base = StoredValue::new(format!("/api/links/{}/db/{}", api::enc(&link_id), api::enc(&database)));
    let place = StoredValue::new((link_id.clone(), link_name.clone(), database.clone()));
    let roles_url = format!("/api/links/{}/roles", api::enc(&link_id));
    let kind = RwSignal::new("table".to_owned());
    let schemas = RwSignal::new(Vec::<SchemaItem>::new());
    let roles = RwSignal::new(Vec::<RoleItem>::new());
    let schema = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let next_id = StoredValue::new(1_usize);
    let columns = RwSignal::new(vec![ColumnForm::new(0, "id", "bigint", true)]);
    // 最後一列固定留白，填了名稱就再長一列；新的一列歸元件持有，效果重跑時才不會被回收
    let holder = StoredValue::new(Owner::current());
    Effect::new(move |_| {
        let full = columns.with(|list| list.last().is_none_or(|last| last.name.with(|name| !name.trim().is_empty())));
        if full {
            let id = next_id.get_value();
            next_id.set_value(id + 1);
            let blank = || ColumnForm::new(id, "", "text", false);
            let blank = holder.with_value(|holder| holder.as_ref().map_or_else(blank, |holder| holder.with(blank)));
            columns.update(|list| list.push(blank));
        }
    });
    let tables = RwSignal::new(Vec::<ObjectItem>::new());
    let table = RwSignal::new(String::new());
    let table_columns = RwSignal::new(Vec::<String>::new());
    let index_columns = RwSignal::new(Vec::<String>::new());
    let unique = RwSignal::new(false);
    let concurrently = RwSignal::new(false);
    let method = RwSignal::new("btree".to_owned());
    let owner = RwSignal::new(String::new());
    let preview = RwSignal::new(None::<String>);
    let created = RwSignal::new(None::<CreateApplied>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);

    spawn_local(async move {
        if let Ok(found) = api::get::<Items<SchemaItem>>(&format!("{}/schemas", base.get_value())).await {
            let usable = || found.items.iter().filter(|s| !s.is_system);
            let first = usable().find(|s| s.name == "public").or(usable().next()).map(|s| s.name.clone()).unwrap_or_default();
            schemas.set(found.items);
            schema.set(first);
        }
        if let Ok(found) = api::get::<Items<RoleItem>>(&roles_url).await {
            roles.set(found.items);
        }
    });

    // 選了 schema 就列出它的資料表
    Effect::new(move |_| {
        let picked = schema.get();
        let Some(oid) = schemas.with(|list| list.iter().find(|s| s.name == picked).map(|s| s.oid)) else { return };
        spawn_local(async move {
            let url = format!("{}/schemas/{oid}/objects?kind=table", base.get_value());
            if let Ok(found) = api::get::<Items<ObjectItem>>(&url).await {
                table.set(found.items.first().map(|t| t.name.clone()).unwrap_or_default());
                tables.set(found.items);
            }
        });
    });
    // 選了資料表就讀出它的欄位
    Effect::new(move |_| {
        let picked = table.get();
        index_columns.set(Vec::new());
        let Some(oid) = tables.with(|list| list.iter().find(|t| t.name == picked).map(|t| t.oid)) else {
            table_columns.set(Vec::new());
            return;
        };
        spawn_local(async move {
            let url = format!("{}/tables/{oid}/rows", base.get_value());
            let request = RowsRequest { offset: 0, limit: 1, sort: Vec::new(), filters: Vec::new() };
            if let Ok(found) = api::post::<_, TableRows>(&url, &request).await {
                table_columns.set(found.columns.into_iter().map(|c| c.name).collect());
            }
        });
    });

    let request = move || {
        let kind = kind.get();
        CreateRequest {
            schema: (kind != "schema").then(|| schema.get()),
            name: name.get(),
            columns: if kind == "table" {
                columns.get().iter().map(ColumnForm::value).filter(|column| !column.name.trim().is_empty()).collect()
            } else {
                Vec::new()
            },
            table: (kind == "index").then(|| table.get()),
            index_columns: if kind == "index" { index_columns.get() } else { Vec::new() },
            unique: kind == "index" && unique.get(),
            method: (kind == "index").then(|| method.get()),
            concurrently: kind == "index" && concurrently.get(),
            owner: (kind == "schema").then(|| owner.get()).filter(|o| !o.is_empty()),
            kind,
        }
    };
    // 換種類時清掉上一次的結果
    Effect::new(move |_| {
        kind.track();
        created.set(None);
        error.set(None);
    });
    // 表單一改，舊的預覽就失效
    let by_form = move || matches!(kind.get().as_str(), "view" | "function" | "database") || is_edb(&kind.get());
    // 較早送出的預覽回來時丟棄
    let version = StoredValue::new(0u32);
    Effect::new(move |_| {
        request();
        version.update_value(|n| *n += 1);
        preview.set(None);
    });

    let run_preview = move |by_hand: bool| {
        let body = untrack(request);
        if by_hand {
            busy.set(true);
        }
        let asked = version.get_value();
        spawn_local(async move {
            let found = api::post::<_, CreatePreview>(&format!("{}/create/preview", base.get_value()), &body).await;
            if by_hand {
                busy.try_set(false);
            }
            if version.try_get_value() != Some(asked) {
                return;
            }
            match found {
                Ok(found) => {
                    error.set(None);
                    created.set(None);
                    preview.set(Some(found.sql));
                }
                Err(e) if by_hand => error.set(Some(e)),
                Err(_) => {}
            }
        });
    };
    let do_preview = move |_| {
        error.set(None);
        created.set(None);
        run_preview(true);
    };
    // 有名稱時，停手就直接看到語句
    when_settled(
        move || {
            request();
        },
        move || {
            if !untrack(|| name.with(|name| name.trim().is_empty()) || by_form()) {
                run_preview(false);
            }
        },
    );
    let do_apply = move |_| {
        let body = request();
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, CreateApplied>(&format!("{}/create/apply", base.get_value()), &body).await {
                Ok(done) => {
                    ws.touch(&place.with_value(|p| p.0.clone()));
                    created.set(Some(done));
                    name.set(String::new());
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    // 檢視與函式建在選中的 schema，資料庫不屬於任何 schema
    let container = Signal::derive(move || {
        let (link_id, link_name, db) = place.get_value();
        let in_database = kind.get() == "database";
        let picked = schemas.with(|list| list.iter().find(|s| s.name == schema.get()).map(|s| (s.oid, s.name.clone())));
        let (oid, name) = picked.filter(|_| !in_database).unwrap_or_else(|| (0, db.clone()));
        ObjectRef { link_id, link_name, db, kind: if in_database { "database" } else { "schema" }.into(), oid, name }
    });
    let epas = move || place.with_value(|(id, ..)| ws.links.with(|links| links.iter().any(|link| link.id == *id && link.epas)));
    let kind_button = move |value: &'static str, label: &'static str| {
        view! {
            <button class="nav-btn" data-tour-node=format!("create-kind-{value}") class:active=move || kind.get() == value on:click=move |_| kind.set(value.into())>
                {label}
            </button>
        }
    };
    let schema_select = move || {
        view! {
            <label class="field">
                <span>"Schema"</span>
                <select prop:value=move || schema.get() on:change=move |e| schema.set(event_target_value(&e))>
                    {move || {
                        schemas
                            .get()
                            .into_iter()
                            .map(|s| view! { <option value=s.name.clone() selected=s.name == schema.get_untracked()>{s.name.clone()}</option> })
                            .collect_view()
                    }}
                </select>
            </label>
        }
    };

    view! {
        <section class="create-view" data-tour="create-view">
            <header class="object-head">
                <span class="object-icon"><Icon name="create" /></span>
                <div class="object-title">
                    <h1>{t("建立物件")}</h1>
                    <p class="muted">{link_name} " · " {database}</p>
                </div>
            </header>
            <nav class="subtabs" data-tour="create-kinds">
                {kind_button("table", t("資料表"))} {kind_button("view", t("檢視"))} {kind_button("index", t("索引"))}
                {kind_button("function", t("函式"))} {kind_button("schema", "Schema")} {kind_button("database", t("資料庫"))}
                <Show when=epas>
                    {kind_button("package", "Package")} {kind_button("synonym", "Synonym")}
                    {kind_button("compound_trigger", "Compound Trigger")} {kind_button("resource_group", t("資源群組"))}
                </Show>
            </nav>
            <div class="create-form">
                <Show when=move || !matches!(kind.get().as_str(), "schema" | "database" | "resource_group")>{schema_select}</Show>
                <Show when=move || matches!(kind.get().as_str(), "index" | "compound_trigger")>
                    <label class="field">
                        <span>{t("資料表")}</span>
                        <select prop:value=move || table.get() on:change=move |e| table.set(event_target_value(&e))>
                            {move || {
                                tables
                                    .get()
                                    .into_iter()
                                    .map(|t| view! { <option value=t.name.clone() selected=t.name == table.get_untracked()>{t.name.clone()}</option> })
                                    .collect_view()
                            }}
                        </select>
                    </label>
                </Show>
                <label class="field" class:hidden=by_form>
                    <span>{t("名稱")}</span>
                    <input
                        class="mono"
                        prop:value=move || name.get()
                        on:input=move |e| name.set(event_target_value(&e))
                        placeholder=move || match kind.get().as_str() {
                            "index" => t("例如 orders_customer_id_idx"),
                            "schema" => t("例如 reporting"),
                            _ => t("例如 invoices"),
                        }
                    />
                </label>
                <Show when=move || kind.get() == "schema">
                    <label class="field" data-tour="create-schema-owner">
                        <span>{t("擁有者（可不填）")}</span>
                        <input
                            class="mono"
                            list="create-roles"
                            prop:value=move || owner.get()
                            on:input=move |e| owner.set(event_target_value(&e))
                        />
                        <datalist id="create-roles">
                            {move || roles.get().into_iter().map(|r| view! { <option value=r.name></option> }).collect_view()}
                        </datalist>
                    </label>
                </Show>
            </div>

            <Show when=move || kind.get() == "table">
                <datalist id="create-types">
                    {TYPES.iter().map(|t| view! { <option value=*t></option> }).collect_view()}
                </datalist>
                <div class="table-wrap" data-tour="create-columns">
                    <table class="data create-columns">
                        <thead>
                            <tr>
                                <th>{t("欄位名稱")}</th>
                                <th>{t("型別")}</th>
                                <th>{t("可為 NULL")}</th>
                                <th>{t("預設值（SQL 運算式）")}</th>
                                <th>{t("主鍵")}</th>
                                <th>{t("自動編號")}</th>
                                <th></th>
                            </tr>
                        </thead>
                        <tbody>
                            <For each=move || columns.get() key=|c| c.id let:column>
                                <tr>
                                    <td>
                                        <input
                                            class="mono"
                                            aria-label=t("欄位名稱")
                                            placeholder=t("新欄位")
                                            prop:value=move || column.name.get()
                                            on:input=move |e| column.name.set(event_target_value(&e))
                                        />
                                    </td>
                                    <td>
                                        <input
                                            class="mono"
                                            aria-label=t("型別")
                                            list="create-types"
                                            prop:value=move || column.type_name.get()
                                            on:input=move |e| column.type_name.set(event_target_value(&e))
                                        />
                                    </td>
                                    <td>{checkbox("", column.nullable)}</td>
                                    <td>
                                        <input
                                            class="mono"
                                            aria-label=t("預設值")
                                            placeholder=t("例如 now()")
                                            prop:value=move || column.default.get()
                                            on:input=move |e| column.default.set(event_target_value(&e))
                                        />
                                    </td>
                                    <td>{checkbox("", column.primary_key)}</td>
                                    <td>{checkbox("", column.identity)}</td>
                                    <td>
                                        <button
                                            class="btn tiny ghost"
                                            class:hidden=move || column.name.with(|name| name.trim().is_empty())
                                            title=t("移除這個欄位")
                                            on:click=move |_| columns.update(|list| list.retain(|c| c.id != column.id))
                                        >
                                            {t("移除")}
                                        </button>
                                    </td>
                                </tr>
                            </For>
                        </tbody>
                    </table>
                </div>
            </Show>

            <Show when=move || kind.get() == "index">
                <p class="muted small">{t("依點選順序組成索引欄位")}</p>
                <div class="index-columns" data-tour="create-index-cols">
                    {move || {
                        table_columns
                            .get()
                            .into_iter()
                            .map(|c| {
                                let name = StoredValue::new(c.clone());
                                let position = move || {
                                    index_columns
                                        .with(|list| name.with_value(|n| list.iter().position(|x| x == n).map(|p| p + 1)))
                                };
                                let toggle = c.clone();
                                view! {
                                    <button
                                        class="chip pick"
                                        class:active=move || position().is_some()
                                        on:click=move |_| {
                                            index_columns
                                                .update(|list| {
                                                    match list.iter().position(|x| *x == toggle) {
                                                        Some(at) => {
                                                            list.remove(at);
                                                        }
                                                        None => list.push(toggle.clone()),
                                                    }
                                                })
                                        }
                                    >
                                        {move || position().map(|p| format!("{p}. ")).unwrap_or_default()}
                                        <span class="mono">{c.clone()}</span>
                                    </button>
                                }
                            })
                            .collect_view()
                    }}
                </div>
                <div class="create-form">
                    <p class="muted wide">{t("要用運算式、條件或附帶欄位時，開啟資料表的「操作」，選「建立索引」。")}</p>
                    {checkbox(t("唯一（UNIQUE）"), unique)}
                    {checkbox(t("不鎖表建立（CONCURRENTLY）"), concurrently)}
                    <label class="field">
                        <span>{t("索引方法")}</span>
                        <select prop:value=move || method.get() on:change=move |e| method.set(event_target_value(&e))>
                            {["btree", "hash", "gist", "gin", "brin", "spgist"]
                                .iter()
                                .map(|m| view! { <option value=*m>{*m}</option> })
                                .collect_view()}
                        </select>
                    </label>
                </div>
            </Show>

            {move || {
                let op = match kind.get().as_str() {
                    "view" => &CREATE_VIEW,
                    "function" => &CREATE_FUNCTION,
                    "database" => &CREATE_DATABASE,
                    _ => return None,
                };
                Some(view! { <OpForm op=op object=container column=None on_done=Callback::new(|_| ()) /> })
            }}
            {move || {
                let kind = ["package", "synonym", "compound_trigger", "resource_group"].into_iter().find(|name| kind.get() == *name)?;
                let (link_id, _, db) = place.get_value();
                Some(view! { <EdbCreate kind=kind link_id=link_id db=db schema=schema table=table /> })
            }}
            <ErrorBox error=error />
            <div class="actions" class:hidden=by_form>
                <button class="btn" data-tour="create-preview" disabled=move || busy.get() on:click=do_preview>
                    {t("預覽語句")}
                </button>
            </div>
            {move || {
                preview
                    .get()
                    .map(|sql| {
                        view! {
                            <pre class="code">{sql}</pre>
                            <div class="actions">
                                <button class="btn primary" disabled=move || busy.get() on:click=do_apply>
                                    {t("確認並建立")}
                                </button>
                            </div>
                        }
                    })
            }}
            {move || {
                created
                    .get()
                    .map(|done| {
                        view! {
                            <p class="notice ok">
                                {tf("✓ 已建立 {0}", &[&done.qualified_name])}
                            </p>
                        }
                    })
            }}
        </section>
    }
}
