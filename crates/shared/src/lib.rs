//! 前後端共用的資料結構與 API 契約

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
