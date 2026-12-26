//! 虛擬捲動資料表：只渲染可見的列與欄

use leptos::{ev, html, prelude::*, wasm_bindgen::JsCast, web_sys};

use crate::{
    i18n::{t, tf},
    ui::copy_text,
};

const ROW_H: f64 = 34.0;
const COL_W: f64 = 170.0;
/// 捲動區高度上限，低於各瀏覽器的元素高度上限
const MAX_SCROLL_H: f64 = 8_000_000.0;

/// 儲存格的顯示方式
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CellStyle {
    Plain,
    Null,
    Cut,
}

impl CellStyle {
    fn class(self) -> &'static str {
        match self {
            Self::Plain => "grid-cell",
            Self::Null => "grid-cell null",
            Self::Cut => "grid-cell cut",
        }
    }
}

/// 選取的範圍：起點與目前位置，都是（列, 欄）
#[derive(Clone, Copy, PartialEq)]
struct Picked {
    from: (usize, usize),
    to: (usize, usize),
}

impl Picked {
    /// 列與欄的起訖，都包含頭尾
    fn bounds(self) -> ((usize, usize), (usize, usize)) {
        let order = |a: usize, b: usize| (a.min(b), a.max(b));
        (order(self.from.0, self.to.0), order(self.from.1, self.to.1))
    }

    fn contains(self, row: usize, col: usize) -> bool {
        let ((top, bottom), (left, right)) = self.bounds();
        (top..=bottom).contains(&row) && (left..=right).contains(&col)
    }
}

/// 含 Tab、換行、引號的內容加上引號，貼到試算表才不會錯位
fn tsv(text: &str) -> String {
    if text.contains(['\t', '\n', '\r', '"']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() }
}

fn px(value: f64) -> String {
    format!("{value}px")
}

