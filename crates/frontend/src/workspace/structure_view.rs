//! 資料表結構分頁：容量組成、使用情形、欄位、索引與外鍵關聯

use crate::i18n::{t, tf};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, ProfileColumn, ProfileIndex, ProfileRef, TableProfile};

use super::{
    ObjectRef, Ws,
    flow::{Flow, FlowItem, FlowSide},
    ops_view::Jump,
};
use crate::{
    api,
    icons::{Icon, KindIcon},
    ui::{ErrorBox, bytes, local_time, number},
};

/// 容量組成：資料、索引、大型欄位三段
fn space(profile: &TableProfile) -> impl IntoView + use<> {
    let parts = [
        ("heap", t("資料"), profile.heap_bytes),
        ("index", t("索引"), profile.stat.index_bytes),
        ("toast", t("大型欄位"), profile.toast_bytes),
    ];
    let total = parts.iter().map(|part| part.2).sum::<i64>().max(1) as f64;
    view! {
        <div class="split-bar" aria-hidden="true">
            {parts
                .iter()
                .filter(|part| part.2 > 0)
                .map(|(class, _, size)| view! { <span class=*class style:flex-grow=(*size as f64 / total).to_string()></span> })
                .collect_view()}
        </div>
        <ul class="split-legend">
            {parts
                .into_iter()
                .map(|(class, label, size)| view! { <li><span class=format!("swatch {class}")></span>{label} <strong>{bytes(size)}</strong></li> })
                .collect_view()}
        </ul>
    }
}

fn fact(value: String, label: &'static str) -> impl IntoView {
    view! {
        <div class="fact">
            <span class="fact-value">{value}</span>
            <span class="muted">{label}</span>
        </div>
    }
}

fn column_row(column: ProfileColumn, foreign: Option<String>, jump: Option<RwSignal<Option<Jump>>>) -> impl IntoView {
    let name = StoredValue::new(column.name.clone());
    let action = move |jump: RwSignal<Option<Jump>>, action: &'static str, icon: &'static str, label: &'static str| {
        view! {
            <button class="icon-btn" title=label aria-label=label on:click=move |_| jump.set(Some(Jump { action, column: Some(name.get_value()) }))>
                <Icon name=icon />
            </button>
        }
    };
    let extra = match (&column.generated, column.identity) {
        (Some(expression), _) => tf("計算欄位：{0}", &[expression]),
        (None, true) => t("自動編號").to_owned(),
        _ => column.default.clone().unwrap_or_default(),
    };
    view! {
        <tr>
            <td>
                <span class="with-icon">
                    {if column.pk {
                        view! { <span class="key-mark pk" title=t("主鍵")><Icon name="key" /></span> }.into_any()
                    } else if foreign.is_some() {
                        view! { <span class="key-mark fk" title=t("外鍵")><Icon name="link" /></span> }.into_any()
                    } else {
                        view! { <span class="key-mark"></span> }.into_any()
                    }}
                    <strong class="mono">{column.name}</strong>
                </span>
            </td>
            <td class="mono">{column.type_name}</td>
            <td>
                <span class="tags">
                    {(!column.nullable).then(|| view! { <span class="tag plain">{t("必填")}</span> })}
                    {(column.unique && !column.pk).then(|| view! { <span class="tag plain">{t("唯一")}</span> })}
                    {foreign.map(|to| view! { <span class="tag plain mono">{tf("指向 {0}", &[&to])}</span> })}
                </span>
            </td>
            <td class="mono wrap">{extra}</td>
            <td class="wrap">{column.comment}</td>
            {jump
                .map(|jump| {
                    view! {
                        <td>
                            <span class="cell-actions">
                                {action(jump, "alter_column", "edit", t("修改欄位"))}
                                {action(jump, "drop_column", "trash", t("刪除欄位"))}
                            </span>
                        </td>
                    }
                })}
        </tr>
    }
}

