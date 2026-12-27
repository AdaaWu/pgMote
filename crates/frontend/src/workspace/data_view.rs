//! 資料表資料：分頁瀏覽、過濾排序與編輯

use crate::i18n::{t, tf, server_text};
use leptos::{ev, html, prelude::*, task::spawn_local};
use pgmote_shared::{
    ApiError, DataRow, EditsDone, EditsRequest, RowChange, RowFilter, RowsRequest, SortKey, TableRows,
};

use super::geometry_view::GeometryView;
use crate::{api, geometry::geometry_columns, ui::ErrorBox};

const PAGE: i64 = 500;

/// 編輯器的一個欄位
#[derive(Clone, PartialEq)]
pub struct EdColumn {
    pub name: String,
    pub type_name: String,
    pub editable: bool,
}

/// 編輯中的一列；original 為空表示新增的列
#[derive(Clone)]
struct EdRow {
    id: usize,
    original: Option<Vec<Option<String>>>,
    cut: Vec<usize>,
    current: RwSignal<Vec<Option<String>>>,
    touched: RwSignal<Vec<bool>>,
    deleted: RwSignal<bool>,
}

impl EdRow {
    fn new(id: usize, original: Option<Vec<Option<String>>>, cut: Vec<usize>, width: usize) -> Self {
        let current = original.clone().unwrap_or_else(|| vec![None; width]);
        Self {
            id,
            original,
            cut,
            current: RwSignal::new(current),
            touched: RwSignal::new(vec![false; width]),
            deleted: RwSignal::new(false),
        }
    }

    /// 這一格跟原值不同
    fn changed(&self, index: usize) -> bool {
        let touched = self.touched.with(|t| t[index]);
        match &self.original {
            None => touched,
            Some(original) => touched && self.current.with(|v| v[index] != original[index]),
        }
    }

    fn pending(&self, width: usize) -> bool {
        match (&self.original, self.deleted.get()) {
            (Some(_), true) => true,
            (None, true) => false,
            _ => (0..width).any(|i| self.changed(i)) || self.original.is_none(),
        }
    }
}

fn is_json(type_name: &str) -> bool {
    matches!(type_name, "json" | "jsonb")
}

/// 把編輯狀態整理成要送出的變更；JSON 欄位先檢查格式
fn collect_changes(rows: &[EdRow], columns: &[EdColumn], key: &[String]) -> Result<Vec<RowChange>, String> {
    let position = |name: &str| columns.iter().position(|c| c.name == name);
    let mut changes = Vec::new();
    for (number, row) in rows.iter().enumerate() {
        let deleted = row.deleted.get_untracked();
        let current = row.current.get_untracked();
        let touched = row.touched.get_untracked();
        if !deleted {
            for (index, column) in columns.iter().enumerate() {
                let Some(text) = current[index].as_ref().filter(|_| touched[index] && is_json(&column.type_name))
                else {
                    continue;
                };
                if serde_json::from_str::<serde_json::Value>(text).is_err() {
                    return Err(tf("第 {0} 列的「{1}」不是合法的 JSON", &[&(number + 1), &column.name]));
                }
            }
        }
        match &row.original {
            None if deleted => {}
            None => {
                let values = (0..columns.len())
                    .filter(|i| touched[*i])
                    .map(|i| (columns[i].name.clone(), current[i].clone()))
                    .collect();
                changes.push(RowChange {
                    op: "insert".into(),
                    key: Default::default(),
                    values,
                    original: Default::default(),
                });
            }
            Some(original) => {
                let key_values =
                    key.iter().filter_map(|name| Some((name.clone(), original[position(name)?].clone()?))).collect();
                if deleted {
                    changes.push(RowChange {
                        op: "delete".into(),
                        key: key_values,
                        values: Default::default(),
                        original: Default::default(),
                    });
                    continue;
                }
                let edited: Vec<usize> =
                    (0..columns.len()).filter(|i| touched[*i] && current[*i] != original[*i]).collect();
                if edited.is_empty() {
                    continue;
                }
                changes.push(RowChange {
                    op: "update".into(),
                    key: key_values,
                    values: edited.iter().map(|i| (columns[*i].name.clone(), current[*i].clone())).collect(),
                    original: edited.iter().map(|i| (columns[*i].name.clone(), original[*i].clone())).collect(),
                });
            }
        }
    }
    Ok(changes)
}

