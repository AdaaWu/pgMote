//! 各功能頁的說明手冊：能做什麼、怎麼開始、注意事項

use crate::i18n::t;
use leptos::{ev, prelude::*};

use crate::icons::Icon;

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

pub const DEBUGGER: Guide = Guide {
    abilities: &[
        "逐步執行 PL/pgSQL 函式與程序，每一行停下來看變數",
        "點行號設中斷點，按「繼續」跑到下一個中斷點",
        "變數的值點兩下可以修改，改完繼續執行就會用新值",
        "呼叫堆疊點一層，看外層函式的變數與原始碼",
        "間接模式等應用程式或其他連線呼叫函式時停住",
    ],
    steps: &[
        "在工作區點一個函式或程序，物件分頁上方按「除錯」",
        "填參數、選模式，按「開始除錯」，會切到這一頁並停在第一個語句",
        "用「逐步進入」「逐步跳過」「繼續」執行，跑完下方顯示結果與通知",
    ],
    notes: &[
        "快捷鍵：F11 逐步進入、F10 逐步跳過、F5 繼續（這一頁的 F5 不會重新整理）",
        "資料庫要建立 pldbgapi 擴充套件、預載 plugin_debugger，並用超級使用者連線",
        "只能除錯 PL/pgSQL；同時最多 2 個除錯階段，30 分鐘沒有操作自動結束",
        "重新整理瀏覽器後分頁會消失，伺服器上的階段閒置 30 分鐘後自動結束",
    ],
};

pub const WORKSPACE: Guide = Guide {
    abilities: &[
        "「總覽」用地圖看整個資料庫：方塊越大資料越多，顏色越深讀取越多，並列出需要留意的地方",
        "左側物件樹依用途分類，點物件看「資料」「結構」「統計」「相依關係」「SQL 定義」；修改在「操作」，資料表另有「匯入匯出」",
        "上方搜尋（Ctrl+K）直接找物件、功能頁與指令",
        "連線可以分組、加標籤與顏色，拖到分組上就能換組；也可以共用給別的帳號或角色",
        "連線下有四個按鈕：「SQL」寫查詢、「建立」新增資料表、檢視、函式、資料庫等、「使用者」新增帳號與權限、「規則」看誰能連入",
    ],
    steps: &[
        "左側按「新增」填連線資料（只想用一次就按「臨時」）",
        "點連線開啟，右邊會出現這個資料庫的總覽",
        "點地圖上的資料表或左側的物件看內容，或按連線下的「SQL」開 SQL 分頁",
    ],
    notes: &[
        "其他頁（關聯圖、結構比對、終端機、伺服器、備份還原）都要先在這裡開啟連線",
        "「操作」分頁會先預覽語句，確認才執行；刪除與 TRUNCATE 無法復原",
        "臨時連線不會儲存，關閉後要重新填寫",
        "共用只給連線的位置：對方要用自己的資料庫帳號與密碼，你的帳密、憑證與連入後執行的語句都不會給對方",
        "連線側欄的「更多」可以匯入 pgAdmin 的 servers.json，也可以匯出；檔案不含密碼與私鑰",
        "連線側欄右邊的邊線可以拖曳調整寬度，點兩下還原；左上的按鈕可收起",
        "SQL 分頁用 Ctrl+Enter 執行游標所在語句，Ctrl+Shift+Enter 執行全部",
        "結果表格可拖曳選取，Ctrl+C 複製、Ctrl+Shift+C 連欄名一起複製",
        "重新整理後，分頁與沒存檔的 SQL 會接回來；登出就清掉",
    ],
};

pub const AUDIT: Guide = Guide {
    abilities: &[
        "列出登入、連線、操作等事件，標示成功或失敗",
        "每筆有時間、帳號、來源位址、連線名稱與對象",
        "用右上角的篩選只看某一類事件或某個帳號",
    ],
    steps: &[
        "從左側功能列進入「稽核紀錄」，預設列出最新的紀錄",
        "需要時用事件篩選縮小範圍",
        "按「載入更舊的紀錄」往前翻",
    ],
    notes: &[
        "紀錄只能新增，不能修改或刪除",
        "紀錄不含密碼、SQL 全文與查詢結果",
    ],
};

pub const USERS: Guide = Guide {
    abilities: &[
        "每個人用自己的帳號登入，連線、偏好、查詢歷史、常用語句互相看不到",
        "角色決定能用哪些功能；內建三個角色，也可以自己組合權限",
        "停用、換角色、重設密碼、刪除都立刻生效，對方馬上被登出",
        "刪除帳號時可以把連線轉給別人，已存的密碼照常能用",
    ],
    steps: &[
        "按「新增帳號」，填帳號名稱、角色與第一組密碼",
        "把帳號與密碼交給對方；對方第一次登入會先換成自己的密碼",
        "需要不同的權限組合時，到「角色」分頁按「新增角色」",
    ],
    notes: &[
        "這裡的權限只管 pgMote 的功能；能不能讀寫資料由 PostgreSQL 的角色決定",
        "想讓人只能查詢，請給他唯讀的資料庫帳號",
        "啟用中的管理員至少要留一個；你不能停用、刪除自己或換自己的角色",
        "管理員忘記密碼時，在主機上執行 pgmote reset-admin",
    ],
};

