//! 工作區相關的教學章節：連線、物件樹、物件分頁、SQL、權限與精靈

use super::{Act, Step, TourDef, Trigger};

/// 還沒開啟的連線的名稱列
const OPEN_CONN: &str = ".conn:not(.open) [data-tour-node=\"conn\"]";
const DB_CARET: &str = "[data-tour-node=\"database:postgres\"] .caret:not(.open)";
const SCHEMA_CARET: &str = "[data-tour-node=\"schema:public\"] .caret:not(.open)";
const TABLE_GROUP_CARET: &str = "[data-tour-node=\"group:table\"] .caret:not(.open)";
const FIRST_TABLE: &str = "[data-tour-node^=\"table:\"]";
const ROLES_CARET: &str = "[data-tour-node=\"roles\"] .caret:not(.open)";
const OBJECT_OPS_TAB: &str = "[data-tour=\"object-sub-ops\"]";

const CONNECTIONS: TourDef = TourDef {
    key: "ws-conn",
    title: "連線管理",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"sidebar-conns\"]"),
    steps: &[
        Step { target: "sidebar-add", title: "新增連線", body: "按「新增」填主機、埠號、資料庫、使用者與密碼，也能設 TLS 與憑證；按「儲存」就記下來。", act: Act::Go("/") },
        Step { target: "sidebar-temp", title: "臨時連線", body: "「臨時」連線不會儲存，帳密只留在記憶體，關閉連線或登出後就消失。", act: Act::None },
        Step { target: "conn-actions", title: "編輯與刪除", body: "每條連線右側有「✎」編輯與「🗑」刪除；連線開啟後多一個「⏏」可以關閉。刪除會一併清掉已儲存的密碼，資料庫本身不受影響。", act: Act::None },
        Step { target: "", title: "測試連線", body: "在新增或編輯視窗按「測試連線」，不用存檔就能確認主機、帳密與 TLS 連不連得上。", act: Act::None },
        Step { target: "", title: "連不上時的診斷", body: "連線失敗會跳出「連不上」視窗，Connection Doctor 逐階段指出卡在哪一步，並給可貼上的存取規則。", act: Act::None },
    ],
};

const TREE: TourDef = TourDef {
    key: "ws-tree",
    title: "物件樹與搜尋",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"link-tree\"]"),
    steps: &[
        Step { target: "link-tree", title: "開啟連線", body: "點連線名稱就會連上，名稱下方出現這條連線的物件樹。", act: Act::Click(OPEN_CONN) },
        Step { target: "tree-db", title: "資料庫與 schema", body: "資料庫左邊的箭頭可展開，裡面是 schema；樣板與無法連入的資料庫會標示並變淡。最下面還有「角色」與「表空間」。", act: Act::None },
        Step { target: "", title: "物件分組", body: "展開 schema 後，結構類（資料表、序列、型別）、程式類（函式、程序、觸發函式）、全文檢索各有節點。資料庫層另有擴充套件、發布與訂閱、外部資料包裝器與外部伺服器。", act: Act::None },
        Step { target: "tree-search", title: "搜尋物件", body: "在搜尋框輸入名稱，會在目前展開的資料庫找 schema、資料表、檢視、索引與函式，點結果直接開啟。", act: Act::None },
        Step { target: "", title: "Ctrl+K 指令面板", body: "按 Ctrl+K（macOS 用 ⌘K）打開指令面板，用鍵盤找指令、分頁與資料庫物件。", act: Act::None },
    ],
};

const OBJECT: TourDef = TourDef {
    key: "ws-object",
    title: "物件分頁",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"object-table\"]"),
    steps: &[
        Step { target: "tree-schema-public", title: "展開資料庫", body: "點資料庫名稱左邊的箭頭，裡面是 schema；這裡先看 postgres 的 public。", act: Act::Click(DB_CARET) },
        Step { target: "tree-group-table", title: "展開 schema", body: "展開 public，下面依種類分成「資料表」「檢視」等節點。", act: Act::Click(SCHEMA_CARET) },
        Step { target: "tree-table", title: "展開資料表", body: "展開「資料表」會列出 public 的資料表，右側灰字是估計列數。", act: Act::Click(TABLE_GROUP_CARET) },
        Step { target: "object-table", title: "開啟資料表", body: "點資料表名稱，右側開成物件分頁，上方是它的名稱與種類。", act: Act::Click(FIRST_TABLE) },
        Step { target: "object-subtabs", title: "各個分頁", body: "「資料」瀏覽與編輯資料，「SQL 定義」是可在空資料庫重放的建立語句，「相依關係」列出它依賴與依賴它的物件。", act: Act::None },
        Step { target: "object-sub-ops", title: "操作與匯入匯出", body: "「操作」預覽語句後修改物件，「匯入匯出」處理 CSV 或文字檔。", act: Act::None },
    ],
};

