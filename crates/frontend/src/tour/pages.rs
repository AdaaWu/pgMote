//! 各功能頁的教學：第一次進到該頁自動開始

use super::{Act, Step, TourDef, Trigger};

pub const MAIN: TourDef = TourDef {
    key: "main",
    title: "認識工作區",
    page: "/",
    trigger: Trigger::Route("/"),
    steps: &[
        Step { target: "", title: "歡迎使用 pgMote", body: "先用幾步認識工作區。想把全部功能一次看完，就按「完整導覽」，會自動帶你走過每一頁。隨時可以按「略過」。", act: Act::None },
        Step { target: "sidebar-add", title: "第一步：新增連線", body: "按「新增」填主機、埠、帳號與密碼，存起來下次直接用。只想用一次就按旁邊的「臨時」。邊線可以拖曳調整寬度。", act: Act::None },
        Step { target: "sidebar-conns", title: "開啟連線", body: "點一下連線名稱就會連上資料庫：下面出現依用途分類的物件樹，右邊出現這個資料庫的總覽。", act: Act::None },
        Step { target: "tab-overview", title: "總覽", body: "開啟連線後，這裡用地圖呈現整個資料庫：方塊越大資料越多，顏色越深讀取越多。點方塊就開啟那張表。", act: Act::None },
        Step { target: "topbar-nav", title: "切換功能頁", body: "左側功能列依用途分成「資料」「設計」「開發」「維運」。最下面的「收合」只留圖示。每頁第一次打開都有自己的教學。", act: Act::None },
        Step { target: "topbar-prefs", title: "你的帳號", body: "這裡顯示目前登入的帳號。點開後「偏好設定」可換語言與主題、設定查詢結果最多顯示幾列；變更密碼、兩階段驗證與登出也在這裡。", act: Act::None },
        Step { target: "topbar-tour", title: "教學目錄", body: "按這裡打開教學目錄：可以繼續完整導覽，或挑一章重看。每頁標題旁的 ⓘ 是說明手冊，滑過就顯示，點一下固定。", act: Act::None },
    ],
};

pub const TERMINAL: TourDef = TourDef {
    key: "terminal",
    title: "網頁版 psql 終端機",
    page: "/terminal",
    trigger: Trigger::Route("/terminal"),
    steps: &[
        Step { target: "terminal-open", title: "開一個 psql", body: "選連線與資料庫後按「開啟」，就會在下面出現一個真正的 psql。", act: Act::None },
        Step { target: "terminal-guide", title: "不知道打什麼？", body: "點標題旁的 ⓘ 打開說明手冊，點常用指令（例如 \\dt 列出資料表）就會填進輸入框，按 Enter 執行。", act: Act::None },
        Step { target: "", title: "安全限制", body: "會寫檔、執行主機指令、切換連線的指令會被擋下，畫面會顯示原因。Ctrl+C 可以中斷跑太久的查詢。", act: Act::None },
    ],
};

pub const DEBUGGER: TourDef = TourDef {
    key: "debugger",
    title: "預存程序除錯器",
    page: "/debugger",
    trigger: Trigger::Route("/debugger"),
    steps: &[
        Step { target: "", title: "逐行看函式怎麼跑", body: "除錯器讓 PL/pgSQL 函式一行一行執行，每一步都能看變數的值，找出算錯的地方。", act: Act::None },
        Step { target: "debugger-empty", title: "從函式開始", body: "到工作區點一個函式或程序，物件分頁上方按「除錯」，填參數後按「開始除錯」就會來到這一頁。", act: Act::None },
        Step { target: "debugger-toolbar", title: "逐步與繼續", body: "「逐步進入」會走進被呼叫的函式，「逐步跳過」只走到下一行，「繼續」跑到下一個中斷點。快捷鍵 F11、F10、F5。", act: Act::None },
        Step { target: "debugger-source", title: "中斷點", body: "點原始碼左邊的行號就會標紅，按「繼續」會停在那一行；再點一次取消。", act: Act::None },
        Step { target: "debugger-vars", title: "看與改變數", body: "右邊列出這一行當下的變數；在值上點兩下可以改，按 Enter 送出，之後的執行就用新值。", act: Act::None },
        Step { target: "", title: "使用前提", body: "資料庫要建立 pldbgapi 擴充套件、預載 plugin_debugger，並用超級使用者連線；條件不符時「除錯」視窗會寫出原因。", act: Act::None },
    ],
};