pub const BATCH: Guide = Guide {
    abilities: &[
        "一次測試多條連線，馬上知道哪一台連不上、卡在哪裡",
        "對多條連線執行同一個查詢，每條連線各自列出結果",
        "用分組與標籤快速挑選連線",
    ],
    steps: &[
        "在左邊勾選連線，或按上方的分組、標籤一次選好",
        "選「測試連線」或「執行唯讀查詢」，查詢要填 SQL",
        "按「執行」；先完成的先顯示，執行中可以按「停止」",
    ],
    notes: &[
        "查詢在唯讀交易中執行，一次只收一個語句，寫入資料的語句會失敗",
        "一次最多 50 條連線，同時執行 5 條；每條最多 30 秒、列出前 100 列",
        "每次都要輸入密碼的連線不能放進批次",
    ],
};

pub const JOBS: Guide = Guide {
    abilities: &[
        "列出維護、匯入匯出、備份還原等背景程序與狀態",
        "點一筆展開伺服器輸出",
        "執行中的程序可按「終止」；已結束的可按「清除」",
    ],
    steps: &[
        "在工作區「操作」分頁執行 VACUUM 等維護，或到「備份還原」開始備份",
        "回到「背景程序」頁看進度",
        "點那一筆看輸出與錯誤訊息",
    ],
    notes: &[
        "登出後清單清空",
        "「終止」會中斷正在跑的作業，已做的部分不一定能回復",
    ],
};

pub const BACKUPS: Guide = Guide {
    abilities: &[
        "備份單一資料庫、全域物件（角色、表空間）或整台伺服器",
        "單一資料庫可選自訂、純文字 SQL、tar 格式，也可只含部分 schema 或資料表",
        "可選只有結構、只有資料，並可不輸出擁有者與權限",
        "備份檔可「下載」「上傳備份檔」「刪除」，或按「還原…」還原到指定資料庫",
    ],
    steps: &[
        "先在工作區開啟連線，到這頁選連線、範圍、格式與內容",
        "按「開始備份」，到「背景程序」頁看進度",
        "在備份檔清單按「還原…」，選目標資料庫後按「開始還原」",
    ],
    notes: &[
        "主機要裝好 PostgreSQL 用戶端工具；「建立備份」下方顯示「找不到」就無法備份或還原",
        "全域物件與整台伺服器只能用純文字 SQL，純文字備份還原時整份執行",
        "勾「先刪除同名物件」會先刪掉目標資料庫的同名物件，無法復原",
        "「刪除」備份檔無法復原",
    ],
};

pub const SERVER: Guide = Guide {
    abilities: &[
        "「監控」分頁：連線數、每秒交易、快取命中率即時圖，滑過看當時的數值；連線額度、鎖定與被擋住的連線",
        "「監控」分頁：可取消語句、終止連線，讀取伺服器日誌（需開啟 logging_collector）",
        "「參數」分頁：搜尋參數、看生效方式，修改後先預覽語句再套用",
        "「複寫」分頁：哪些節點在接收這台的資料、各落後多少，以及複寫槽保留了多少 WAL",
        "「操作」分頁：重載設定、建立還原點、暫停與恢復 WAL 重播、變更連線的登入密碼",
        "「遠端設定檔」分頁：經 SSH 讀取、編輯、預覽差異並套用存取規則檔與參數檔",
    ],
    steps: &[
        "先在工作區開啟連線，在這頁右上角選連線",
        "切到要用的分頁",
        "改參數或設定檔時，先按「預覽語句」或「預覽差異」，確認後才套用",
    ],
    notes: &[
        "臨時連線沒有 SSH 設定，不能用「遠端設定檔」；請先儲存連線並填寫 SSH",
        "需要重啟的參數寫入後要自己重啟伺服器才生效；「遠端設定檔」不能修改這類參數",
        "「變更密碼」成功後這條連線會關閉，要重新開啟",
        "WAL 重播只在備援伺服器可用，還沒有備援伺服器實測過",
    ],
};

