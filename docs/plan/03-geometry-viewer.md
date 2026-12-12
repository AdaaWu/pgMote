# 03 幾何資料檢視器（P4）

## 重點

- SQL 分頁結果與資料表瀏覽遇到 PostGIS 的 geometry、geography 欄位時，可切到「幾何」檢視，用 SVG 畫出點、線、面。
- 前端自己解析 PostGIS 輸出的十六進位 EWKB，不加端點；只需要查詢結果多回傳欄位型別。
- 不顯示線上底圖（不向外部圖磚伺服器送座標）；這是和 pgAdmin 的差異，寫進決策。
- 不新增相依套件。
- 🟡 最大風險：大量幾何拖慢瀏覽器；上限 1000 列、20 萬個頂點，超過就只畫前面的並提示。

## 開工前要下載的東西

- Docker 映像：`postgis/postgis:18-3.6`、`postgis/postgis:14-3.5`（測試用，埠 55452、55453）。

## 決策（D58）

- **決定**：前端解析 EWKB 並用 SVG 畫圖；支援 Point、LineString、Polygon、Multi 三種、GeometryCollection，忽略 Z 與 M；不顯示底圖；SRID 不同的列分開列出、只畫最多的那個 SRID。
- **原因**：不加端點、不加套件；底圖要放寬內容安全政策並把座標送到外部，違反資安優先。
- **代價**：沒有地圖背景，地理位置要靠座標與標籤判斷；曲線類幾何（CircularString 等）只列為「不支援」。

## 合約變更

- 查詢串流的 `Columns` 事件加 `types: Vec<String>`（`#[serde(default)]`），內容是型別名稱，例如 `geometry`、`int4`。
- 資料表瀏覽的 `DataColumn` 已有 type，不用改。

## 驗收條件（35）

- 35.1 `select 'POINT(1 2)'::geometry` → 出現「幾何」切換，畫出一個點，標示 SRID 0
- 35.2 線、面（含內環）、MultiPoint、MultiLineString、MultiPolygon、GeometryCollection 各一列 → 都畫得出，面的內環是洞
- 35.3 geography 欄位、SRID 4326 → 畫得出，標示 4326
- 35.4 有 NULL、空幾何、CircularString 的列 → 略過並在圖下方列出略過的列數與原因
- 35.5 兩種 SRID 混在一起 → 只畫多數的那種，另一種列為略過
- 35.6 1 萬個點 → 3 秒內畫完，可拖曳平移、滾輪縮放、「符合範圍」按鈕回到全圖
- 35.7 點一個圖形 → 下方顯示該列其他欄位的值
- 35.8 資料表瀏覽開含 geometry 欄位的表 → 一樣能切到幾何檢視
- 35.9 查詢含 Z 座標的點 → 照 2D 畫，不報錯

## 步驟

### 第 1 步：設計書、決策與共用型別

- 改動：`docs/SD.md`（查詢執行的串流事件段、前端設計段、驗收條件、異動紀錄）、`docs/DECISIONS.md`、`crates/shared/src/lib.rs`
- 做法：照本檔寫入；`Columns` 加 `types`。
- 驗收：clippy 通過（前後端都會因新欄位需要補值，這一步只改型別，用 `#[serde(default)]` 讓舊程式照樣編譯；建構 `Columns` 的地方補 `types: Vec::new()`）。
- 提交：`docs(sd) 幾何資料檢視器的設計與共用型別`

### 第 2 步：查詢結果回傳欄位型別

- 改動：`crates/server/src/tabs.rs`（或實際送出 `Columns` 事件的檔案，用 `rg "Columns \{" crates/server` 找）
- 做法：從查詢結果欄位取型別名稱（`column.type_().name()`）填入 `types`。
- 驗收：clippy 通過；`scripts/api.sh` 對 SQL 分頁執行 `select 1::int4, 'a'::text`，串流第一行有 `"types":["int4","text"]`。
- 提交：`feat(server) 查詢結果附欄位型別`

### 第 3 步：EWKB 解析

- 改動：新檔 `crates/frontend/src/geometry.rs`、`crates/frontend/src/main.rs`（宣告模組）
- 做法：輸入十六進位字串，輸出 `Shape`（點、線、多邊形環的集合）與 SRID。
  - 處理位元組序旗標、型別碼的 SRID（0x20000000）、Z（0x80000000）、M（0x40000000）旗標，也接受 ISO 的 1000、2000、3000 型別碼。
  - 不支援的型別、資料截斷、頂點超過上限都回錯誤字串，不 panic。
- 驗收：clippy 通過；回報附上用 psql 取得的 7 種幾何的十六進位樣本與解析結果（暫時的列印程式碼跑完刪掉）。
- 提交：`feat(frontend) 解析 PostGIS 的 EWKB`

### 第 4 步：幾何檢視元件

- 改動：新檔 `crates/frontend/src/geometry_view.rs`、`crates/frontend/style.css`
- 做法：輸入列資料、幾何欄位索引、其他欄位名稱。
  - 計算範圍後轉成 SVG 座標（y 軸反轉）；點用小圓、線用 polyline、面用 path 的 evenodd 規則畫洞。
  - 顏色寫在元素屬性；拖曳平移、滾輪縮放改 viewBox；「符合範圍」按鈕。
  - 點圖形選取該列，下方顯示其他欄位；圖下方列出 SRID、畫了幾列、略過幾列與原因。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 幾何資料檢視元件`

### 第 5 步：接到 SQL 分頁與資料表瀏覽

- 改動：`crates/frontend/src/workspace/sql_tab.rs`、`crates/frontend/src/workspace/data_view.rs`
- 做法：結果有 geometry 或 geography 欄位時，結果區上方的檢視切換多一個「幾何」（有多個幾何欄位時可選欄位）；沿用圖表切換的寫法（`chart_view.rs`）。
- 驗收：trunk build 與 clippy 通過。
- 提交：`feat(frontend) 查詢結果與資料表可切到幾何檢視`

### 第 6 步：瀏覽器實測與收尾

- 改動：`docs/CHECKLIST.md`、`docs/FEATURES.md`、`docs/STATUS.md`
- 做法：起兩個 PostGIS 容器，建測試表，瀏覽器跑 35.1 到 35.9。
- 驗收：截圖證據；35.6 記錄實際花費的秒數；清單勾選補日期。
- 提交：`docs(plan) 記錄幾何資料檢視器驗收`