pub const AUDIT: TourDef = TourDef {
    key: "audit",
    title: "稽核紀錄",
    page: "/audit",
    trigger: Trigger::Route("/audit"),
    steps: &[
        Step { target: "audit-filter", title: "挑事件種類", body: "用這個下拉選單只看一種事件，例如「登入」或「建立備份」；左邊可以填帳號名稱，只看某個人的紀錄。", act: Act::None },
        Step { target: "audit-list", title: "稽核清單", body: "每一列是一次操作，記錄時間、事件、成功或失敗、帳號、來源位址與連線。最新的在最上面。", act: Act::None },
        Step { target: "", title: "看更舊的紀錄", body: "清單超過一頁時，下方會出現「載入更舊的紀錄」。紀錄只能新增，不會記密碼、SQL 全文與查詢結果。", act: Act::None },
    ],
};

pub const USERS: TourDef = TourDef {
    key: "users",
    title: "帳號與角色",
    page: "/users",
    trigger: Trigger::Route("/users"),
    steps: &[
        Step { target: "users-add", title: "讓別人也能登入", body: "按「新增帳號」填帳號名稱、角色與第一組密碼；對方第一次登入時會先換成自己的密碼。", act: Act::None },
        Step { target: "users-list", title: "帳號清單", body: "每個帳號的角色、狀態、連線數與最後登入時間。右邊可以編輯、重設密碼、刪除，動作立刻生效。", act: Act::None },
        Step { target: "users-roles", title: "角色決定能用什麼", body: "內建管理員、開發者、一般使用者三個角色；到「角色」分頁可以自己組合權限。資料能不能改由 PostgreSQL 的角色決定。", act: Act::None },
    ],
};

pub const BATCH: TourDef = TourDef {
    key: "batch",
    title: "批次",
    page: "/batch",
    trigger: Trigger::Route("/batch"),
    steps: &[
        Step { target: "batch-pick", title: "選擇連線", body: "勾選要一起處理的連線；上方的按鈕可以一次選好全部、某個分組或某個標籤。", act: Act::None },
        Step { target: "batch-action", title: "測試或查詢", body: "「測試連線」確認每一台連不連得上；「執行唯讀查詢」把同一個 SQL 送到每一台，在唯讀交易中執行。", act: Act::None },
        Step { target: "batch-results", title: "逐台結果", body: "先完成的先顯示，每條連線一張卡片，列出版本、耗時、結果或錯誤原因。", act: Act::None },
    ],
};

pub const CLOUD: TourDef = TourDef {
    key: "cloud",
    title: "雲端",
    page: "/cloud",
    trigger: Trigger::Route("/cloud"),
    steps: &[
        Step { target: "cloud-accounts", title: "雲端帳戶", body: "支援 Amazon RDS、Azure、Google Cloud SQL 與 pgEdge Starfleet。填一組憑證，驗證通過才會加密存起來，只有你能用。", act: Act::None },
        Step { target: "cloud-work", title: "執行個體", body: "列出這個帳戶的 PostgreSQL。按「匯入成連線」會自動填好主機、埠與加密方式；連不到時按「允許連入」加上 pgMote 主機的 IP。", act: Act::None },
        Step { target: "", title: "部署新的", body: "選地區、版本與規格就能建立新的執行個體，送出後雲端開始計費。管理員密碼只顯示一次，完成後會自動多一條連線。", act: Act::None },
    ],
};

pub const JOBS: TourDef = TourDef {
    key: "jobs",
    title: "背景程序",
    page: "/jobs",
    trigger: Trigger::Route("/jobs"),
    steps: &[
        Step { target: "jobs-intro", title: "背景程序是什麼", body: "維護、匯入匯出、備份還原與雲端部署都在背景跑，開始後會列在這裡。登出後清單會清空。", act: Act::None },
        Step { target: "jobs-list", title: "程序清單", body: "每筆顯示內容、種類、連線、花了多久與狀態。點一筆會展開伺服器輸出。", act: Act::None },
        Step { target: "", title: "終止與清除", body: "執行中的程序有「終止」按鈕；結束的程序改成垃圾桶圖示，按了就從清單移除。清單每 2 秒自動更新。", act: Act::None },
    ],
};

