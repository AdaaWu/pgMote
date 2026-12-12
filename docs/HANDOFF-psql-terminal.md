# 交辦：P4 網頁版 psql 終端機

## 重點

- 設計已定案：SD 的「90–94 網頁版 psql 終端機」、驗收條件 33、決策 D56；照這三處做，不重新設計。
- 範圍：後端 5 個端點、設定 `[terminal] enabled`、前端「終端機」頁；不新增相依套件。
- 待做的第一步：把共用型別寫進 shared 套件並單獨提交（合約先行）。
- 最大風險：輸入檢查漏掉能在主機執行指令或讀寫檔案的 psql 指令；這段由主控讀過差異再提交。
- 完成後：在 PostgreSQL 18 與 14 跑驗收 33.1 到 33.10，勾清單、更新「目前進度」。

## 步驟

① 共用型別
  ↓
② 設定檔
  ↓
③ 後端終端機模組
  ↓
④ 前端頁面
  ↓
⑤ 實測與收尾

① 共用型別：`TerminalList`（enabled、supported、psql、items）、`TerminalInfo`（id、link_name、database、started_at、running）、`TerminalOpen`（database 可省略）、`TerminalOutput`（next、data、running、secret）、`TerminalInput`（line 可省略、interrupt 預設 false）。提交 `docs(sd)` 與 `feat(shared)`。

② 設定檔：config 加 `[terminal] enabled = false`，未知鍵仍拒絕。

③ 後端：新模組放終端機表，掛在全域狀態；登入狀態結束時一併關閉。
- 虛擬終端用 libc 的 openpty，子程序 setsid 後設控制終端；關回顯與行編輯，保留中斷訊號。整段只在 unix 編譯，Windows 回 422。
- psql 參數、環境變數、HOME 暫存目錄照 SD；連線環境變數重用備份模組的工具環境函式（改成 pub(crate)）。
- 讀輸出用獨立執行緒，存最後 1 MiB，去控制序列與歸位字元，UTF-8 斷在半個字時留到下一塊；長輪詢最多 25 秒。
- 輸入檢查寫成純函式，照 SD 的允許清單；中斷送 0x03。
- 30 分鐘無輸入自動關；開啟、關閉、被擋都記稽核。

④ 前端：頂列加「終端機」頁，照 SD「畫面」段。輸出用純文字元素，不用 innerHTML；樣式只用 class（內容安全政策不允許行內樣式）。長輪詢在元件卸載時停止。

⑤ 實測：在設定檔開啟後重啟伺服器（會清登入狀態，要重新登入），跑驗收 33；結果寫進清單「目前進度」，資安部分寫進資安文件的驗收紀錄。

## 提交順序

- `feat(shared)` 型別 → `feat(server)` 設定與終端機模組 → `feat(frontend)` 終端機頁 → `docs(plan)` 驗收紀錄
- 每個 commit 單獨編得過；不跑 cargo fmt

## 未決

- 無；細節衝突時依「資安 → 功能 → 操作體驗」自行決定並補決策紀錄。