#[component]
fn Indexes(object: ObjectRef, items: Vec<ProfileIndex>) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let largest = items.iter().map(|index| index.bytes).max().unwrap_or(1).max(1) as f64;
    view! {
        <div class="table-wrap">
            <table class="data">
                <thead>
                    <tr>
                        <th>{t("索引")}</th>
                        <th>{t("欄位")}</th>
                        <th>{t("特性")}</th>
                        <th>{t("大小")}</th>
                        <th class="num">{t("使用次數")}</th>
                    </tr>
                </thead>
                <tbody>
                    {items
                        .into_iter()
                        .map(|index| {
                            let target = ObjectRef { kind: "index".into(), oid: index.oid, name: index.name.clone(), ..object.clone() };
                            view! {
                                <tr>
                                    <td>
                                        <span class="with-icon">
                                            <KindIcon kind="index" />
                                            <button class="link-btn mono" on:click=move |_| ws.open_object(target.clone())>{index.name}</button>
                                        </span>
                                    </td>
                                    <td class="mono wrap">{index.columns}</td>
                                    <td>
                                        <span class="tags">
                                            <span class="tag plain">{index.method}</span>
                                            {index.primary.then(|| view! { <span class="tag plain">{t("主鍵")}</span> })}
                                            {(index.unique && !index.primary).then(|| view! { <span class="tag plain">{t("唯一")}</span> })}
                                            {(!index.valid).then(|| view! { <span class="tag fail">{t("無效")}</span> })}
                                        </span>
                                    </td>
                                    <td>
                                        <span class="bar-cell">
                                            <span class="bar" style:width=format!("{:.1}px", 90.0 * index.bytes as f64 / largest)></span>
                                            {bytes(index.bytes)}
                                        </span>
                                    </td>
                                    <td class="num">{number(index.scans)}</td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </div>
    }
}

/// 外鍵畫成流向：左邊是被參照的表，右邊是參照它的表
fn relations(object: &ObjectRef, references: Vec<ProfileRef>, referenced_by: Vec<ProfileRef>) -> impl IntoView + use<> {
    let item = |list: Vec<ProfileRef>| {
        list.into_iter()
            .map(|r| FlowItem {
                detail: format!("{} → {}", r.from_columns.join(", "), r.to_columns.join(", ")),
                target: ObjectRef { kind: "table".into(), oid: r.oid, name: r.table, ..object.clone() },
            })
            .collect::<Vec<_>>()
    };
    let left = FlowSide { title: t("它參照的表"), empty: t("沒有外鍵指向別張表。"), items: item(references) };
    let right = FlowSide { title: t("參照它的表"), empty: t("沒有別張表參照它。"), items: item(referenced_by) };
    view! { <Flow object=object.clone() left=left right=right /> }
}

#[component]
pub fn StructureView(
    object: ObjectRef,
    /// 點了欄位的操作時，請物件分頁切到對應的表單
    jump: RwSignal<Option<Jump>>,
) -> impl IntoView {
    // 具體化檢視的欄位由查詢決定，不能個別修改
    let jump = (object.kind == "table").then_some(jump);
    let found = RwSignal::new(None::<TableProfile>);
    let error = RwSignal::new(None::<ApiError>);
    let path = format!("/api/links/{}/db/{}/tables/{}/profile", api::enc(&object.link_id), api::enc(&object.db), object.oid);
    spawn_local(async move {
        match api::get::<TableProfile>(&path).await {
            Ok(profile) => found.set(Some(profile)),
            Err(e) => error.set(Some(e)),
        }
    });
    let object = StoredValue::new(object);
    view! {
        <div class="structure" data-tour="object-structure">
            <ErrorBox error=error />
            {move || match found.get() {
                None => {
                    let waiting = error.with(Option::is_none);
                    view! { <p class="empty" class:hidden=!waiting>{t("讀取資料表結構…")}</p> }.into_any()
                }
                Some(profile) => {
                    let stat = profile.stat.clone();
                    let reads = stat.seq_scans + stat.index_scans;
                    let (columns, indexes) = (profile.columns.clone(), profile.indexes.clone());
                    let (references, referenced_by) = (profile.references.clone(), profile.referenced_by.clone());
                    let points_to = references.clone();
                    let foreign = move |name: &str| {
                        points_to.iter().find_map(|r| {
                            let at = r.from_columns.iter().position(|column| column == name)?;
                            Some(format!("{}.{}", r.table, r.to_columns.get(at)?))
                        })
                    };
                    let (column_count, index_count) = (columns.len(), indexes.len());
                    view! {
                        {profile.comment.clone().map(|text| view! { <p class="notice info">{text}</p> })}
                        <div class="facts">
                            <div class="fact grow">
                                <span class="fact-value">{bytes(stat.total_bytes)}</span>
                                {space(&profile)}
                            </div>
                            {fact(number(stat.rows.unwrap_or(stat.live_rows)), t("列數（估計）"))}
                            {fact(number(stat.dead_rows), t("待清理的列"))}
                            {fact(number(reads), t("讀取次數"))}
                        </div>
                        <p class="muted">
                            {t("上次清理：")} {stat.last_vacuum.as_deref().map_or_else(|| t("還沒有").to_owned(), local_time)}
                            "　"
                            {t("上次更新統計：")} {stat.last_analyze.as_deref().map_or_else(|| t("還沒有").to_owned(), local_time)}
                        </p>
                        <h2>{t("外鍵關聯")}</h2>
                        {object.with_value(|object| relations(object, references, referenced_by))}
                        <div class="section-head">
                            <h2>{t("欄位")} <span class="tree-count">{column_count}</span></h2>
                            {jump
                                .map(|jump| {
                                    view! {
                                        <button class="btn small" on:click=move |_| jump.set(Some(Jump { action: "add_column", column: None }))>
                                            <Icon name="add" />
                                            {t("新增欄位")}
                                        </button>
                                    }
                                })}
                        </div>
                        <div class="table-wrap">
                            <table class="data">
                                <thead>
                                    <tr>
                                        <th>{t("名稱")}</th>
                                        <th>{t("型別")}</th>
                                        <th>{t("限制")}</th>
                                        <th>{t("預設值")}</th>
                                        <th>{t("備註")}</th>
                                        {jump.map(|_| view! { <th><span class="sr-only">{t("操作")}</span></th> })}
                                    </tr>
                                </thead>
                                <tbody>
                                    {columns
                                        .into_iter()
                                        .map(|column| {
                                            let to = foreign(&column.name);
                                            column_row(column, to, jump)
                                        })
                                        .collect_view()}
                                </tbody>
                            </table>
                        </div>
                        <div class="section-head">
                            <h2>{t("索引")} <span class="tree-count">{index_count}</span></h2>
                            {jump
                                .map(|jump| {
                                    view! {
                                        <button class="btn small" on:click=move |_| jump.set(Some(Jump { action: "create_index", column: None }))>
                                            <Icon name="add" />
                                            {t("新增索引")}
                                        </button>
                                    }
                                })}
                        </div>
                        {if indexes.is_empty() {
                            view! { <p class="muted">{t("沒有索引，每次查詢都要掃過整張表。")}</p> }.into_any()
                        } else {
                            view! { <Indexes object=object.get_value() items=indexes /> }.into_any()
                        }}
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