/// 單一儲存格；可編輯的格子點兩下進入編輯
#[component]
fn Cell(row: EdRow, index: usize, column: EdColumn, editing: RwSignal<Option<(usize, usize)>>) -> impl IntoView {
    let can_edit = column.editable && !row.cut.contains(&index);
    let here = (row.id, index);
    let is_new = row.original.is_none();
    let row = StoredValue::new(row);
    let input = NodeRef::<html::Input>::new();

    let commit = move |value: Option<String>| {
        row.with_value(|r| {
            r.current.update(|v| v[index] = value);
            r.touched.update(|t| t[index] = true);
        });
        editing.set(None);
    };
    Effect::new(move |_| {
        if let Some(el) = input.get() {
            let _ = el.focus();
            el.select();
        }
    });

    let is_bool = matches!(column.type_name.as_str(), "boolean" | "bool");
    let first = NodeRef::<html::Button>::new();
    Effect::new(move |_| {
        if let Some(el) = first.get() {
            let _ = el.focus();
        }
    });

    view! {
        <td
            class="cell"
            class:changed=move || row.with_value(|r| r.changed(index))
            class:readonly=!can_edit
            title=move || if can_edit { t("點兩下編輯") } else { t("這一格不能編輯") }
            on:dblclick=move |_| {
                if can_edit && !row.with_value(|r| r.deleted.get_untracked()) {
                    editing.set(Some(here));
                }
            }
        >
            {move || {
                if editing.get() == Some(here) && is_bool {
                    // 查詢結果用 t、f，資料分頁用 true、false；照原本的寫法才不會誤判成有改
                    let brief = row.with_value(|r| r.current.with_untracked(|v| matches!(v[index].as_deref(), Some("t" | "f"))));
                    let (yes, no) = if brief { ("t", "f") } else { ("true", "false") };
                    view! {
                        <span
                            class="cell-edit"
                            on:keydown=move |e: ev::KeyboardEvent| {
                                if e.key() == "Escape" {
                                    editing.set(None);
                                }
                            }
                        >
                            <button class="btn tiny" node_ref=first on:click=move |_| commit(Some(yes.into()))>"true"</button>
                            <button class="btn tiny" on:click=move |_| commit(Some(no.into()))>"false"</button>
                            <button class="btn tiny" title=t("設為 NULL") on:click=move |_| commit(None)>"NULL"</button>
                        </span>
                    }
                        .into_any()
                } else if editing.get() == Some(here) {
                    let initial = row.with_value(|r| r.current.with_untracked(|v| v[index].clone().unwrap_or_default()));
                    view! {
                        <span class="cell-edit">
                            <input
                                class="cell-input mono"
                                node_ref=input
                                prop:value=initial
                                aria-label=column.name.clone()
                                on:keydown=move |e: ev::KeyboardEvent| match e.key().as_str() {
                                    "Enter" => commit(Some(event_target_value(&e))),
                                    "Escape" => editing.set(None),
                                    _ => {}
                                }
                                on:blur=move |e| {
                                    if editing.get_untracked() == Some(here) {
                                        commit(Some(event_target_value(&e)));
                                    }
                                }
                            />
                            <button
                                class="btn tiny"
                                title=t("設為 NULL")
                                on:mousedown=move |e| {
                                    e.prevent_default();
                                    commit(None);
                                }
                            >
                                "NULL"
                            </button>
                        </span>
                    }
                        .into_any()
                } else {
                    let (value, touched, cut) = row.with_value(|r| {
                        (r.current.with(|v| v[index].clone()), r.touched.with(|t| t[index]), r.cut.contains(&index))
                    });
                    match value {
                        None if is_new && !touched => view! { <span class="muted">{t("預設")}</span> }.into_any(),
                        None => view! { <span class="null">"NULL"</span> }.into_any(),
                        Some(text) if cut => view! { <span class="cut">{text} "…"</span> }.into_any(),
                        Some(text) => view! { <span>{text}</span> }.into_any(),
                    }
                }
            }}
        </td>
    }
}

