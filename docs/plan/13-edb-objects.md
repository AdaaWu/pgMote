# 13 EDB 專屬物件類型（P6）

## 重點

- 連到 EDB Postgres Advanced Server（EPAS）時，物件瀏覽器多三種物件：Package（含函式、程序、變數）、Synonym、Compound Trigger；可檢視定義、建立、修改、刪除。
- 連到一般 PostgreSQL 時完全不顯示，也不送任何 EPAS 專屬查詢。
- 盡量沿用既有的物件瀏覽與「操作」端點，只加物件種類。
- 開工時一併補上資源群組與目錄物件（D75）。
- 不新增 Rust 相依套件。
- 🔴 最大風險：沒有 EPAS 測試環境；EPAS 映像要 EDB 帳號的 repo token，第 1 步先向 Sunny 取得。

## 做法調整（D91，2026-12-27）

- 不做實測，也不用準備 EDB 帳號與測試環境；查詢依官方文件與 pgAdmin 原始碼撰寫。
- 建立、修改、刪除只產生語句，帶到 SQL 分頁由使用者執行；端點 51 不接受這三種物件。
- 清單標「已完成，未在真的 EDB 上實測」，畫面標「實驗性」；一般 PostgreSQL 上不受影響的部分照常實測。
- 結果：資源群組一起做；不開偵測端點，結果跟著連線走；端點 160 改回單一清單。端點與驗收條件以系統設計書為準。

## 開工前要下載的東西

- EDB 帳號的 repo token（Sunny 提供，放在 `~/.config/pgmote-test/edb-token`，不進 repo）。
- EPAS 16 與 17 的容器映像（用 EDB 官方 repo 安裝 `edb-as16-server`、`edb-as17-server`，或 EDB 提供的容器映像；開工時依 token 可用的方式選定）。
- 拿不到 token 時：做到第 4 步（用模擬的 catalog 結構開發），EPAS 實測與勾選等 token。

## 決策（D68）

- **決定**：
  - 連線時用 `version()` 是否含 `EnterpriseDB` 判斷 EPAS，存在 link 上；前端依此顯示物件種類。
  - Package 的 catalog 查詢參考 pgAdmin 的 packages、synonyms、compound_triggers 模組（沿用時保留版權聲明，依 CATALOG 文件的規則），實際欄位以第 1 步在 EPAS 查到的為準。
  - Package 編輯以「規格」與「主體」兩段原文為單位，產生 `CREATE OR REPLACE PACKAGE` 與 `CREATE OR REPLACE PACKAGE BODY`。
  - Compound Trigger 以完整原文編輯，產生 `CREATE OR REPLACE TRIGGER … COMPOUND TRIGGER`。
- **原因**：與 pgAdmin 相同的資料來源最可靠；以原文編輯可涵蓋 SPL 的全部語法，不必做語法表單。
- **代價**：Package 沒有逐欄位的表單；EPAS 版本差異只測兩個主要版本。

## 端點（159–160）

- 159 GET `/api/links/{lid}/flavor` → `{ epas: bool, version, pgd: bool }`（pgd 給計劃 15 用）
- 160 GET `/api/links/{lid}/db/{db}/packages/{oid}/members` → `{ functions: [..], procedures: [..], variables: [{ name, type, visibility }] }`
- 既有端點擴充（不另編號）：`{kind}` 加 `package`、`synonym`、`compound_trigger`
  - schema 物件清單（端點 13 的 objects）回傳這三種
  - 定義（definition）回傳完整 DDL
  - 操作預覽與執行（50、51）支援 `create`、`replace`、`drop`；synonym 的 create 參數為 `{ name, target_schema, target_name, public }`
- 錯誤：在非 EPAS 連線用這三種 kind → 422

## 驗收條件（45）