#[component]
pub fn Grid(
    /// 總列數
    rows: usize,
    /// 欄位名稱
    columns: Vec<String>,
    /// 取得某列某欄的顯示文字與樣式
    #[prop(into)]
    cell: Callback<(usize, usize), (String, CellStyle)>,
    /// 取得某列某欄的原始內容，複製時用；NULL 為空字串
    #[prop(into)]
    raw: Callback<(usize, usize), String>,
) -> impl IntoView {
    let viewport = NodeRef::<html::Div>::new();
    let (size, set_size) = signal((0.0_f64, 0.0_f64));
    let top = RwSignal::new(0.0_f64);
    let left = RwSignal::new(0.0_f64);
    // 程式設定的捲動位置，用來分辨捲動事件是不是使用者拖曳捲軸造成的
    let expected = StoredValue::new(0.0_f64);

    let column_count = columns.len();
    let columns = StoredValue::new(columns);
    let content_h = rows as f64 * ROW_H + ROW_H;
    let spacer_h = content_h.min(MAX_SCROLL_H);
    let scaled = content_h > MAX_SCROLL_H;
    let total_w = column_count as f64 * COL_W;

    let body_h = move || (size.get().1 - ROW_H).max(0.0);
    let max_virtual = move || (rows as f64 * ROW_H - body_h()).max(0.0);
    let max_real = move || (spacer_h - size.get().1).max(0.0);

    let measure = move || {
        if let Some(el) = viewport.get() {
            set_size.set((f64::from(el.client_width()), f64::from(el.client_height())));
        }
    };
    Effect::new(move |_| measure());
    let resize = window_event_listener(ev::resize, move |_| measure());
    on_cleanup(move || resize.remove());

    // 以虛擬位置為準移動，並把捲軸放到對應的比例位置
    let scroll_to = move |target: f64| {
        let Some(el) = viewport.get_untracked() else { return };
        let (max_virtual, max_real) = (max_virtual(), max_real());
        let target = target.clamp(0.0, max_virtual);
        let real = if max_virtual > 0.0 { (target / max_virtual * max_real).round() } else { 0.0 };
        top.set(target);
        expected.set_value(real);
        el.set_scroll_top(real as i32);
    };

    let on_scroll = move |_| {
        let Some(el) = viewport.get_untracked() else { return };
        let real = f64::from(el.scroll_top());
        left.set(f64::from(el.scroll_left()));
        if !scaled {
            top.set(real);
            return;
        }
        if (real - expected.get_value()).abs() <= 1.0 {
            return;
        }
        expected.set_value(real);
        let max_real = max_real();
        top.set(if max_real > 0.0 { real / max_real * max_virtual() } else { 0.0 });
    };

    // 比例對應下原生滾輪一格會跳過很多列，改為自行換算
    let on_wheel = move |event: ev::WheelEvent| {
        if !scaled {
            return;
        }
        event.prevent_default();
        let unit = match event.delta_mode() {
            1 => ROW_H,
            2 => body_h(),
            _ => 1.0,
        };
        scroll_to(top.get_untracked() + event.delta_y() * unit);
        if let Some(el) = viewport.get_untracked() {
            el.set_scroll_left(el.scroll_left() + (event.delta_x() * unit) as i32);
        }
    };

    let picked = RwSignal::new(None::<Picked>);
    let dragging = StoredValue::new(false);
    // 已複製；true 表示有內容過長、只複製到顯示的部分
    let copied = RwSignal::new(None::<bool>);
    let copy = move |with_names: bool| {
        let Some(((first, last), (left, right))) = picked.get_untracked().map(Picked::bounds) else { return };
        let mut lines = Vec::with_capacity(last - first + 2);
        let mut partial = false;
        if with_names {
            lines.push(columns.with_value(|names| names[left..=right].iter().map(|name| tsv(name)).collect::<Vec<_>>().join("\t")));
        }
        for row in first..=last {
            partial |= (left..=right).any(|col| cell.run((row, col)).1 == CellStyle::Cut);
            lines.push((left..=right).map(|col| tsv(&raw.run((row, col)))).collect::<Vec<_>>().join("\t"));
        }
        copy_text(&lines.join("\n"));
        copied.set(Some(partial));
    };
    let released = window_event_listener(ev::mouseup, move |_| dragging.set_value(false));
    on_cleanup(move || released.remove());

    let on_keydown = move |event: ev::KeyboardEvent| {
        if (event.ctrl_key() || event.meta_key()) && !event.alt_key() {
            match event.code().as_str() {
                "KeyC" if picked.get_untracked().is_some() => copy(event.shift_key()),
                "KeyA" if rows > 0 && column_count > 0 => {
                    copied.set(None);
                    picked.set(Some(Picked { from: (0, 0), to: (rows - 1, column_count - 1) }));
                }
                _ => return,
            }
            event.prevent_default();
            return;
        }
        if event.key() == "Escape" && picked.get_untracked().is_some() {
            picked.set(None);
            return;
        }
        if !scaled {
            return;
        }
        let current = top.get_untracked();
        let target = match event.key().as_str() {
            "ArrowDown" => current + ROW_H,
            "ArrowUp" => current - ROW_H,
            "PageDown" => current + body_h(),
            "PageUp" => current - body_h(),
            "Home" => 0.0,
            "End" => f64::MAX,
            _ => return,
        };
        event.prevent_default();
        scroll_to(target);
    };

    let first_row = Memo::new(move |_| (top.get() / ROW_H).floor() as usize);
    let first_col = Memo::new(move |_| (left.get() / COL_W).floor() as usize);
    let pool_rows = Memo::new(move |_| ((body_h() / ROW_H).ceil() as usize + 1).min(rows));
    let pool_cols = Memo::new(move |_| ((size.get().0 / COL_W).ceil() as usize + 1).min(column_count));
    // 滑鼠位置換成列與欄；標題列回傳 None 的列
    let locate = move |event: &ev::MouseEvent| -> Option<(Option<usize>, usize)> {
        let area = viewport.get_untracked()?.get_bounding_client_rect();
        let (x, y) = (f64::from(event.client_x()) - area.left(), f64::from(event.client_y()) - area.top());
        let col = ((x + left.get_untracked()) / COL_W).floor().max(0.0) as usize;
        if rows == 0 || col >= column_count {
            return None;
        }
        let row = (y >= ROW_H).then(|| (((y - ROW_H + top.get_untracked()) / ROW_H).floor() as usize).min(rows - 1));
        Some((row, col))
    };
    let on_mousedown = move |event: ev::MouseEvent| {
        // 只處理主鍵，並讓捲軸照常能拖
        let inside = viewport.get_untracked().is_some_and(|el| {
            let area = el.get_bounding_client_rect();
            f64::from(event.client_x()) - area.left() < f64::from(el.client_width())
                && f64::from(event.client_y()) - area.top() < f64::from(el.client_height())
        });
        if event.button() != 0 || !inside {
            return;
        }
        let Some((row, col)) = locate(&event) else { return };
        copied.set(None);
        let next = match (row, picked.get_untracked()) {
            // 點欄名選整欄
            (None, Some(old)) if event.shift_key() => Picked { from: (0, old.from.1), to: (rows - 1, col) },
            (None, _) => Picked { from: (0, col), to: (rows - 1, col) },
            (Some(row), Some(old)) if event.shift_key() => Picked { from: old.from, to: (row, col) },
            (Some(row), _) => Picked { from: (row, col), to: (row, col) },
        };
        picked.set(Some(next));
        dragging.set_value(row.is_some());
        event.prevent_default();
        if let Some(el) = viewport.get_untracked() {
            let _ = el.focus();
        }
    };
    let on_mousemove = move |event: ev::MouseEvent| {
        if !dragging.get_value() {
            return;
        }
        let Some((Some(row), col)) = locate(&event) else { return };
        if picked.with_untracked(|p| p.is_some_and(|p| p.to != (row, col))) {
            picked.update(|p| {
                if let Some(p) = p {
                    p.to = (row, col);
                }
            });
        }
    };
    let offset_x = move || left.get() - first_col.get() as f64 * COL_W;
    let offset_y = move || top.get() - first_row.get() as f64 * ROW_H;

    // 儲存格數量多，逐格掛響應式更新太慢，改為一次直接改寫文字節點
    let header = NodeRef::<html::Div>::new();
    let body = NodeRef::<html::Div>::new();
    let pool = StoredValue::new_local(Pool::default());
    Effect::new(move |_| {
        let (Some(header), Some(body)) = (header.get(), body.get()) else { return };
        let (pool_rows, pool_cols) = (pool_rows.get(), pool_cols.get());
        let (first_row, first_col) = (first_row.get(), first_col.get());
        let chosen = picked.get();

        pool.update_value(|pool| {
            if pool.size != (pool_rows, pool_cols) {
                *pool = Pool::build(&header, &body, pool_rows, pool_cols);
            }
            let columns_moved = pool.first_col != Some(first_col);
            pool.first_col = Some(first_col);
            if columns_moved {
                columns.with_value(|names| {
                    for (j, node) in pool.heads.iter().enumerate() {
                        node.set_data(names.get(first_col + j).map_or("", String::as_str));
                    }
                });
            }
            // 每個位置固定顯示「列號除以位置數的餘數」相同的那一列，捲動時只有新進來的列要改寫文字
            for slot in 0..pool_rows {
                let row = first_row + (slot + pool_rows - first_row % pool_rows) % pool_rows;
                let y = (row - first_row) as f64 * ROW_H;
                let _ = pool.rows[slot].style().set_property("transform", &format!("translateY({y}px)"));
                for j in 0..pool_cols {
                    let index = slot * pool_cols + j;
                    let on = chosen.is_some_and(|p| p.contains(row, first_col + j));
                    if pool.picked[index] != on {
                        pool.picked[index] = on;
                        let _ = pool.boxes[index].class_list().toggle_with_force("picked", on);
                    }
                }
                if !columns_moved && pool.shown[slot] == Some(row) {
                    continue;
                }
                pool.shown[slot] = Some(row);
                for j in 0..pool_cols {
                    let index = slot * pool_cols + j;
                    let col = first_col + j;
                    let (text, style) = if row < rows && col < column_count {
                        cell.run((row, col))
                    } else {
                        (String::new(), CellStyle::Plain)
                    };
                    pool.cells[index].set_data(&text);
                    if pool.styles[index] != style {
                        pool.styles[index] = style;
                        pool.boxes[index].set_class_name(style.class());
                        let _ = pool.boxes[index].class_list().toggle_with_force("picked", pool.picked[index]);
                    }
                }
            }
        });
    });

    let mut wheel = ev::Custom::<ev::WheelEvent>::new("wheel");
    wheel.options_mut().set_passive(false);

    let grid = view! {
        <div
            class="grid-viewport"
            node_ref=viewport
            tabindex="0"
            on:scroll=on_scroll
            on:keydown=on_keydown
            on:mousedown=on_mousedown
            on:mousemove=on_mousemove
        >
            <div class="grid-spacer" style:height=px(spacer_h) style:width=px(total_w)>
                <div class="grid-layer" style:width=move || px(size.get().0) style:height=move || px(size.get().1)>
                    <div
                        class="grid-row grid-header"
                        node_ref=header
                        style:transform=move || format!("translateX({}px)", -offset_x())
                    ></div>
                    <div class="grid-clip" style:height=move || px(body_h())>
                        <div
                            class="grid-body"
                            node_ref=body
                            style:transform=move || format!("translate({}px, {}px)", -offset_x(), -offset_y())
                        ></div>
                    </div>
                </div>
            </div>
        </div>
    }
    .into_inner()
    .on(wheel, on_wheel);

    view! {
        <div class="grid-box">
            {grid}
            {move || picked.get().map(|p| {
                let ((top, bottom), (left, right)) = p.bounds();
                view! {
                    <div class="grid-picked">
                        <span class="muted">{tf("已選 {0} 列 × {1} 欄", &[&(bottom - top + 1), &(right - left + 1)])}</span>
                        <button class="btn small" title="Ctrl+C" on:click=move |_| copy(false)>{t("複製")}</button>
                        <button class="btn small" title="Ctrl+Shift+C" on:click=move |_| copy(true)>{t("含欄名複製")}</button>
                        {move || copied.get().map(|partial| {
                            if partial {
                                view! { <span class="tag warn">{t("已複製；過長的內容只有顯示的部分")}</span> }
                            } else {
                                view! { <span class="tag ok">{t("已複製")}</span> }
                            }
                        })}
                    </div>
                }
            })}
        </div>
    }
}