pub const ERD: Guide = Guide {
    abilities: &[
        "畫出所選 schema 的資料表、欄位、主鍵、外鍵與關聯線",
        "依參照方向由左到右排列：左邊是被參照的表，右邊是參照它的表",
        "拖曳表頭移動資料表，「重新排列」恢復預設排版；可縮放或看整張圖",
        "「匯出 SVG」下載圖檔，放進文件或簡報",
        "用文字描述新表與關聯，預覽語句後建立",
    ],
    steps: &[
        "先在工作區開啟連線，到這頁選連線、資料庫與 Schema",
        "拖曳表頭整理版面",
        "要新增表，在「設計新表」寫描述，按「預覽語句」檢查",
        "確認無誤按「建立」",
    ],
    notes: &[
        "虛線框是其他 schema 被參照的表",
        "「建立」直接在資料庫執行，請先用「預覽語句」檢查；任何一句失敗整批回復",
    ],
};

pub const COMPARE: Guide = Guide {
    abilities: &[
        "比對來源與目標兩個 schema 的結構差異",
        "統計只有來源有、只有目標有、不同、相同的數量",
        "用「清單」或「圖」檢視，點一個物件看兩邊定義與要執行的語句",
        "產生同步腳本，可「複製」「下載」或「在 SQL 分頁開啟」",
    ],
    steps: &[
        "先在工作區開啟連線，分別選來源與目標的連線、資料庫、schema",
        "按「比對」",
        "看清單或圖，點物件確認差異",
        "把同步腳本在 SQL 分頁開啟，檢查後再執行",
    ],
    notes: &[
        "腳本不會自動執行，要貼到 SQL 分頁自己跑",
        "勾「包含刪除語句」後腳本會刪掉目標多出的物件；「破壞性」欄標「是」的要特別檢查",
        "腳本會讓目標變成和來源一樣，來源與目標不要選反",
    ],
};

pub const PREFS: Guide = Guide {
    abilities: &[
        "選語系：繁體中文、English、简体中文",
        "選主題：跟隨系統、淺色、深色",
        "設定查詢結果列數上限（100 到 100000）",
        "設定存到伺服器，換瀏覽器登入也沿用",
    ],
    steps: &[
        "按右上角「設定」，選「偏好設定」",
        "選主題，立即套用",
        "選語系或輸入列數上限，按「儲存」",
    ],
    notes: &[
        "語系與列數上限要按「儲存」才生效；列數上限從下一次執行查詢起適用",
        "結果超過上限的列會捨棄，並提示結果不完整",
    ],
};

pub const PASSWORD: Guide = Guide {
    abilities: &[
        "變更你自己登入 pgMote 的密碼",
        "需輸入目前的密碼，新密碼輸入兩次確認",
    ],
    steps: &[
        "按右上角你的帳號名稱，選「變更密碼」",
        "填目前的密碼與兩次新密碼",
        "按「變更密碼」，之後用新密碼重新登入",
    ],
    notes: &[
        "新密碼至少 12 個字元",
        "變更後你在所有瀏覽器都會被登出，已開啟的資料庫連線會關閉",
    ],
};

/// 標題旁的 ⓘ：滑過顯示說明手冊，點一下固定；children 放這頁專屬的互動內容
#[component]
pub fn PageGuide(guide: &'static Guide, #[prop(optional)] children: Option<Children>) -> impl IntoView {
    let pinned = RwSignal::new(false);
    let hover = RwSignal::new(false);
    let shown = move || pinned.get() || hover.get();
    let button = NodeRef::<leptos::html::Button>::new();
    let close = move || {
        pinned.set(false);
        hover.set(false);
    };
    let outside = window_event_listener(ev::mousedown, move |_| close());
    let escape = window_event_listener(ev::keydown, move |event| {
        if event.key() == "Escape" && shown() {
            close();
            if let Some(button) = button.get_untracked() {
                let _ = button.focus();
            }
        }
    });
    on_cleanup(move || {
        outside.remove();
        escape.remove();
    });
    let list = |items: &'static [&'static str]| items.iter().map(|item| view! { <li>{t(item)}</li> }).collect_view();
    view! {
        <div
            class="guide"
            on:mouseenter=move |_| hover.set(true)
            on:mouseleave=move |_| hover.set(false)
            on:mousedown=|event| event.stop_propagation()
        >
            <button
                node_ref=button
                type="button"
                class="guide-btn"
                class:active=move || pinned.get()
                aria-label=t("說明手冊：這頁能做什麼")
                aria-expanded=move || shown().to_string()
                on:click=move |_| pinned.update(|value| *value = !*value)
            >
                <Icon name="info" />
            </button>
            <div class="guide-pop" class:hidden=move || !shown()>
                <div class="guide-body" role="note">
                    <h3>{t("能做什麼")}</h3>
                    <ul class="plain">{list(guide.abilities)}</ul>
                    <h3>{t("怎麼開始")}</h3>
                    <ol class="plain">{list(guide.steps)}</ol>
                    {children.map(|c| c())}
                    <h3>{t("注意")}</h3>
                    <ul class="plain">{list(guide.notes)}</ul>
                </div>
            </div>
        </div>
    }
}