const DATA: TourDef = TourDef {
    key: "ws-data",
    title: "資料瀏覽與編輯",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"data-filters\"]"),
    steps: &[
        Step { target: "data-filters", title: "篩選與分頁", body: "選欄位與比較方式、填值後按「加入條件」；右側「上一頁」「下一頁」翻頁，「重新整理」重讀資料。", act: Act::Click("[data-tour=\"object-sub-data\"]") },
        Step { target: "data-grid", title: "排序", body: "點欄位標題排序：第一次由小到大，再點由大到小，第三次取消。", act: Act::None },
        Step { target: "data-grid", title: "行內編輯", body: "在格子上點兩下改值，「新增列」加一列，每列最前面可「刪除」。JSON 欄位儲存前會檢查格式。", act: Act::None },
        Step { target: "data-save", title: "儲存與衝突偵測", body: "改動先累積，按「儲存變更」才一次送出，「放棄變更」全部還原。儲存時會比對原值，資料被別人改過就整批復原；沒有主鍵的表只能瀏覽。", act: Act::None },
    ],
};

const OPS: TourDef = TourDef {
    key: "ws-ops",
    title: "操作分頁",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"ops-panel\"]"),
    steps: &[
        Step { target: "ops-panel", title: "操作分頁", body: "這裡分成「建立」「修改」「維護」三區，點一個按鈕，下面就出現它的表單。", act: Act::Click(OBJECT_OPS_TAB) },
        Step { target: "ops-alter", title: "改名、擁有者、刪除", body: "「修改」區有「改名」「變更擁有者」「註解」，最後是標示危險的「刪除」，可選連帶刪除。", act: Act::None },
        Step { target: "ops-maintain", title: "維護", body: "「維護」區有「VACUUM 清理」「ANALYZE 更新統計」「REINDEX 重建索引」等；這幾項在背景執行，進度到背景程序頁看。", act: Act::None },
        Step { target: "ops-preview", title: "先預覽再執行", body: "填好欄位按「預覽語句」，先看到實際要跑的 SQL，確認後才出現「確認並執行」；結果會寫入稽核紀錄。", act: Act::None },
    ],
};

const TRANSFER: TourDef = TourDef {
    key: "ws-transfer",
    title: "匯入匯出",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"transfer-panel\"]"),
    steps: &[
        Step { target: "transfer-panel", title: "匯入匯出分頁", body: "上半是「匯出」，下半是「匯入」；只有資料表能匯入，檢視只能匯出。", act: Act::Click("[data-tour=\"object-sub-transfer\"]") },
        Step { target: "transfer-options", title: "格式選項", body: "可選 CSV 或文字格式、分隔符號、編碼、要哪些欄位、代表 NULL 的字串，以及第一行是不是欄名。", act: Act::None },
        Step { target: "transfer-download", title: "匯出檔案", body: "按「下載檔案」，瀏覽器就會下載照目前選項產生的檔案。", act: Act::None },
        Step { target: "transfer-import", title: "匯入檔案", body: "選檔後按「開始匯入」；任一列出錯預設整批不寫入，PostgreSQL 17 以上可改成「略過該列」。", act: Act::None },
    ],
};

const SQL: TourDef = TourDef {
    key: "ws-sql",
    title: "SQL 分頁",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"sql-editor\"]"),
    steps: &[
        Step { target: "sql-editor", title: "開 SQL 分頁", body: "點連線下的「SQL」（或 Ctrl+Alt+T）開一個專屬這條連線的分頁；輸入時編輯器會依 schema、資料表與欄位補全。", act: Act::Click("[data-tour-node=\"link-sql\"]") },
        Step { target: "sql-run", title: "執行與取消", body: "「▶ 執行」跑游標所在語句（Ctrl+Enter），「執行全部」跑整個分頁；跑太久就按「■ 取消」或 Esc。", act: Act::None },
        Step { target: "sql-tx", title: "交易控制", body: "取消勾選「自動提交」後，每次執行自動開始交易，要按「提交」或「復原」才算數；旁邊的標籤顯示交易狀態。", act: Act::None },
        Step { target: "sql-plan", title: "計畫與格式化", body: "「計畫」看執行計畫但不執行；「實際計畫」會真的執行再復原；「格式化」整理縮排並把關鍵字改大寫。", act: Act::None },
        Step { target: "sql-history", title: "歷史與常用語句", body: "「歷史」列出跑過的查詢，「常用」存目前內容並可綁快捷鍵，點一下插入游標處。資料庫的警告與通知在結果區的「訊息」分頁。", act: Act::None },
        Step { target: "sql-results", title: "結果、圖表與檔案", body: "結果可按「圖表」畫長條圖或折線圖，按「匯出 CSV」「匯出 JSON」存檔；工具列的「開啟」「儲存」讀寫 .sql 檔。", act: Act::None },
    ],
};

