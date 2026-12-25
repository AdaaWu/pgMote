//! 左右流向圖：左邊是它用到的、中間是它自己、右邊是用到它的

use leptos::prelude::*;

use super::{ObjectRef, Ws, object_view::kind_label};
use crate::icons::KindIcon;

/// 圖上的一個物件，點了開啟
pub struct FlowItem {
    pub target: ObjectRef,
    pub detail: String,
}

/// 一側的標題、沒有物件時的說明與物件
pub struct FlowSide {
    pub title: &'static str,
    pub empty: &'static str,
    pub items: Vec<FlowItem>,
}

fn side(class: &'static str, side: FlowSide) -> impl IntoView {
    let ws = expect_context::<Ws>();
    view! {
        <section class=format!("flow-side {class}")>
            <h3>{side.title} <span class="tree-count">{side.items.len()}</span></h3>
            {if side.items.is_empty() {
                view! { <p class="flow-empty">{side.empty}</p> }.into_any()
            } else {
                view! {
                    <ul>
                        {side
                            .items
                            .into_iter()
                            .map(|item| {
                                let target = item.target.clone();
                                view! {
                                    <li>
                                        <button class="flow-node" title=kind_label(&target.kind) on:click=move |_| ws.open_object(target.clone())>
                                            <KindIcon kind=item.target.kind />
                                            <span class="mono">{item.target.name}</span>
                                            <small>{item.detail}</small>
                                        </button>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
                    .into_any()
            }}
        </section>
    }
}

#[component]
pub fn Flow(object: ObjectRef, left: FlowSide, right: FlowSide) -> impl IntoView {
    view! {
        <div class="flow">
            {side("left", left)}
            <div class="flow-self">
                <KindIcon kind=object.kind />
                <strong class="mono">{object.name}</strong>
            </div>
            {side("right", right)}
        </div>
    }
}
