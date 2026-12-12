//! 各功能頁的說明手冊：能做什麼、怎麼開始、注意事項

use leptos::prelude::*;

/// 一頁的說明內容
pub struct Guide {
    pub abilities: &'static [&'static str],
    pub steps: &'static [&'static str],
    pub notes: &'static [&'static str],
}

pub const TERMINAL: Guide = Guide {
    abilities: &[
        "在瀏覽器裡使用真正的 psql，指令與輸出格式和本機 psql 相同",
        "\\d 系列看結構、\\x 直式顯示、\\timing 顯示耗時、\\watch 定時重跑",
        "同時開最多 3 個終端機，各自有分頁與輸入紀錄",
        "執行中的查詢可以中斷，密碼提示時輸入會遮蔽",
    ],
    steps: &[
        "上方選連線與資料庫，按「開啟」",
        "在最下面的輸入框打指令或 SQL，按 Enter 送出；SQL 以分號結尾才會執行",
        "用完按分頁上的「關閉」；30 分鐘沒有輸入會自動關閉",
    ],
    notes: &[
        "快捷鍵：Enter 送出、上下鍵翻輸入紀錄、Ctrl+C 中斷查詢（輸入框沒選取文字時）",
        "會寫檔、執行主機指令、切換連線的指令會被擋下，例如 \\!、\\copy、\\o、\\i、\\c",
        "字串裡有反斜線（例如 E'\\n'）也會被擋，這類查詢請改用工作區的 SQL 分頁",
        "要換資料庫就另開一個終端機",
    ],
};

/// 可收合的說明手冊；children 放這頁專屬的互動內容
#[component]
pub fn PageGuide(guide: &'static Guide, #[prop(optional)] open: bool, #[prop(optional)] children: Option<Children>) -> impl IntoView {
    let list = |items: &'static [&'static str]| items.iter().map(|item| view! { <li>{*item}</li> }).collect_view();
    view! {
        <details class="page-guide" open=open>
            <summary>"說明手冊：這頁能做什麼"</summary>
            <h3>"能做什麼"</h3>
            <ul class="plain">{list(guide.abilities)}</ul>
            <h3>"怎麼開始"</h3>
            <ol class="plain">{list(guide.steps)}</ol>
            {children.map(|c| c())}
            <h3>"注意"</h3>
            <ul class="plain">{list(guide.notes)}</ul>
        </details>
    }
}
