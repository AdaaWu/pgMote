//! 前後端共用的資料結構與 API 契約

pub mod sqlformat;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 健康檢查的回應
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
}

/// 單一欄位的驗證錯誤
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    pub field: String,
    pub message: String,
}

/// API 的錯誤回應
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnosis: Option<Diagnosis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlstate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// 套用規則檔失敗的階段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// 套用失敗後規則檔是否已還原
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// 批次儲存時出問題的變更序號
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// 還原失敗時手動還原用的備份檔
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

/// 連線失敗的診斷結果
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnosis {
    pub stage: String,
    pub cause: String,
    pub message: String,
    pub server_message: Option<String>,
    pub steps: Vec<String>,
    pub suggested_rule: Option<String>,
}

/// 登入階段
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStage {
    SetupRequired,
    LoginRequired,
    Authenticated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthState {
    pub state: AuthStage,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SetupRequest {
    pub setup_code: String,
    pub password: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PasswordChangeRequest {
    pub current_password: String,
    pub new_password: String,
}

/// 沒有欄位的請求內容
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Empty {}

/// 清單回應
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Items<T> {
    pub items: Vec<T>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub occurred_at: String,
    pub event: String,
    pub outcome: String,
    pub client_ip: String,
    pub connection_name: Option<String>,
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditPage {
    pub items: Vec<AuditEntry>,
    pub next_before_id: Option<i64>,
}

/// 只帶識別碼的回應
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdResponse<T> {
    pub id: T,
}

/// 連線設定的輸入內容；測試未儲存的內容時不需要名稱
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ConnectionInput {
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub port: i64,
    pub database: String,
    pub username: String,
    pub password_mode: String,
    pub password: Option<String>,
    pub passfile_path: Option<String>,
    pub ssl_mode: String,
    pub ssl_root_cert: Option<String>,
    pub ssl_client_cert: Option<String>,
    pub ssl_client_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub id: i64,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password_mode: String,
    pub passfile_path: Option<String>,
    pub ssl_mode: String,
    pub has_root_cert: bool,
    pub has_client_cert: bool,
    /// 憑證是公開資料，回傳內容供編輯時帶回；私鑰不回傳
    pub ssl_root_cert: Option<String>,
    pub ssl_client_cert: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TestRequest {
    pub connection_id: Option<i64>,
    pub password: Option<String>,
    pub params: Option<ConnectionInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub ok: bool,
    pub server_version: Option<String>,
    pub tls: Option<bool>,
    pub diagnosis: Option<Diagnosis>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct OpenLinkRequest {
    pub connection_id: Option<i64>,
    pub password: Option<String>,
    pub temporary: Option<ConnectionInput>,
}

/// 一條已開啟的伺服器連線
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub id: String,
    pub connection_id: Option<i64>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub server_version: String,
    pub tls: bool,
    pub ssl_downgraded: bool,
    pub opened_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseItem {
    pub oid: u32,
    pub name: String,
    pub owner: String,
    pub encoding: String,
    pub is_template: bool,
    pub can_connect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleItem {
    pub oid: u32,
    pub name: String,
    pub can_login: bool,
    pub is_superuser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaItem {
    pub oid: u32,
    pub name: String,
    pub owner: String,
    pub is_system: bool,
}

/// schema 內的資料表、檢視或函式
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectItem {
    pub oid: u32,
    pub kind: String,
    pub name: String,
    pub owner: String,
    pub signature: Option<String>,
    pub estimated_rows: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexItem {
    pub oid: u32,
    pub name: String,
    pub is_primary: bool,
    pub is_unique: bool,
    pub is_valid: bool,
    pub method: String,
    pub columns: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Definition {
    pub kind: String,
    pub oid: u32,
    pub qualified_name: String,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyItem {
    pub kind: String,
    pub oid: u32,
    pub qualified_name: String,
    #[serde(rename = "type")]
    pub dep_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependencies {
    pub depends_on: Vec<DependencyItem>,
    pub dependents: Vec<DependencyItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchItem {
    pub kind: String,
    pub oid: u32,
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    pub items: Vec<SearchItem>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTabRequest {
    pub database: String,
}

/// 交易狀態：idle、in_tx、failed
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: String,
    pub link_id: String,
    pub database: String,
    pub autocommit: bool,
    pub tx: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecuteRequest {
    pub sql: String,
}

/// 執行結果串流的一行
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ExecEvent {
    Columns {
        names: Vec<String>,
    },
    Row {
        v: Vec<Option<String>>,
        cut: Vec<usize>,
    },
    Done {
        affected: u64,
        shown: u64,
        discarded: u64,
    },
    Error {
        code: String,
        sqlstate: Option<String>,
        message: String,
        detail: Option<String>,
        hint: Option<String>,
        position: Option<u32>,
    },
    Notice {
        severity: String,
        message: String,
    },
    End {
        elapsed_ms: u64,
        tx: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelResult {
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxRequest {
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxResult {
    pub tx: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutocommitRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutocommitResult {
    pub autocommit: bool,
    pub tx: String,
}

/// 存取規則檢視的一列
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaRuleItem {
    pub line: i32,
    #[serde(rename = "type")]
    pub conn_type: Option<String>,
    pub databases: Vec<String>,
    pub users: Vec<String>,
    pub address: Option<String>,
    pub method: Option<String>,
    pub options: Vec<String>,
    pub error: Option<String>,
    pub shadowed_by: Option<i32>,
}

/// 使用者與網段精靈的輸入
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardRequest {
    pub username: String,
    pub password: String,
    pub database: String,
    pub privilege: String,
    pub schemas: Vec<String>,
    pub source_cidr: String,
    pub require_ssl: bool,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardWarning {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardPreview {
    pub statements: Vec<String>,
    pub hba_line: Option<String>,
    pub hba_file: Option<String>,
    pub reload_sql: String,
    pub warnings: Vec<WizardWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardApplied {
    pub executed: usize,
    pub warnings: Vec<WizardWarning>,
    pub hba_line: Option<String>,
    pub hba_file: Option<String>,
    pub reload_sql: String,
}

/// 偏好設定
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    pub theme: String,
    pub row_limit: i64,
}

/// 規則檔與 pgMote 的關係
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaFile {
    pub mode: String,
    pub path: Option<String>,
    pub content: Option<String>,
    pub sha256: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaContent {
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaDiffLine {
    pub op: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaShadow {
    pub line: usize,
    pub by_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaLineError {
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaPreview {
    pub diff: Vec<HbaDiffLine>,
    pub errors: Vec<HbaLineError>,
    pub shadowed: Vec<HbaShadow>,
    pub unchanged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaApplyRequest {
    pub content: String,
    pub base_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaApplied {
    pub outcome: String,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaInsertRequest {
    pub line: String,
}

/// 插入規則行後的新內容，確認後用套用端點寫入
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HbaInsert {
    pub content: String,
    pub base_sha256: String,
    pub line_number: usize,
    pub preview: HbaPreview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortKey {
    pub column: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowFilter {
    pub column: String,
    pub op: String,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowsRequest {
    pub offset: i64,
    pub limit: i64,
    #[serde(default)]
    pub sort: Vec<SortKey>,
    #[serde(default)]
    pub filters: Vec<RowFilter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub nullable: bool,
    pub has_default: bool,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataRow {
    pub v: Vec<Option<String>>,
    #[serde(default)]
    pub cut: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRows {
    pub columns: Vec<DataColumn>,
    pub key: Vec<String>,
    pub readonly_reason: Option<String>,
    pub rows: Vec<DataRow>,
    pub has_more: bool,
}

/// 一筆資料變更：op 為 insert、update、delete
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowChange {
    pub op: String,
    #[serde(default)]
    pub key: BTreeMap<String, String>,
    #[serde(default)]
    pub values: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub original: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditsRequest {
    pub changes: Vec<RowChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EditsDone {
    pub inserted: u64,
    pub updated: u64,
    pub deleted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditableRequest {
    pub sql: String,
}

/// 查詢結果可否編輯；可編輯時 columns 是每個結果欄對應的資料表欄位
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editable {
    pub editable: bool,
    pub table_oid: Option<u32>,
    pub table: Option<String>,
    pub columns: Vec<String>,
    pub types: Vec<String>,
    pub key: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub identity: bool,
}

/// 建立精靈的請求；kind 為 table、index、schema
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CreateRequest {
    pub kind: String,
    #[serde(default)]
    pub schema: Option<String>,
    pub name: String,
    #[serde(default)]
    pub columns: Vec<CreateColumn>,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub index_columns: Vec<String>,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub concurrently: bool,
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePreview {
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateApplied {
    pub sql: String,
    pub kind: String,
    pub qualified_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: i64,
    pub connection_name: String,
    pub database: String,
    pub sql: String,
    pub ok: bool,
    pub elapsed_ms: i64,
    pub executed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetInput {
    pub name: String,
    pub sql: String,
    #[serde(default)]
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: i64,
    pub name: String,
    pub sql: String,
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionTable {
    pub schema: String,
    pub name: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub tables: Vec<CompletionTable>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainRequest {
    pub sql: String,
    #[serde(default)]
    pub analyze: bool,
}

/// 執行計畫：plan 是 PostgreSQL 回傳的 JSON 原文
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainResult {
    pub plan: String,
    pub analyze: bool,
    pub tx: String,
}
