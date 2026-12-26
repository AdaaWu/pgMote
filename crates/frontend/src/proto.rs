//! 資料表渲染原型：60 欄、100 萬列的假資料

use leptos::prelude::*;

use crate::grid::{CellStyle, Grid};

const ROWS: usize = 1_000_000;
const COLUMNS: usize = 60;

#[component]
pub fn GridProto() -> impl IntoView {
    let columns = (0..COLUMNS).map(|c| format!("col_{c:02}")).collect::<Vec<_>>();

    view! {
        <div class="proto-grid">
            <Grid rows=ROWS columns=columns raw=|(row, col): (usize, usize)| format!("r{}:c{}", row + 1, col) cell=|(row, col): (usize, usize)| (format!("r{}:c{}", row + 1, col), CellStyle::Plain) />
        </div>
    }
}
