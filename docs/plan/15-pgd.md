# 15 PGD 複寫節點（P6）

## 重點

- 連到 EDB Postgres Distributed（PGD）的節點時，伺服器頁多一個「PGD」分頁：節點群組、節點清單與狀態、複寫延遲、Raft 共識狀態。
- 只做檢視（pgAdmin 也只顯示），不做加入、移除節點等叢集操作。
- 讀取 `bdr` schema 的系統檢視與函式；偵測用計劃 13 的 flavor 端點（`bdr` 擴充套件存在即 pgd true）。
- 不新增 Rust 相依套件。
- 🔴 最大風險：PGD 需要 EDB 訂閱與至少 3 個節點的叢集；拿不到時用模擬的 `bdr` schema 開發，實測等環境。

## 做法調整（D91，2026-12-27）

- 不做實測，也不用準備 EDB 帳號與測試環境；查詢依官方文件與 pgAdmin 原始碼撰寫。
- 這一項本來就只讀取；用模擬的 `bdr` schema 驗收畫面，真叢集的 47.3 到 47.5 不做。
- 清單標「已完成，未在真的 EDB 上實測」，畫面標「實驗性」；一般 PostgreSQL 上不受影響的部分照常實測。
- 結果：看不到其他節點時改用這個節點自己的資料並標示。端點與驗收條件以系統設計書為準。

## 開工前要下載的東西

- EDB 帳號的 repo token 與 PGD 授權（Sunny 提供）。
- 用 EDB 的 TPA（Trusted Postgres Architect）以 docker 平台部署 3 節點 PGD 叢集；TPA 本身要另外安裝（開工時依 EDB 文件列出確切步驟，請 Sunny 同意）。

## 決策（D70）

- **決定**：
  - 只讀：節點摘要、群組、節點間的複寫槽與延遲、Raft 狀態、各節點的 PGD 版本。
  - 查詢與欄位以 PGD 5 為準，第 1 步實際查出後寫進 CATALOG；版本不符時顯示「不支援的 PGD 版本」，不猜欄位。
  - 每 5 秒更新一次，沿用監控分頁的輪詢寫法。
  - 沒有真叢集時，用一份 SQL 腳本在一般 PostgreSQL 建出同名的 `bdr` schema 與檢視（假資料）供開發與畫面驗收；實際叢集驗收另列。
- **原因**：叢集操作風險高且 PGD 有自己的 CLI（pgd）；先提供 pgAdmin 等級的可視性。
- **代價**：不能從 pgMote 管叢集拓撲。

## 端點（170–173）

- 170 GET `/api/links/{lid}/pgd/status` → `{ installed, version, node_name, group_name }`
- 171 GET `/api/links/{lid}/pgd/groups` → `{ items: [{ name, type, parent, location }] }`
- 172 GET `/api/links/{lid}/pgd/nodes` → `{ items: [{ name, group, kind, state, target_state, version, is_local }] }`
- 173 GET `/api/links/{lid}/pgd/replication` → `{ slots: [{ origin, target, state, replay_lag, replay_lag_bytes }], raft: [{ group, leader, voting_nodes, state }] }`
- 錯誤：422 不是 PGD 節點、版本不支援；502 資料庫錯誤

## 驗收條件（47）

- 47.1 一般 PostgreSQL → status installed false，伺服器頁沒有 PGD 分頁
- 47.2 模擬 schema → 四個端點回傳假資料，畫面正確顯示
- 47.3 真叢集：3 個節點都列出、狀態 ACTIVE；群組結構正確
- 47.4 真叢集：在一個節點大量寫入 → 其他節點的延遲數字上升後回落
- 47.5 真叢集：停掉一個節點 → 狀態在 15 秒內變化，Raft 仍有 leader
- 47.6 模擬 schema 改成缺欄位 → 顯示「不支援的 PGD 版本」，不報 500

## 步驟

### 第 1 步：環境與檢視調查

- 改動：新檔 `docker/test/pgd/README.md`、新檔 `docker/test/pgd/mock-bdr.sql`、`docs/CATALOG.md`（加 PGD 段落）
- 做法：有真叢集時查 `bdr.node_summary`、`bdr.node_group`、`bdr.node_slots`、`bdr.group_raft_details`、`bdr.monitor_group_versions()` 等的實際欄位；沒有時依 EDB 官方文件的欄位寫模擬腳本，並在 CATALOG 標「未在真叢集驗證」。
- 驗收：CATALOG 有四個端點對應的查詢；模擬腳本在 PostgreSQL 18 執行成功。
- 提交：`docs(catalog) PGD 節點的系統檢視`

### 第 2 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 型別：`PgdStatus`、`PgdGroup`、`PgdNode`、`PgdReplication`、`PgdSlot`、`PgdRaft`。
- 驗收：clippy 通過。
- 提交：`docs(sd) PGD 複寫節點的設計與共用型別`

### 第 3 步：讀取與端點

- 改動：新檔 `crates/pg-core/src/pgd.rs`、`crates/pg-core/src/lib.rs`、新檔 `crates/server/src/pgd.rs`、`crates/server/src/lib.rs`
- 做法：四個查詢；欄位不存在的資料庫錯誤轉成 422「不支援的 PGD 版本」。
- 驗收：clippy 通過；47.1、47.2、47.6 用 API 腳本驗。
- 提交：`feat(server) PGD 節點狀態端點`

### 第 4 步：前端

- 改動：`crates/frontend/src/pages/server.rs`、新檔 `crates/frontend/src/pages/pgd.rs`、`crates/frontend/style.css`
- 做法：flavor.pgd 為 true 時伺服器頁多「PGD」分頁：群組樹、節點表（狀態上色）、複寫延遲表、Raft 狀態；每 5 秒更新。
- 驗收：trunk build 與 clippy 通過；47.2 在瀏覽器驗。
- 提交：`feat(frontend) PGD 節點頁`

### 第 5 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：有真叢集時跑 47.3 到 47.5；沒有時在「目前進度」註明等環境，清單不勾。
- 驗收：每條證據。
- 提交：`docs(plan) 記錄 PGD 複寫節點驗收`