/// 重複使用的列元素與儲存格文字節點
#[derive(Default)]
struct Pool {
    size: (usize, usize),
    heads: Vec<web_sys::Text>,
    rows: Vec<web_sys::HtmlElement>,
    cells: Vec<web_sys::Text>,
    boxes: Vec<web_sys::Element>,
    styles: Vec<CellStyle>,
    /// 每一格目前有沒有標成選取
    picked: Vec<bool>,
    /// 每個位置目前顯示的列
    shown: Vec<Option<usize>>,
    first_col: Option<usize>,
}

impl Pool {
    fn build(header: &web_sys::Element, body: &web_sys::Element, rows: usize, cols: usize) -> Self {
        header.set_text_content(None);
        body.set_text_content(None);
        let heads = (0..cols).map(|_| append_cell(header).1).collect();
        let mut row_elements = Vec::with_capacity(rows);
        let mut cells = Vec::with_capacity(rows * cols);
        let mut boxes = Vec::with_capacity(rows * cols);
        for _ in 0..rows {
            let row = append_div(body, "grid-row");
            for _ in 0..cols {
                let (cell, text) = append_cell(&row);
                boxes.push(cell);
                cells.push(text);
            }
            row_elements.push(row.unchecked_into());
        }

        Self {
            size: (rows, cols),
            heads,
            rows: row_elements,
            cells,
            styles: vec![CellStyle::Plain; rows * cols],
            picked: vec![false; rows * cols],
            boxes,
            shown: vec![None; rows],
            first_col: None,
        }
    }
}

fn append_div(parent: &web_sys::Element, class: &str) -> web_sys::Element {
    let div = document().create_element("div").expect("建立元素");
    div.set_class_name(class);
    parent.append_child(&div).expect("加入元素");

    div
}

fn append_cell(parent: &web_sys::Element) -> (web_sys::Element, web_sys::Text) {
    let text = document().create_text_node("");
    let cell = append_div(parent, "grid-cell");
    cell.append_child(&text).expect("加入文字節點");

    (cell, text)
}