/// 可編輯的資料表格：修改、新增、刪除後一次儲存
#[component]
pub fn DataEditor(
    edits_url: String,
    columns: Vec<EdColumn>,
    key: Vec<String>,
    rows: Vec<DataRow>,
    readonly_reason: Option<String>,
    #[prop(optional)] sort: Option<RwSignal<Option<(String, bool)>>>,
    #[prop(optional)] pending: Option<RwSignal<usize>>,
    #[prop(into)] on_saved: Callback<EditsDone>,
) -> impl IntoView {
    let width = columns.len();
    let readonly = readonly_reason.is_some();
    let next_id = StoredValue::new(rows.len());
    let rows = RwSignal::new(
        rows.into_iter().enumerate().map(|(id, row)| EdRow::new(id, Some(row.v), row.cut, width)).collect::<Vec<_>>(),
    );
    let columns = StoredValue::new(columns);
    let key = StoredValue::new(key);
    let edits_url = StoredValue::new(edits_url);
    let editing = RwSignal::new(None::<(usize, usize)>);
    let error = RwSignal::new(None::<ApiError>);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let count = Memo::new(move |_| rows.with(|list| list.iter().filter(|r| r.pending(width)).count()));
    if let Some(pending) = pending {
        Effect::new(move |_| pending.set(count.get()));
    }

    let add_row = move |_| {
        let id = next_id.get_value();
        next_id.set_value(id + 1);
        rows.update(|list| list.push(EdRow::new(id, None, Vec::new(), width)));
    };
    let discard = move |_| {
        rows.update(|list| {
            list.retain(|r| r.original.is_some());
            for row in list.iter() {
                row.current.set(row.original.clone().unwrap_or_default());
                row.touched.set(vec![false; width]);
                row.deleted.set(false);
            }
        });
        problem.set(None);
        error.set(None);
    };
    let save = move |_| {
        editing.set(None);
        error.set(None);
        let changes = rows
            .with_untracked(|list| columns.with_value(|cols| key.with_value(|key| collect_changes(list, cols, key))));
        let changes = match changes {
            Ok(changes) if changes.is_empty() => return,
            Ok(changes) => changes,
            Err(message) => {
                problem.set(Some(message));
                return;
            }
        };
        problem.set(None);
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, EditsDone>(&edits_url.get_value(), &EditsRequest { changes }).await {
                Ok(done) => {
                    let _ = on_saved.try_run(done);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let header = move |name: String| {
        let label = name.clone();
        let mark = move || match sort.and_then(|s| s.get()) {
            Some((column, desc)) if column == label => {
                if desc {
                    " ↓"
                } else {
                    " ↑"
                }
            }
            _ => "",
        };
        let click = move |_| {
            let Some(sort) = sort else { return };
            sort.update(|current| {
                *current = match current.take() {
                    Some((column, false)) if column == name => Some((column, true)),
                    Some((column, true)) if column == name => None,
                    _ => Some((name.clone(), false)),
                }
            });
        };
        (mark, click)
    };

    view! {
        <div class="data-editor">
            {readonly_reason.map(|reason| view! { <p class="notice warn">{server_text(&reason)}</p> })}
            <Show when=move || !readonly>
                <div class="data-toolbar" data-tour="data-toolbar">
                    <button class="btn small" on:click=add_row>
                        {t("新增列")}
                    </button>
                    <span class="spacer"></span>
                    <span class="muted small">{move || tf("{0} 列待儲存", &[&count.get()])}</span>
                    <button class="btn small ghost" disabled=move || count.get() == 0 || busy.get() on:click=discard>
                        {t("放棄變更")}
                    </button>
                    <button class="btn small primary" data-tour="data-save" disabled=move || count.get() == 0 || busy.get() on:click=save>
                        {move || if busy.get() { t("儲存中…") } else { t("儲存變更") }}
                    </button>
                </div>
            </Show>
            {move || problem.get().map(|text| view! { <p class="notice error">"✕ " {text}</p> })}
            <ErrorBox error=error />
            <div class="table-wrap data-wrap" data-tour="data-grid">
                <table class="data data-edit">
                    <thead>
                        <tr>
                            <th class="row-actions"></th>
                            {columns
                                .get_value()
                                .into_iter()
                                .map(|column| {
                                    let (mark, click) = header(column.name.clone());
                                    view! {
                                        <th class:sortable=sort.is_some() on:click=click title=column.type_name.clone()>
                                            <span class="mono">{column.name.clone()}</span>
                                            {mark}
                                            <span class="col-type">{column.type_name.clone()}</span>
                                        </th>
                                    }
                                })
                                .collect_view()}
                        </tr>
                    </thead>
                    <tbody>
                        <For each=move || rows.get() key=|row| row.id let:row>
                            {
                                let is_new = row.original.is_none();
                                let deleted = row.deleted;
                                let cells = columns
                                    .get_value()
                                    .into_iter()
                                    .enumerate()
                                    .map(|(index, column)| view! { <Cell row=row.clone() index column editing /> })
                                    .collect_view();
                                view! {
                                    <tr
                                        class:deleted=move || deleted.get() && !is_new
                                        class:hidden=move || deleted.get() && is_new
                                        class:new-row=is_new
                                    >
                                        <td class="row-actions">
                                            <Show when=move || !readonly>
                                                <button
                                                    class="btn tiny ghost"
                                                    on:click=move |_| deleted.update(|d| *d = !*d)
                                                    title=move || if deleted.get() { t("取消刪除") } else { t("刪除這一列") }
                                                >
                                                    {move || {
                                                        if deleted.get() {
                                                            t("復原")
                                                        } else if is_new {
                                                            t("移除")
                                                        } else {
                                                            t("刪除")
                                                        }
                                                    }}
                                                </button>
                                            </Show>
                                        </td>
                                        {cells}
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

fn op_label(op: &str) -> &'static str {
    match op {
        "eq" => "=",
        "ne" => "≠",
        "lt" => "<",
        "gt" => ">",
        "le" => "≤",
        "ge" => "≥",
        "like" => t("符合（LIKE）"),
        "ilike" => t("符合，不分大小寫"),
        "null" => t("是 NULL"),
        _ => t("不是 NULL"),
    }
}

const OPS: [&str; 10] = ["eq", "ne", "lt", "gt", "le", "ge", "like", "ilike", "null", "not_null"];

/// 資料表或檢視的資料分頁
#[component]
pub fn DataView(link_id: String, db: String, oid: u32) -> impl IntoView {
    let base = format!("/api/links/{}/db/{}/tables/{oid}", api::enc(&link_id), api::enc(&db));
    let base = StoredValue::new(base);
    let offset = RwSignal::new(0_i64);
    let sort = RwSignal::new(None::<(String, bool)>);
    let filters = RwSignal::new(Vec::<RowFilter>::new());
    let data = RwSignal::new(None::<TableRows>);
    let error = RwSignal::new(None::<ApiError>);
    let pending = RwSignal::new(0_usize);
    let saved = RwSignal::new(None::<EditsDone>);
    let loading = RwSignal::new(false);
    let mapping = RwSignal::new(false);
    let shapes = Memo::new(move |_| {
        data.with(|d| {
            d.as_ref()
                .map(|d| geometry_columns(d.columns.len(), d.rows.iter().map(|r| (r.v.as_slice(), r.cut.as_slice()))))
                .unwrap_or_default()
        })
    });

    let filter_column = RwSignal::new(String::new());
    let filter_op = RwSignal::new("eq".to_owned());
    let filter_value = RwSignal::new(String::new());

    let load = move || {
        let request = RowsRequest {
            offset: offset.get_untracked(),
            limit: PAGE,
            sort: sort.get_untracked().map(|(column, desc)| vec![SortKey { column, desc }]).unwrap_or_default(),
            filters: filters.get_untracked(),
        };
        loading.set(true);
        spawn_local(async move {
            match api::post::<_, TableRows>(&format!("{}/rows", base.get_value()), &request).await {
                Ok(found) => {
                    error.set(None);
                    pending.set(0);
                    data.set(Some(found));
                }
                Err(e) => error.set(Some(e)),
            }
            loading.set(false);
        });
    };
    Effect::new(move |_| {
        offset.track();
        sort.track();
        filters.track();
        load();
    });

    let locked = move || pending.get() > 0;
    let add_filter = move |_| {
        let column = filter_column.get_untracked();
        let column = if column.is_empty() {
            data.with_untracked(|d| d.as_ref().and_then(|d| d.columns.first().map(|c| c.name.clone())))
                .unwrap_or_default()
        } else {
            column
        };
        let op = filter_op.get_untracked();
        let value = (!op.contains("null")).then(|| filter_value.get_untracked());
        filters.update(|list| list.push(RowFilter { column, op, value }));
        filter_value.set(String::new());
        offset.set(0);
    };

    view! {
        <div class="data-view">
            <div class="data-filters" data-tour="data-filters">
                <select
                    aria-label=t("過濾欄位")
                    on:change=move |e| filter_column.set(event_target_value(&e))
                    prop:value=move || filter_column.get()
                >
                    {move || {
                        data.with(|d| {
                            d.as_ref()
                                .map(|d| {
                                    d.columns
                                        .iter()
                                        .map(|c| view! { <option value=c.name.clone() selected=filter_column.get_untracked() == c.name>{c.name.clone()}</option> })
                                        .collect_view()
                                })
                        })
                    }}
                </select>
                <select aria-label=t("比較方式") on:change=move |e| filter_op.set(event_target_value(&e))>
                    {OPS.iter().map(|op| view! { <option value=*op>{op_label(op)}</option> }).collect_view()}
                </select>
                <input
                    class="mono"
                    placeholder=t("比較值")
                    aria-label=t("比較值")
                    prop:value=move || filter_value.get()
                    disabled=move || filter_op.get().contains("null")
                    on:input=move |e| filter_value.set(event_target_value(&e))
                    on:keydown=move |e: ev::KeyboardEvent| {
                        if e.key() == "Enter" && !locked() {
                            add_filter(());
                        }
                    }
                />
                <button class="btn small" disabled=locked on:click=move |_| add_filter(())>
                    {t("加入條件")}
                </button>
                {move || {
                    filters
                        .get()
                        .into_iter()
                        .enumerate()
                        .map(|(index, f)| {
                            let text = format!(
                                "{} {} {}",
                                f.column,
                                op_label(&f.op),
                                f.value.unwrap_or_default(),
                            );
                            view! {
                                <span class="chip">
                                    <span class="mono">{text}</span>
                                    <button
                                        class="chip-x"
                                        title=t("移除條件")
                                        disabled=locked
                                        on:click=move |_| {
                                            filters.update(|list| {
                                                list.remove(index);
                                            });
                                            offset.set(0);
                                        }
                                    >
                                        "×"
                                    </button>
                                </span>
                            }
                        })
                        .collect_view()
                }}
                <span class="spacer"></span>
                <Show when=locked>
                    <span class="muted small">{t("有未儲存的變更，翻頁與過濾暫停")}</span>
                </Show>
                <Show when=move || shapes.with(|list| !list.is_empty())>
                    <button
                        class="btn small ghost"
                        class:active=move || mapping.get()
                        title=t("畫出幾何欄位的形狀")
                        disabled=locked
                        on:click=move |_| mapping.update(|m| *m = !*m)
                    >
                        {move || if mapping.get() { t("表格") } else { t("幾何") }}
                    </button>
                </Show>
                <div class="pager">
                <button class="btn small ghost" disabled=move || locked() || offset.get() == 0 on:click=move |_| offset.update(|o| *o = (*o - PAGE).max(0))>
                    {t("上一頁")}
                </button>
                <span class="muted small">
                    {move || {
                        let shown = data.with(|d| d.as_ref().map_or(0, |d| d.rows.len())) as i64;
                        if shown == 0 {
                            t("沒有資料").to_owned()
                        } else {
                            tf("第 {0}–{1} 列", &[&(offset.get() + 1), &(offset.get() + shown)])
                        }
                    }}
                </span>
                <button
                    class="btn small ghost"
                    disabled=move || locked() || !data.with(|d| d.as_ref().is_some_and(|d| d.has_more))
                    on:click=move |_| offset.update(|o| *o += PAGE)
                >
                    {t("下一頁")}
                </button>
                <button class="btn small ghost" disabled=locked on:click=move |_| load()>
                    {move || if loading.get() { t("載入中…") } else { t("重新整理") }}
                </button>
                </div>
            </div>
            {move || {
                saved
                    .get()
                    .map(|done| {
                        view! {
                            <p class="notice ok">
                                {tf("✓ 已儲存：新增 {0}、修改 {1}、刪除 {2} 列", &[&done.inserted, &done.updated, &done.deleted])}
                            </p>
                        }
                    })
            }}
            <ErrorBox error=error />
            {move || {
                data.get()
                    .map(|found| {
                        if mapping.get() && shapes.with(|list| !list.is_empty()) {
                            let columns = found.columns.into_iter().map(|c| c.name).collect();
                            return view! { <GeometryView columns rows=found.rows shapes=shapes.get() /> }.into_any();
                        }
                        let columns = found
                            .columns
                            .iter()
                            .map(|c| EdColumn { name: c.name.clone(), type_name: c.type_name.clone(), editable: c.editable })
                            .collect();
                        view! {
                            <DataEditor
                                edits_url=format!("{}/edits", base.get_value())
                                columns
                                key=found.key
                                rows=found.rows
                                readonly_reason=found.readonly_reason
                                sort
                                pending
                                on_saved=move |done| {
                                    saved.set(Some(done));
                                    pending.set(0);
                                    load();
                                }
                            />
                        }
                            .into_any()
                    })
            }}
        </div>
    }
}