const ROLES: TourDef = TourDef {
    key: "ws-roles",
    title: "權限管理",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"object-role\"]"),
    steps: &[
        Step { target: "tree-roles", title: "找到角色", body: "角色在物件樹最下面，和資料庫同一層。", act: Act::None },
        Step { target: "tree-role", title: "展開角色", body: "展開後列出所有角色；不能登入的會變淡，superuser 會標註。", act: Act::Click(ROLES_CARET) },
        Step { target: "object-role", title: "開啟角色", body: "點一個角色，右側開成角色分頁。", act: Act::Click("[data-tour=\"tree-role\"]") },
        Step { target: "ops-panel", title: "角色屬性與群組", body: "「操作」分頁可「建立角色」「修改屬性」「變更密碼」「加入群組」「移出群組」「改名」「刪除」。", act: Act::Click(OBJECT_OPS_TAB) },
        Step { target: "ops-panel", title: "擁有物件", body: "「轉移擁有的物件（此資料庫）」把物件交給別的角色，「清除擁有的物件與授權（此資料庫）」清完才能刪除角色。", act: Act::None },
        Step { target: "", title: "授權與預設權限", body: "資料表、schema 等物件的「操作」分頁有「授權或撤銷」；schema 另有「預設權限」，設定之後新建物件自動帶的授權。", act: Act::None },
    ],
};

const CREATE: TourDef = TourDef {
    key: "ws-create",
    title: "建立精靈",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"create-view\"]"),
    steps: &[
        Step { target: "create-kinds", title: "開啟建立精靈", body: "點連線下的「建立」，在目前展開的資料庫建立物件；上方切換「資料表」「索引」「Schema」。", act: Act::Click("[data-tour-node=\"link-create\"]") },
        Step { target: "create-columns", title: "建立資料表", body: "選 schema、填名稱，在表格設定每個欄位的名稱、型別、可為 NULL、預設值、主鍵與自動編號，「新增欄位」可加欄。", act: Act::Click("[data-tour-node=\"create-kind-table\"]") },
        Step { target: "create-index-cols", title: "建立索引", body: "選資料表後依點選順序挑欄位，可設唯一、不鎖表建立與索引方法。", act: Act::Click("[data-tour-node=\"create-kind-index\"]") },
        Step { target: "create-schema-owner", title: "建立 Schema", body: "只要填名稱，擁有者可以不填。", act: Act::Click("[data-tour-node=\"create-kind-schema\"]") },
        Step { target: "create-preview", title: "先預覽再建立", body: "按「預覽語句」先看 SQL，確認後按「確認並建立」；建好後重新整理左側清單就會看到。", act: Act::None },
    ],
};

const ACCESS: TourDef = TourDef {
    key: "ws-access",
    title: "使用者與存取規則",
    page: "/",
    trigger: Trigger::Seen("[data-tour=\"wizard-form\"]"),
    steps: &[
        Step { target: "wizard-form", title: "使用者與網段精靈", body: "點連線下的「精靈」，填使用者名稱、密碼（可「重新產生」）、資料庫與權限（唯讀、讀寫、全部）。", act: Act::Click("[data-tour-node=\"link-wizard\"]") },
        Step { target: "wizard-cidr", title: "來源網段", body: "填允許連入的位址範圍，單一主機用 /32，再選認證方式；可勾「只允許加密連線」。", act: Act::None },
        Step { target: "wizard-preview", title: "預覽語句", body: "「預覽語句」列出要執行的建使用者與授權語句，確認後在同一個交易內執行，也會產生要加進存取規則檔的規則行。", act: Act::None },
        Step { target: "hba-view", title: "存取規則檢視", body: "點連線下的「規則」，依檔案順序唯讀列出規則，並標示被前面規則遮蔽或有錯誤的行。", act: Act::Click("[data-tour-node=\"link-hba\"]") },
        Step { target: "hba-edit", title: "套用規則檔", body: "pgMote 與資料庫在同一台主機時才有「編輯規則檔」；預覽差異後套用，會先備份、驗證並重新載入，失敗自動還原。", act: Act::None },
    ],
};

pub const CHAPTERS: &[&TourDef] = &[&CONNECTIONS, &TREE, &OBJECT, &DATA, &OPS, &TRANSFER, &SQL, &ROLES, &CREATE, &ACCESS];