- 45.1 連一般 PostgreSQL → flavor.epas false，樹裡沒有這三種，`pg_stat_statements` 或資料庫日誌查不到 EPAS 專屬查詢
- 45.2 連 EPAS → 樹裡有 Packages、Synonyms，資料表底下有 Compound Triggers
- 45.3 建一個 package（規格含一個函式與一個變數、主體實作）→ 成員列出正確；定義重放到另一個 EPAS 資料庫成功
- 45.4 改 package 主體 → `CREATE OR REPLACE PACKAGE BODY` 執行成功
- 45.5 建 public synonym 與一般 synonym 指向資料表 → 透過 synonym 查詢成功；刪除成功
- 45.6 建 compound trigger（BEFORE STATEMENT、AFTER EACH ROW 兩段）→ 觸發結果正確；定義重放成功
- 45.7 名稱含雙引號與空白 → 語句正確加引號
- 45.8 EPAS 16 與 17 都跑過 45.2 到 45.6

## 步驟

### 第 1 步：測試環境與 catalog 調查

- 改動：新檔 `docker/test/epas/README.md`（建置方式與埠：16 用 55472、17 用 55473；不含 token）、`docs/CATALOG.md`（加 EPAS 段落）
- 做法：用 psql 查 `\d pg_synonym`、`pg_namespace` 的 EPAS 專屬欄位（例如 nspparent、nspobjecttype、nspheadsrc、nspbodysrc）、`pg_trigger` 的 compound 相關欄位；讀 pgAdmin 對應模組的 SQL 樣板。
- 驗收：CATALOG 寫出三種物件的清單查詢與定義查詢，並在 EPAS 16、17 實際跑過。
- 提交：`docs(catalog) EPAS 專屬物件的 catalog 查詢`

### 第 2 步：設計書、決策與共用型別

- 改動：`docs/SD.md`、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 型別：`ServerFlavor`、`PackageMembers`、`PackageVariable`；物件種類列舉加三種；操作參數加 synonym 的欄位。
- 驗收：clippy 通過。
- 提交：`docs(sd) EDB 專屬物件的設計與共用型別`

### 第 3 步：偵測與端點 159

- 改動：`crates/pg-core/src/connect.rs`（或 link 建立處）、`crates/server/src/links.rs`、`crates/server/src/browser.rs`、`crates/server/src/lib.rs`
- 做法：開 link 時判斷一次並快取；159 回傳快取值。
- 驗收：clippy 通過；45.1 的 API 部分。
- 提交：`feat(server) 偵測 EDB Advanced Server`

### 第 4 步：catalog 讀取與定義

- 改動：`crates/pg-core/src/catalog.rs`（或新檔 `crates/pg-core/src/epas.rs`）、`crates/pg-core/src/ddl.rs`、`crates/server/src/browser.rs`
- 做法：照第 1 步的查詢實作清單、定義、成員（160）；非 EPAS 回 422。
- 驗收：clippy 通過；45.2、45.3 的讀取部分。
- 提交：`feat(core) 讀取 Package、Synonym、Compound Trigger`

### 第 5 步：建立、修改、刪除

- 改動：`crates/pg-core/src/ddl.rs`（或 `epas.rs`）、`crates/server/src/ddl_ops.rs`
- 做法：照決策產生語句，名稱一律加引號；預覽與執行沿用既有流程與稽核。
- 驗收：clippy 通過；45.3 到 45.7 用 API 腳本驗。
- 提交：`feat(core) EDB 專屬物件的建立與修改`

### 第 6 步：前端

- 改動：`crates/frontend/src/workspace/tree.rs`、`crates/frontend/src/workspace/object_view.rs`、`crates/frontend/src/workspace/ops_view.rs`
- 做法：EPAS 連線時樹多三種節點；Package 物件分頁顯示成員與兩段原文（用 SQL 編輯器）；Synonym 建立表單；Compound Trigger 用原文編輯。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) EDB 專屬物件`

### 第 7 步：實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：瀏覽器在 EPAS 16、17 跑 45.2 到 45.8；一般 PostgreSQL 跑 45.1。
- 驗收：每條證據；清單勾選補日期。
- 提交：`docs(plan) 記錄 EDB 專屬物件驗收`