pub const BACKUPS: TourDef = TourDef {
    key: "backups",
    title: "備份與還原",
    page: "/backups",
    trigger: Trigger::Route("/backups"),
    steps: &[
        Step { target: "backups-form", title: "選要備份什麼", body: "先選「連線」與「範圍」，再選資料庫、格式與內容。需要先在工作區開啟連線，下拉選單才有選項。", act: Act::None },
        Step { target: "backups-start", title: "開始備份", body: "按「開始備份」會在背景產生備份檔，進度可到「背景程序」頁看。", act: Act::None },
        Step { target: "backups-upload", title: "上傳現成備份", body: "手上已有備份檔時，選檔後按「上傳備份檔」，就會出現在下方清單。", act: Act::None },
        Step { target: "backups-files", title: "備份檔清單", body: "列出自己的備份檔，別的帳號看不到。每個備份檔可按「下載」、「還原…」或「刪除」，還原前會讓你選目標資料庫。", act: Act::None },
        Step { target: "", title: "還原前先小心", body: "勾「先刪除同名物件（危險）」會覆蓋目標資料庫的同名物件，確認目標資料庫選對再按「開始還原」。", act: Act::None },
    ],
};

pub const FILES: TourDef = TourDef {
    key: "files",
    title: "我的檔案",
    page: "/files",
    trigger: Trigger::Route("/files"),
    steps: &[
        Step { target: "files-list", title: "自己的檔案空間", body: "放在伺服器上，只有你看得到。點資料夾進去，右側可以下載、改名或搬移、刪除。", act: Act::None },
        Step { target: "files-upload", title: "上傳檔案", body: "按這裡選檔，或把檔案直接拖進清單。備份、還原、匯入、匯出與 SQL 分頁都能用這裡的檔案。", act: Act::None },
        Step { target: "files-usage", title: "用量", body: "這裡顯示已用的空間與上限，到上限就不能再寫入。", act: Act::None },
    ],
};

pub const SERVER: TourDef = TourDef {
    key: "server",
    title: "伺服器管理",
    page: "/server",
    trigger: Trigger::Route("/server"),
    steps: &[
        Step { target: "server-link", title: "選連線", body: "先選要管理的連線，下面的內容都屬於這條連線的伺服器。沒有連線時先回工作區開啟一個。", act: Act::None },
        Step { target: "server-tabs", title: "上方分頁", body: "「監控」看即時狀態，「複寫」看備援節點與落後量，「參數」查與改伺服器設定，「操作」做伺服器層動作，「遠端設定檔」編輯主機上的設定檔。", act: Act::None },
        Step { target: "", title: "改參數的流程", body: "在「參數」分頁點一列參數，按「加入變更」，再「預覽語句」確認內容，最後「確認並套用」。標示「需重啟」的參數要重啟伺服器才生效。", act: Act::None },
    ],
};

pub const ERD: TourDef = TourDef {
    key: "erd",
    title: "ERD 關聯圖",
    page: "/erd",
    trigger: Trigger::Route("/erd"),
    steps: &[
        Step { target: "erd-pick", title: "選要畫哪個 schema", body: "依序選「連線」、「資料庫」、「Schema」，下面就會畫出這個 schema 的資料表與關聯：左邊是被參照的表，右邊是參照它的表。", act: Act::None },
        Step { target: "erd-reload", title: "重新讀取", body: "資料庫結構改過之後按「重新讀取」，圖會更新。表頭可以拖曳；圖亂了就按「重新排列」。", act: Act::None },
        Step { target: "erd-export", title: "匯出圖檔", body: "按「匯出 SVG」把目前的圖存成檔案，可放進文件或簡報。", act: Act::None },
        Step { target: "erd-design", title: "設計新表", body: "在這裡用文字寫表與欄位，按「預覽語句」先看會執行什麼，確認後再按「建立」。", act: Act::None },
    ],
};

pub const COMPARE: TourDef = TourDef {
    key: "compare",
    title: "結構比對",
    page: "/compare",
    trigger: Trigger::Route("/compare"),
    steps: &[
        Step { target: "compare-sides", title: "選來源與目標", body: "左邊「來源」、右邊「目標」各選連線、資料庫與 schema。比對結果會告訴你目標要怎麼改才會跟來源一樣。", act: Act::None },
        Step { target: "compare-drops", title: "要不要包含刪除", body: "勾「包含刪除語句」，產生的語句會連目標多出來的物件一起刪掉。不確定就先不勾。", act: Act::None },
        Step { target: "compare-run", title: "開始比對", body: "按「比對」後，上方會顯示只有來源有、只有目標有、不同、相同的數量。", act: Act::None },
        Step { target: "", title: "看結果與語句", body: "比對完成後，可用「清單」或「圖」兩種方式看差異，下方的「同步腳本」可「複製」、「下載」或「在 SQL 分頁開啟」。腳本不會自動執行，請檢查後再跑。", act: Act::None },
    ],
};

