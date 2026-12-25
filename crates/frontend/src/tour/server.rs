//! 伺服器頁各分頁的教學章節

use super::{Act, Step, TourDef, Trigger};

const MONITOR: TourDef = TourDef {
    key: "srv-monitor",
    title: "伺服器監控",
    page: "/server",
    trigger: Trigger::Seen("[data-tour=\"srv-mon-charts\"]"),
    steps: &[
        Step { target: "srv-mon-charts", title: "即時圖表", body: "切到「監控」分頁，每 2 秒更新一次，圖上有連線數、執行中、每秒交易、快取命中率，滑過看當時的數值。命中率太低代表常要讀磁碟。", act: Act::Click("[data-tour-tab=\"monitor\"]") },
        Step { target: "srv-mon-sessions", title: "Session 清單", body: "列出每個連線正在跑的語句；有連線被鎖擋住時，上方會寫出誰擋住誰。勾「顯示閒置與背景程序」可看全部。", act: Act::None },
        Step { target: "srv-mon-sessions", title: "取消與終止", body: "每列有「取消語句」和「終止連線」，終止要再按「確定終止」。這是用來處理卡住的語句，導覽中請不要按。", act: Act::None },
        Step { target: "srv-mon-locks", title: "鎖定與預備交易", body: "「鎖定」表顯示誰拿著或等著哪個物件，「等待中」表示被擋住。下方「預備交易」列出尚未完成的兩階段交易。", act: Act::None },
        Step { target: "srv-mon-log", title: "伺服器日誌", body: "按「讀取最後 64 KiB」看伺服器日誌尾端。伺服器要開 logging_collector 才讀得到，否則會顯示原因。", act: Act::None },
    ],
};

const SETTINGS: TourDef = TourDef {
    key: "srv-settings",
    title: "伺服器參數",
    page: "/server",
    trigger: Trigger::Seen("[data-tour=\"srv-set-panel\"]"),
    steps: &[
        Step { target: "srv-set-search", title: "搜尋參數", body: "切到「參數」分頁，在搜尋框輸入名稱、分類或說明。勾「只看改過的」只留下你動過的參數。", act: Act::Click("[data-tour-tab=\"settings\"]") },
        Step { target: "srv-set-apply", title: "生效方式", body: "「重載生效」的參數改完重載就用得到，「需重啟」的要重啟伺服器才生效，「唯讀」不能改。", act: Act::None },
        Step { target: "srv-set-table", title: "修改或恢復預設", body: "點一列參數會開編輯區：「加入變更」記下新值，「恢復預設」把它還原。這時還沒寫進伺服器。", act: Act::None },
        Step { target: "", title: "預覽後再套用", body: "變更會集中在「待套用的變更」，按「預覽語句」看實際會執行的內容，確認後才按「確認並套用」。導覽中不用真的套用。", act: Act::None },
    ],
};

const OPS: TourDef = TourDef {
    key: "srv-ops",
    title: "伺服器操作",
    page: "/server",
    trigger: Trigger::Seen("[data-tour=\"srv-ops-panel\"]"),
    steps: &[
        Step { target: "srv-ops-status", title: "伺服器狀態", body: "切到「操作」分頁，最上面是版本、目前角色、wal_level，以及這是主伺服器還是備援伺服器。", act: Act::Click("[data-tour-tab=\"ops\"]") },
        Step { target: "srv-ops-reload", title: "重載設定", body: "按「重載」讓伺服器重讀設定檔與存取規則。需要重啟的參數不會因此生效。", act: Act::None },
        Step { target: "srv-ops-point", title: "建立還原點", body: "輸入名稱後按「建立」，在日誌留下有名字的位置，時間點還原時可指定還原到這裡。", act: Act::None },
        Step { target: "srv-ops-replay", title: "暫停與恢復重播", body: "「WAL 重播」區塊只在備援伺服器出現，可「暫停重播」或「恢復重播」。連到主伺服器時看不到這一區。", act: Act::None },
        Step { target: "srv-ops-password", title: "變更登入密碼", body: "輸入兩次新密碼再按「變更密碼」，會改這條連線登入角色的密碼，成功後連線會關閉，要回工作區重開。導覽中請不要按。", act: Act::None },
    ],
};

const REMOTE: TourDef = TourDef {
    key: "srv-remote",
    title: "遠端設定檔",
    page: "/server",
    trigger: Trigger::Seen("[data-tour=\"srv-rf-panel\"]"),
    steps: &[
        Step { target: "srv-rf-panel", title: "經 SSH 編輯設定檔", body: "切到「遠端設定檔」分頁，透過 SSH 改主機上的存取規則檔與參數檔。SSH 要先在連線設定的 SSH 區塊填好，臨時連線沒有這個功能。", act: Act::Click("[data-tour-tab=\"remote\"]") },
        Step { target: "", title: "確認主機指紋", body: "在連線設定按「測試並確認主機」會顯示主機金鑰指紋，和主機上的結果核對後按「確認這是我的主機」。之後指紋不符就拒絕連線。", act: Act::None },
        Step { target: "srv-rf-pick", title: "選檔案並讀取", body: "選存取規則檔或參數檔，按「讀取」把內容載入編輯區。路徑由資料庫回報，不能自己指定。", act: Act::None },
        Step { target: "srv-rf-editor", title: "編輯與預覽差異", body: "讀取後在這裡改內容，按「預覽差異」看改了哪幾行，並檢查語法錯誤與被遮蔽的規則。", act: Act::None },
        Step { target: "", title: "套用失敗會自動還原", body: "套用前會先備份原檔，寫入後由資料庫檢查再重載，失敗就還原。只用 SFTP 讀寫，不在主機上執行指令，需要重啟的參數不能經這裡改。", act: Act::None },
    ],
};

pub const CHAPTERS: &[&TourDef] = &[&MONITOR, &SETTINGS, &OPS, &REMOTE];
