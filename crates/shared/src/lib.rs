//! 前後端共用的資料結構與 API 契約

pub mod i18n;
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
    /// 密碼已通過，還要輸入驗證碼
    MfaRequired,
    Authenticated,
}

/// 兩階段驗證的方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfaMethod {
    Totp,
    Email,
    /// 備用碼
    Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthState {
    pub state: AuthStage,
    /// 登入後才有
    #[serde(default)]
    pub user: Option<CurrentUser>,
    /// 等待驗證碼時可以用的方式
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<MfaMethod>,
}

impl AuthState {
    pub fn login_required() -> Self {
        Self { state: AuthStage::LoginRequired, user: None, methods: Vec::new() }
    }
}

/// 帳號由誰驗證身分
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthSource {
    Local,
    Oidc,
    Ldap,
    /// 反向代理
    Proxy,
}

impl AuthSource {
    pub const ALL: [Self; 4] = [Self::Local, Self::Oidc, Self::Ldap, Self::Proxy];

    pub fn key(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Oidc => "oidc",
            Self::Ldap => "ldap",
            Self::Proxy => "proxy",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.key() == key)
    }

    /// 由使用者在 pgMote 輸入密碼；其餘的兩階段驗證由外部負責
    pub fn asks_password(self) -> bool {
        matches!(self, Self::Local | Self::Ldap)
    }
}

/// 登入頁上的一種登入方式；`label` 空白時由畫面決定文字
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthProvider {
    pub id: AuthSource,
    pub label: String,
}

/// 外部登入沒有成功的原因，放在轉回登入頁的網址
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginProblem {
    Cancelled,
    Expired,
    Invalid,
    Unreachable,
    NotAllowed,
    Pending,
    Disabled,
    NoUser,
}

impl LoginProblem {
    const ALL: [Self; 8] = [
        Self::Cancelled,
        Self::Expired,
        Self::Invalid,
        Self::Unreachable,
        Self::NotAllowed,
        Self::Pending,
        Self::Disabled,
        Self::NoUser,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
            Self::Invalid => "invalid",
            Self::Unreachable => "unreachable",
            Self::NotAllowed => "not_allowed",
            Self::Pending => "pending",
            Self::Disabled => "disabled",
            Self::NoUser => "no_user",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|problem| problem.key() == key)
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Cancelled => "登入已取消",
            Self::Expired => "登入逾時，請再試一次",
            Self::Invalid => "無法確認你的身分，請再試一次；一直失敗請找管理員",
            Self::Unreachable => "連不上公司的登入服務，請稍後再試",
            Self::NotAllowed => "你的帳號沒有使用 pgMote 的權限，請找管理員",
            Self::Pending => "帳號已經登記，等管理員啟用後就能登入",
            Self::Disabled => "帳號已停用，請找管理員",
            Self::NoUser => "代理伺服器沒有帶帳號過來，請找管理員檢查設定",
        }
    }
}

/// 查一個 LDAP 帳號會對應到什麼
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthTest {
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTestResult {
    pub dn: String,
    pub username: String,
    pub display_name: String,
    pub groups: Vec<String>,
    /// 登入後會拿到的角色；空值表示不能登入
    pub role: Option<String>,
}

/// 登入的第二步
#[derive(Clone, Serialize, Deserialize)]
pub struct MfaLogin {
    pub method: MfaMethod,
    pub code: String,
}

/// 開始設定或移除前確認是本人
#[derive(Clone, Serialize, Deserialize)]
pub struct MfaPassword {
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MfaStatus {
    pub totp: bool,
    /// 啟用中的信箱
    pub email: Option<String>,
    /// 還沒用過的備用碼數量
    pub recovery_left: i64,
    /// 設定檔規定每個帳號都要啟用
    pub required: bool,
    /// 設定檔填了郵件伺服器
    pub mail_ready: bool,
}

impl MfaStatus {
    pub fn enabled(&self) -> bool {
        self.totp || self.email.is_some()
    }
}

/// 開始設定信箱驗證碼
#[derive(Clone, Serialize, Deserialize)]
pub struct MfaEmail {
    pub email: String,
    pub password: String,
}

/// 驗證碼寄到哪裡；地址只露出開頭
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSent {
    pub sent_to: String,
}

/// 驗證器 App 要登記的密鑰
#[derive(Clone, Serialize, Deserialize)]
pub struct TotpSecret {
    pub secret: String,
    pub uri: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct MfaCode {
    pub code: String,
}

/// 第一次啟用時的備用碼；已經有另一種方式時是空的
#[derive(Clone, Serialize, Deserialize)]
pub struct RecoveryCodes {
    pub recovery_codes: Vec<String>,
}

/// 功能權限，和 PostgreSQL 的權限無關
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "users.manage")]
    UsersManage,
    #[serde(rename = "audit.view")]
    AuditView,
    #[serde(rename = "connections.manage")]
    ConnectionsManage,
    #[serde(rename = "connections.share")]
    ConnectionsShare,
    #[serde(rename = "host.files")]
    HostFiles,
    #[serde(rename = "hba.apply")]
    HbaApply,
    #[serde(rename = "server.ops")]
    ServerOps,
    #[serde(rename = "backup")]
    Backup,
    #[serde(rename = "files")]
    Files,
    #[serde(rename = "terminal")]
    Terminal,
    #[serde(rename = "debugger")]
    Debugger,
    #[serde(rename = "ai")]
    Ai,
    #[serde(rename = "cloud")]
    Cloud,
    #[serde(rename = "jobs.schedule")]
    JobsSchedule,
}

impl Permission {
    pub const ALL: [Self; 14] = [
        Self::UsersManage,
        Self::AuditView,
        Self::ConnectionsManage,
        Self::ConnectionsShare,
        Self::HostFiles,
        Self::HbaApply,
        Self::ServerOps,
        Self::Backup,
        Self::Files,
        Self::Terminal,
        Self::Debugger,
        Self::Ai,
        Self::Cloud,
        Self::JobsSchedule,
    ];

    /// 畫面上的說明
    pub fn label(self) -> &'static str {
        match self {
            Self::UsersManage => "管理帳號與角色",
            Self::AuditView => "看稽核紀錄",
            Self::ConnectionsManage => "新增、修改、刪除自己的連線",
            Self::ConnectionsShare => "把自己的連線共用給別人",
            Self::HostFiles => "使用 pgMote 主機上的密碼檔與服務檔",
            Self::HbaApply => "修改存取規則檔與遠端設定檔",
            Self::ServerOps => "修改伺服器參數、重載、終止 session",
            Self::Backup => "備份與還原",
            Self::Files => "使用伺服器上的檔案空間",
            Self::Terminal => "使用網頁版 psql",
            Self::Debugger => "使用預存程序除錯器",
            Self::Ai => "使用 AI 功能",
            Self::Cloud => "管理自己的雲端資料庫，部署會產生費用",
            Self::JobsSchedule => "建立與修改排程工作",
        }
    }
}

/// 目前登入的帳號
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentUser {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role_name: String,
    pub permissions: Vec<Permission>,
    pub must_change_password: bool,
    pub source: AuthSource,
    /// 規定要啟用兩階段驗證，這個帳號還沒設定
    pub mfa_setup_required: bool,
}

impl CurrentUser {
    pub fn can(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }
}

/// 帳號清單的一筆
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role_id: i64,
    pub role_name: String,
    pub disabled: bool,
    pub must_change_password: bool,
    /// 啟用了兩階段驗證
    pub mfa: bool,
    pub source: AuthSource,
    /// 角色由外部的群組決定，不能在這裡改
    pub role_locked: bool,
    /// 擁有的連線數，刪除帳號前提醒用
    pub connections: i64,
    pub created_at: String,
    pub last_login_at: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct UserCreate {
    pub username: String,
    pub display_name: String,
    pub password: String,
    pub role_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserUpdate {
    pub display_name: String,
    pub role_id: i64,
    pub disabled: bool,
    /// 清掉對方的兩階段驗證
    #[serde(default)]
    pub reset_mfa: bool,
}

/// 管理員替別人重設密碼
#[derive(Clone, Serialize, Deserialize)]
pub struct UserPassword {
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserDelete {
    /// 連線轉給哪個帳號，None 表示一起刪除
    pub transfer_to: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleInfo {
    pub id: i64,
    pub name: String,
    pub builtin: bool,
    pub permissions: Vec<Permission>,
    pub user_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleWrite {
    pub name: String,
    pub permissions: Vec<Permission>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionLabel {
    pub key: Permission,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleList {
    pub items: Vec<RoleInfo>,
    pub permissions: Vec<PermissionLabel>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SetupRequest {
    pub setup_code: String,
    pub password: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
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
    /// 操作者的帳號名稱，改成多人帳號之前的紀錄沒有
    #[serde(default)]
    pub username: Option<String>,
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
    #[serde(flatten)]
    pub extra: ConnectionExtra,
    #[serde(default)]
    pub meta: ConnectionMeta,
}

/// 進階連線參數，新增、編輯、回傳共用
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionExtra {
    /// 連線服務檔的絕對路徑與服務名稱；主機、資料庫、使用者留空時由服務檔補上
    pub service_file: Option<String>,
    pub service_name: Option<String>,
    /// 連線逾時秒數，1 到 300
    pub connect_timeout: Option<i64>,
    /// 連入後切換成這個角色
    pub role: Option<String>,
    /// 連入後設定的伺服器參數，每項寫成 名稱=值
    #[serde(default)]
    pub params: Vec<String>,
    /// 每條新連線建立後執行一次的語句
    #[serde(default)]
    pub on_connect_sql: Option<String>,
}

/// 連線可以選的顏色：名稱與匯出用的色碼
pub const CONNECTION_COLORS: [(&str, &str); 8] = [
    ("red", "#d64545"),
    ("orange", "#dd7a1f"),
    ("yellow", "#c9a500"),
    ("green", "#2f9e54"),
    ("teal", "#0f8f8c"),
    ("blue", "#2f73d8"),
    ("pink", "#cf4a94"),
    ("gray", "#7a7a86"),
];

/// 連線在清單上的整理方式
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionMeta {
    pub group_id: Option<i64>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `CONNECTION_COLORS` 的名稱
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupWrite {
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareKind {
    User,
    Role,
}

/// 共用的對象
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareTarget {
    pub kind: ShareKind,
    pub id: i64,
    /// 送出時可以省略
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareList {
    pub items: Vec<ShareTarget>,
    /// 可以選的帳號與角色，送出時可以省略
    #[serde(default)]
    pub choices: Vec<ShareTarget>,
    /// 可以接手擁有權的帳號：已經共用給對方，而且能管理連線
    #[serde(default)]
    pub heirs: Vec<ShareTarget>,
}

/// 把共用的連線交給另一個帳號
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerChange {
    pub user_id: i64,
}

/// 被共用的人在這條連線上用的資料庫帳密；沒給密碼就只記住帳號
#[derive(Clone, Serialize, Deserialize)]
pub struct MyCredentials {
    pub username: String,
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportNote {
    pub name: String,
    pub reason: String,
}

/// 匯入連線清單的結果
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub created: Vec<String>,
    pub skipped: Vec<ImportNote>,
    /// 已建立的連線裡沒有帶進來的設定，`reason` 是欄位名稱
    pub ignored: Vec<ImportNote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchAction {
    Test,
    Query,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchRequest {
    pub connection_ids: Vec<i64>,
    /// None 表示用每條連線預設的資料庫
    pub database: Option<String>,
    pub action: BatchAction,
    #[serde(default)]
    pub sql: String,
}

/// 批次執行的一行結果，每條連線一行
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchLine {
    pub connection_id: i64,
    pub name: String,
    pub ok: bool,
    pub elapsed_ms: u64,
    pub server_version: Option<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// 還有更多列沒有列出
    pub truncated: bool,
    pub error: Option<String>,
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
    #[serde(flatten)]
    pub extra: ConnectionExtra,
    /// 經由 SSH 通道連線
    #[serde(default)]
    pub ssh_tunnel: bool,
    #[serde(default)]
    pub meta: ConnectionMeta,
    /// 別人共用給我時是擁有者的顯示名稱；帳號與密碼模式換成我自己的
    #[serde(default)]
    pub owner: Option<String>,
    /// 自己的連線有共用給別人
    #[serde(default)]
    pub shared: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// 兩者都給時測試 params，並沿用該連線的 SSH 通道、已儲存的密碼與私鑰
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
    /// 只用在別人共用的連線，沒給就用記住的帳號
    #[serde(default)]
    pub username: Option<String>,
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
    /// 經由 SSH 通道連線
    #[serde(default)]
    pub ssh_tunnel: bool,
    /// 由別人共用的連線開啟，不能動主機上的設定檔
    #[serde(default)]
    pub shared: bool,
    /// EDB Postgres Advanced Server
    #[serde(default)]
    pub epas: bool,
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
    /// 選擇不在物件樹顯示
    #[serde(default)]
    pub hidden: bool,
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
    /// 選擇不在物件樹顯示
    #[serde(default)]
    pub hidden: bool,
}

/// 物件樹只顯示這些名稱；沒給資料庫時指的是資料庫本身
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeShown {
    pub database: Option<String>,
    /// 空的代表全部顯示
    pub names: Vec<String>,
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
    /// 補充說明，例如型別種類、擴充套件版本、分割範圍
    #[serde(default)]
    pub note: Option<String>,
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
    /// 語句失敗時自動復原交易
    #[serde(default)]
    pub rollback_on_error: bool,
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
    /// 語句失敗後已自動復原
    RolledBack,
    End {
        elapsed_ms: u64,
        tx: String,
    },
}

/// 一則 NOTIFY 通知
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// 分頁內遞增的序號
    pub seq: u64,
    pub at: String,
    pub channel: String,
    pub payload: String,
    pub pid: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notifications {
    pub items: Vec<Notification>,
    /// 目前正在接聽的頻道
    pub channels: Vec<String>,
}

/// 把整份查詢結果匯出成檔案
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryExportRequest {
    pub sql: String,
    /// csv 或 text
    pub format: String,
    #[serde(default)]
    pub header: bool,
    pub delimiter: Option<String>,
    pub null: Option<String>,
    pub encoding: Option<String>,
}

/// 一次性的下載編號
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryExportTicket {
    pub id: String,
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
    /// 語系代碼，system 表示跟隨瀏覽器
    #[serde(default = "system_language")]
    pub language: String,
}

fn system_language() -> String {
    "system".into()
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
    #[serde(default)]
    pub options: ExplainOptions,
}

/// 執行計畫要多列出的內容
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExplainOptions {
    pub costs: bool,
    pub buffers: bool,
    /// 每個節點的時間，只在實際執行時有效
    pub timing: bool,
    pub verbose: bool,
    pub settings: bool,
    /// 產生的 WAL 量，只在實際執行時有效
    pub wal: bool,
}

impl Default for ExplainOptions {
    fn default() -> Self {
        Self { costs: true, buffers: true, timing: true, verbose: false, settings: false, wal: false }
    }
}

/// 執行計畫：plan 是 PostgreSQL 回傳的 JSON 原文
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainResult {
    pub plan: String,
    pub analyze: bool,
    pub tx: String,
}

fn yes() -> bool {
    true
}

/// 物件操作的對象；伺服器用 oid 查出名稱
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdlTarget {
    pub kind: String,
    pub oid: u32,
}

/// 物件操作：建立類的對象是上層物件
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdlRequest {
    pub target: Option<DdlTarget>,
    pub action: DdlAction,
}

/// 訂閱的選項；沒填的沿用伺服器預設或維持不變
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SubscriptionTuning {
    /// 填 none 代表不綁複寫槽
    pub slot_name: Option<String>,
    /// off、local、remote_write、remote_apply、on
    pub synchronous_commit: Option<String>,
    /// off、on、parallel
    pub streaming: Option<String>,
    pub binary: Option<bool>,
    /// PostgreSQL 15 起
    pub disable_on_error: Option<bool>,
    /// PostgreSQL 15 起；建立後要改需 18
    pub two_phase: Option<bool>,
    /// PostgreSQL 16 起
    pub password_required: Option<bool>,
    /// PostgreSQL 16 起
    pub run_as_owner: Option<bool>,
    /// any、none；PostgreSQL 16 起
    pub origin: Option<String>,
    /// PostgreSQL 17 起
    pub failover: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DdlAction {
    Drop {
        #[serde(default)]
        cascade: bool,
        /// 刪除資料庫時先中斷其他連線
        #[serde(default)]
        force: bool,
    },
    Rename {
        name: String,
    },
    Owner {
        role: String,
    },
    SetSchema {
        schema: String,
    },
    Comment {
        text: Option<String>,
    },
    CreateSequence {
        name: String,
        data_type: Option<String>,
        start: Option<i64>,
        increment: Option<i64>,
        min: Option<i64>,
        max: Option<i64>,
        cache: Option<i64>,
        #[serde(default)]
        cycle: bool,
        /// PostgreSQL 15 起
        #[serde(default)]
        unlogged: bool,
        /// 資料表.欄位；填 none 解除
        owned_by: Option<String>,
    },
    AlterSequence {
        increment: Option<i64>,
        min: Option<i64>,
        max: Option<i64>,
        cache: Option<i64>,
        restart: Option<i64>,
        cycle: Option<bool>,
        /// 資料表.欄位；填 none 解除
        owned_by: Option<String>,
    },
    CreateEnum {
        name: String,
        labels: Vec<String>,
    },
    /// 每行一個屬性：名稱與型別
    CreateComposite {
        name: String,
        attributes: Vec<String>,
    },
    CreateRange {
        name: String,
        subtype: String,
        subtype_opclass: Option<String>,
        collation: Option<String>,
        canonical: Option<String>,
        subtype_diff: Option<String>,
        multirange_name: Option<String>,
    },
    CreateDomain {
        name: String,
        base_type: String,
        default: Option<String>,
        #[serde(default)]
        not_null: bool,
        check: Option<String>,
        collation: Option<String>,
        check_name: Option<String>,
    },
    CreateExtension {
        name: String,
        schema: Option<String>,
        version: Option<String>,
        #[serde(default)]
        cascade: bool,
    },
    CreateMatview {
        name: String,
        query: String,
        #[serde(default)]
        no_data: bool,
        tablespace: Option<String>,
        access_method: Option<String>,
        /// 儲存參數，每項寫成 名稱=值
        #[serde(default)]
        options: Vec<String>,
    },
    CreatePartition {
        name: String,
        bound: String,
    },
    /// 精靈做不到的建表方式：分割表、複製結構、繼承、沿用複合型別
    CreateTable {
        name: String,
        /// 每項寫成 名稱 型別，後面可接預設值與約束
        #[serde(default)]
        columns: Vec<String>,
        /// range、list、hash
        partition_by: Option<String>,
        /// 欄位或運算式
        partition_key: Option<String>,
        like: Option<String>,
        /// defaults、constraints、indexes、storage、comments、compression、generated、identity、statistics；all 全部
        #[serde(default)]
        including: Vec<String>,
        #[serde(default)]
        inherits: Vec<String>,
        of_type: Option<String>,
        #[serde(default)]
        unlogged: bool,
        access_method: Option<String>,
        tablespace: Option<String>,
        #[serde(default)]
        options: Vec<String>,
    },
    AddConstraint {
        name: String,
        /// check、unique、primary_key、foreign_key、exclude、not_null（PostgreSQL 18 起）
        constraint_type: String,
        #[serde(default)]
        columns: Vec<String>,
        expression: Option<String>,
        ref_table: Option<String>,
        #[serde(default)]
        ref_columns: Vec<String>,
        on_delete: Option<String>,
        on_update: Option<String>,
        #[serde(default)]
        not_valid: bool,
        #[serde(default)]
        deferrable: bool,
        #[serde(default)]
        initially_deferred: bool,
        /// 排除約束的索引方法與條件
        method: Option<String>,
        condition: Option<String>,
        /// 附帶欄位
        #[serde(default)]
        include: Vec<String>,
        /// PostgreSQL 15 起
        #[serde(default)]
        nulls_not_distinct: bool,
        /// 最後一個欄位的範圍不可重疊，PostgreSQL 18 起
        #[serde(default)]
        without_overlaps: bool,
        /// 改用這個現有的唯一索引
        using_index: Option<String>,
        tablespace: Option<String>,
        fillfactor: Option<i64>,
        #[serde(default)]
        match_full: bool,
        /// 外鍵的最後一個欄位是期間，PostgreSQL 18 起
        #[serde(default)]
        period: bool,
        /// PostgreSQL 18 起
        #[serde(default)]
        not_enforced: bool,
        #[serde(default)]
        no_inherit: bool,
    },
    CreateRule {
        name: String,
        /// select、insert、update、delete
        event: String,
        condition: Option<String>,
        #[serde(default)]
        instead: bool,
        command: String,
    },
    CreateTablespace {
        name: String,
        location: String,
        owner: Option<String>,
    },
    CreateCollation {
        name: String,
        /// icu、libc、builtin（PostgreSQL 17 起）
        provider: String,
        locale: Option<String>,
        #[serde(default)]
        nondeterministic: bool,
        /// 複製現有定序，其他設定不填
        copy_from: Option<String>,
        lc_collate: Option<String>,
        lc_ctype: Option<String>,
        /// PostgreSQL 16 起
        rules: Option<String>,
        version: Option<String>,
    },
    CreateCast {
        source: String,
        target: String,
        /// function、binary、inout
        method: String,
        function: Option<String>,
        /// explicit、assignment、implicit
        context: String,
    },
    CreateStatistics {
        name: String,
        /// ndistinct、dependencies、mcv
        kinds: Vec<String>,
        columns: Vec<String>,
        /// PostgreSQL 14 起
        #[serde(default)]
        expressions: Vec<String>,
    },
    AddEnumValue {
        label: String,
        before: Option<String>,
    },
    RenameEnumValue {
        from: String,
        to: String,
    },
    AddAttribute {
        name: String,
        type_name: String,
        collation: Option<String>,
    },
    DropAttribute {
        name: String,
    },
    DomainDefault {
        default: Option<String>,
    },
    DomainNotNull {
        not_null: bool,
    },
    AddDomainCheck {
        name: String,
        expression: String,
        #[serde(default)]
        not_valid: bool,
    },
    DropConstraint {
        name: String,
    },
    ValidateConstraint,
    UpdateExtension {
        version: Option<String>,
    },
    Refresh {
        #[serde(default)]
        concurrently: bool,
        #[serde(default)]
        no_data: bool,
    },
    AttachPartition {
        table: String,
        bound: String,
    },
    DetachPartition,
    CreateFunction {
        name: String,
        /// 參數清單，例如 a integer, b text
        #[serde(default)]
        arguments: String,
        returns: String,
        language: String,
        body: String,
        /// volatile、stable、immutable
        volatility: Option<String>,
        #[serde(default)]
        security_definer: bool,
        #[serde(default)]
        strict: bool,
        #[serde(default)]
        leakproof: bool,
        #[serde(default)]
        window: bool,
        /// safe、restricted、unsafe
        parallel: Option<String>,
        cost: Option<i64>,
        rows: Option<i64>,
        /// 協助規劃器估算的函式
        support: Option<String>,
    },
    CreateProcedure {
        name: String,
        #[serde(default)]
        arguments: String,
        language: String,
        body: String,
        #[serde(default)]
        security_definer: bool,
    },
    /// 以 plpgsql 撰寫、回傳 trigger 或 event_trigger 的函式
    CreateTriggerFunction {
        name: String,
        body: String,
        #[serde(default)]
        for_event: bool,
    },
    CreateTrigger {
        name: String,
        /// before、after、instead_of
        timing: String,
        /// insert、update、delete、truncate
        events: Vec<String>,
        #[serde(default)]
        for_each_row: bool,
        condition: Option<String>,
        /// 觸發函式，例如 public.audit
        function: String,
        /// UPDATE 只看這些欄位
        #[serde(default)]
        columns: Vec<String>,
        /// 傳給觸發函式的文字
        #[serde(default)]
        arguments: Vec<String>,
        /// 約束觸發器
        #[serde(default)]
        constraint: bool,
        #[serde(default)]
        deferrable: bool,
        #[serde(default)]
        initially_deferred: bool,
    },
    EnableTrigger {
        /// enabled、disabled、replica、always
        mode: String,
    },
    EnableRule {
        /// enabled、disabled、replica、always
        mode: String,
    },
    /// 移除擴充套件時一併移除這個物件
    DependsOnExtension {
        extension: String,
        #[serde(default)]
        remove: bool,
    },
    CreateEventTrigger {
        name: String,
        /// ddl_command_start、ddl_command_end、sql_drop、table_rewrite
        event: String,
        #[serde(default)]
        tags: Vec<String>,
        function: String,
    },
    EnableEventTrigger {
        /// enabled、disabled、replica、always
        mode: String,
    },
    CreatePolicy {
        name: String,
        /// all、select、insert、update、delete
        command: String,
        #[serde(default = "yes")]
        permissive: bool,
        #[serde(default)]
        roles: Vec<String>,
        using: Option<String>,
        with_check: Option<String>,
    },
    AlterPolicy {
        #[serde(default)]
        roles: Vec<String>,
        using: Option<String>,
        with_check: Option<String>,
    },
    RowSecurity {
        enabled: bool,
        #[serde(default)]
        force: bool,
    },
    CreatePublication {
        name: String,
        #[serde(default)]
        all_tables: bool,
        /// schema.資料表
        #[serde(default)]
        tables: Vec<String>,
        /// 整個 schema 的資料表，PostgreSQL 15 起
        #[serde(default)]
        schemas: Vec<String>,
        /// insert、update、delete、truncate；空的代表全部
        #[serde(default)]
        publish: Vec<String>,
        /// 分割表的變更以最上層資料表的名義發布
        #[serde(default)]
        via_root: bool,
        /// none、stored；PostgreSQL 18 起
        generated: Option<String>,
    },
    PublicationAddTable {
        table: String,
        /// 只發布這些欄位，PostgreSQL 15 起
        #[serde(default)]
        columns: Vec<String>,
        /// 只發布符合條件的列，PostgreSQL 15 起
        #[serde(default)]
        filter: Option<String>,
        /// 不含子資料表
        #[serde(default)]
        only: bool,
    },
    PublicationSchema {
        schema: String,
        #[serde(default)]
        remove: bool,
    },
    PublicationOptions {
        #[serde(default)]
        publish: Vec<String>,
        #[serde(default)]
        via_root: Option<bool>,
        /// none、stored；PostgreSQL 18 起
        generated: Option<String>,
    },
    PublicationDropTable {
        table: String,
    },
    CreateSubscription {
        name: String,
        conninfo: String,
        publications: Vec<String>,
        /// 建立時就連到來源、建立複寫槽並啟用
        #[serde(default)]
        connect: bool,
        enabled: Option<bool>,
        create_slot: Option<bool>,
        copy_data: Option<bool>,
        #[serde(flatten)]
        tuning: SubscriptionTuning,
    },
    EnableSubscription {
        enabled: bool,
    },
    SubscriptionConnection {
        conninfo: String,
    },
    SubscriptionPublications {
        publications: Vec<String>,
        /// 改完立刻重新讀取來源資料表清單
        #[serde(default)]
        refresh: bool,
    },
    SubscriptionOptions {
        #[serde(flatten)]
        tuning: SubscriptionTuning,
    },
    RefreshSubscription,
    /// 讓訂閱不再對應來源的複寫槽，之後刪除訂閱不需連到來源
    DetachSlot,
    /// 選項每行一個「名稱=值」
    CreateFdw {
        name: String,
        handler: Option<String>,
        validator: Option<String>,
        #[serde(default)]
        options: Vec<String>,
    },
    CreateServer {
        name: String,
        fdw: String,
        server_type: Option<String>,
        version: Option<String>,
        #[serde(default)]
        options: Vec<String>,
    },
    CreateUserMapping {
        /// 角色名稱、PUBLIC 或 CURRENT_USER
        role: String,
        #[serde(default)]
        options: Vec<String>,
    },
    ImportForeignSchema {
        remote_schema: String,
        local_schema: String,
        #[serde(default)]
        limit_to: Vec<String>,
    },
    /// 欄位每行一個「名稱 型別」
    CreateForeignTable {
        name: String,
        server: String,
        columns: Vec<String>,
        #[serde(default)]
        options: Vec<String>,
        /// 上層資料表
        #[serde(default)]
        inherits: Vec<String>,
    },
    /// 值留空代表移除該選項
    SetOptions {
        options: Vec<String>,
    },
    /// 複製既有設定或指定解析器，兩者擇一
    CreateTsConfig {
        name: String,
        copy_from: Option<String>,
        parser: Option<String>,
    },
    CreateTsDictionary {
        name: String,
        template: String,
        #[serde(default)]
        options: Vec<String>,
    },
    CreateTsParser {
        name: String,
        start: String,
        gettoken: String,
        end: String,
        lextypes: String,
        headline: Option<String>,
    },
    CreateTsTemplate {
        name: String,
        init: Option<String>,
        lexize: String,
    },
    /// add、alter、drop
    TsMapping {
        mode: String,
        token_types: Vec<String>,
        #[serde(default)]
        dictionaries: Vec<String>,
    },
    Vacuum {
        #[serde(default)]
        full: bool,
        #[serde(default)]
        freeze: bool,
        #[serde(default)]
        analyze: bool,
        /// 進度訊息送回輸出
        #[serde(default)]
        verbose: bool,
        #[serde(default)]
        skip_locked: bool,
        #[serde(default)]
        disable_page_skipping: bool,
        /// 只處理上層表，PostgreSQL 18 起
        #[serde(default)]
        only: bool,
        truncate: Option<bool>,
        /// PostgreSQL 14 起
        process_toast: Option<bool>,
        /// PostgreSQL 16 起
        process_main: Option<bool>,
        /// PostgreSQL 16 起
        #[serde(default)]
        skip_database_stats: bool,
        /// PostgreSQL 16 起
        #[serde(default)]
        only_database_stats: bool,
        /// auto、on、off
        index_cleanup: Option<String>,
        parallel: Option<i64>,
        /// 例如 256MB；PostgreSQL 16 起
        buffer_usage_limit: Option<String>,
    },
    Analyze {
        #[serde(default)]
        verbose: bool,
        #[serde(default)]
        skip_locked: bool,
        /// 只處理上層表，PostgreSQL 18 起
        #[serde(default)]
        only: bool,
        /// 例如 256MB；PostgreSQL 16 起
        buffer_usage_limit: Option<String>,
    },
    Reindex {
        #[serde(default)]
        concurrently: bool,
        #[serde(default)]
        verbose: bool,
        /// 只重建系統目錄，限整個資料庫
        #[serde(default)]
        system: bool,
        tablespace: Option<String>,
    },
    /// 不指定索引時沿用上次的叢集索引
    Cluster {
        index: Option<String>,
    },
    Truncate {
        #[serde(default)]
        cascade: bool,
        #[serde(default)]
        restart_identity: bool,
    },
    ResetStats,
    CreateDatabase {
        name: String,
        owner: Option<String>,
        template: Option<String>,
        encoding: Option<String>,
        locale: Option<String>,
        tablespace: Option<String>,
        connection_limit: Option<i64>,
        lc_collate: Option<String>,
        lc_ctype: Option<String>,
        /// libc、icu、builtin；PostgreSQL 15 起
        locale_provider: Option<String>,
        icu_locale: Option<String>,
        /// PostgreSQL 16 起
        icu_rules: Option<String>,
        /// PostgreSQL 17 起
        builtin_locale: Option<String>,
        /// wal_log、file_copy；PostgreSQL 15 起
        strategy: Option<String>,
        /// PostgreSQL 15 起
        oid: Option<i64>,
    },
    AlterDatabase {
        allow_connections: Option<bool>,
        is_template: Option<bool>,
        connection_limit: Option<i64>,
    },
    /// 資料庫、角色、函式的執行期參數；value 為空時還原成預設
    SetConfig {
        name: String,
        value: Option<String>,
        /// 角色的參數只在這個資料庫生效
        database: Option<String>,
        /// 資料庫的參數只對這個角色生效
        role: Option<String>,
    },
    /// 資料表、索引、具體化檢視、表空間的儲存參數，每項寫成 名稱=值；值為空時還原成預設
    SetStorage {
        options: Vec<String>,
    },
    SetTablespace {
        tablespace: String,
    },
    SetLogged {
        logged: bool,
    },
    Inherit {
        table: String,
        #[serde(default)]
        remove: bool,
    },
    AddColumn {
        name: String,
        type_name: String,
        #[serde(default)]
        not_null: bool,
        default: Option<String>,
        /// always、by_default
        identity: Option<String>,
        /// 計算欄位的運算式
        generated: Option<String>,
        collation: Option<String>,
    },
    AlterColumn {
        column: String,
        type_name: Option<String>,
        /// 換型別時的轉換運算式
        using: Option<String>,
        not_null: Option<bool>,
        default: Option<String>,
        #[serde(default)]
        drop_default: bool,
        /// always、by_default、drop
        identity: Option<String>,
        /// 統計取樣目標，-1 為預設
        statistics: Option<i64>,
        /// plain、external、extended、main
        storage: Option<String>,
        /// default、pglz、lz4（PostgreSQL 14 起）
        compression: Option<String>,
        /// n_distinct、n_distinct_inherited，每項寫成 名稱=值；值為空時還原成預設
        #[serde(default)]
        options: Vec<String>,
    },
    RenameColumn {
        column: String,
        name: String,
    },
    DropColumn {
        column: String,
        #[serde(default)]
        cascade: bool,
    },
    CommentColumn {
        column: String,
        text: Option<String>,
    },
    CreateIndex {
        name: String,
        /// 欄位或運算式清單，例如 lower(email), created_at DESC
        columns: String,
        method: Option<String>,
        #[serde(default)]
        unique: bool,
        /// 只附帶、不參與排序的欄位
        #[serde(default)]
        include: Vec<String>,
        condition: Option<String>,
        fillfactor: Option<i64>,
        tablespace: Option<String>,
        #[serde(default)]
        concurrently: bool,
        /// PostgreSQL 15 起
        #[serde(default)]
        nulls_not_distinct: bool,
        /// 只建在分割表本身
        #[serde(default)]
        only: bool,
        /// 索引參數，每項寫成 名稱=值
        #[serde(default)]
        options: Vec<String>,
    },
    CreateView {
        name: String,
        query: String,
        #[serde(default)]
        replace: bool,
        #[serde(default)]
        security_barrier: bool,
        #[serde(default)]
        security_invoker: bool,
        /// local、cascaded
        check_option: Option<String>,
    },
    AlterFunction {
        volatility: Option<String>,
        strict: Option<bool>,
        security_definer: Option<bool>,
        leakproof: Option<bool>,
        /// unsafe、restricted、safe
        parallel: Option<String>,
        cost: Option<i64>,
        rows: Option<i64>,
        /// 協助規劃器估算的函式
        support: Option<String>,
    },
    CreateAggregate {
        name: String,
        arguments: String,
        /// 狀態轉換函式與狀態型別
        sfunc: String,
        stype: String,
        finalfunc: Option<String>,
        combinefunc: Option<String>,
        initcond: Option<String>,
        sortop: Option<String>,
        /// unsafe、restricted、safe
        parallel: Option<String>,
    },
    CreateOperator {
        name: String,
        function: String,
        left: Option<String>,
        right: String,
        commutator: Option<String>,
        negator: Option<String>,
        restrict: Option<String>,
        join: Option<String>,
        #[serde(default)]
        hashes: bool,
        #[serde(default)]
        merges: bool,
    },
    /// 沒給輸入輸出函式時建立殼型別
    CreateBaseType {
        name: String,
        input: Option<String>,
        output: Option<String>,
        receive: Option<String>,
        send: Option<String>,
        /// 位元組數，-1 為變動長度
        length: Option<i64>,
        like: Option<String>,
        typmod_in: Option<String>,
        typmod_out: Option<String>,
        analyze: Option<String>,
        /// PostgreSQL 14 起
        subscript: Option<String>,
        default: Option<String>,
        category: Option<String>,
        #[serde(default)]
        preferred: bool,
        element: Option<String>,
        delimiter: Option<String>,
        /// char、int2、int4、double
        alignment: Option<String>,
        /// plain、external、extended、main
        storage: Option<String>,
        #[serde(default)]
        passed_by_value: bool,
        #[serde(default)]
        collatable: bool,
    },
    SecurityLabel {
        provider: String,
        label: Option<String>,
    },
    /// 權限管理：密碼由伺服器轉成 SCRAM 驗證碼
    CreateRole {
        name: String,
        #[serde(default)]
        login: bool,
        password: Option<String>,
        #[serde(default)]
        superuser: bool,
        #[serde(default)]
        createdb: bool,
        #[serde(default)]
        createrole: bool,
        #[serde(default)]
        replication: bool,
        #[serde(default)]
        bypassrls: bool,
        connection_limit: Option<i64>,
        valid_until: Option<String>,
        #[serde(default)]
        member_of: Vec<String>,
        inherit: Option<bool>,
    },
    AlterRole {
        login: Option<bool>,
        superuser: Option<bool>,
        createdb: Option<bool>,
        createrole: Option<bool>,
        inherit: Option<bool>,
        replication: Option<bool>,
        bypassrls: Option<bool>,
        connection_limit: Option<i64>,
        valid_until: Option<String>,
    },
    SetPassword {
        password: Option<String>,
    },
    GrantMembership {
        roles: Vec<String>,
        #[serde(default)]
        admin: bool,
        /// PostgreSQL 16 起
        inherit: Option<bool>,
        /// PostgreSQL 16 起
        set: Option<bool>,
        /// 改成把 roles 加入這個角色
        #[serde(default)]
        reverse: bool,
    },
    RevokeMembership {
        roles: Vec<String>,
        /// 改成把 roles 移出這個角色
        #[serde(default)]
        reverse: bool,
    },
    ReassignOwned {
        role: String,
    },
    DropOwned {
        #[serde(default)]
        cascade: bool,
    },
    /// 對單一物件，或 schema 內同類的全部物件授權或撤銷
    GrantPrivileges {
        privileges: Vec<String>,
        roles: Vec<String>,
        /// object、all_tables、all_sequences、all_functions
        scope: Option<String>,
        /// 只授權資料表的這些欄位
        #[serde(default)]
        columns: Vec<String>,
        #[serde(default)]
        grant_option: bool,
        #[serde(default)]
        revoke: bool,
    },
    DefaultPrivileges {
        /// tables、sequences、functions、types
        scope: String,
        privileges: Vec<String>,
        roles: Vec<String>,
        for_role: Option<String>,
        #[serde(default)]
        revoke: bool,
    },
    CreateLanguage {
        name: String,
        #[serde(default)]
        trusted: bool,
        /// 處理函式，例如 plpgsql_call_handler
        handler: String,
        inline: Option<String>,
        validator: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdlPreview {
    pub sql: String,
    pub summary: String,
}

/// 結構比對：一邊的位置
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareSide {
    pub link_id: String,
    pub database: String,
    pub schema: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareRequest {
    pub source: CompareSide,
    pub target: CompareSide,
    #[serde(default)]
    pub include_drops: bool,
}

/// 結構比對：一個物件的結果；status 為 only_source、only_target、different、same
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareItem {
    pub kind: String,
    pub name: String,
    pub status: String,
    pub source_sql: Option<String>,
    pub target_sql: Option<String>,
    pub statements: Vec<String>,
    pub destructive: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareSummary {
    pub only_source: u32,
    pub only_target: u32,
    pub different: u32,
    pub same: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareResult {
    pub items: Vec<CompareItem>,
    pub summary: CompareSummary,
    pub script: String,
    pub diagram: CompareDiagram,
}

/// 結構比對圖：兩邊資料表合併後的欄位與外鍵，各自帶比對狀態
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareDiagram {
    pub tables: Vec<CompareTable>,
    pub relations: Vec<CompareRelation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareTable {
    pub name: String,
    pub status: String,
    pub columns: Vec<CompareColumn>,
}

/// 型別取來源那邊；只有目標有的欄位取目標
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub status: String,
    pub pk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareRelation {
    pub name: String,
    pub from: String,
    pub to: String,
    pub status: String,
}

/// 某種物件的數量；kind 與物件樹的分組代號相同
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindCount {
    pub kind: String,
    pub count: i64,
}

/// 資料表的大小與使用統計；統計值自上次重設後累計
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableStat {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    /// table 或 matview
    pub kind: String,
    /// 含索引與大型欄位；分割表為全部分割區加總
    pub total_bytes: i64,
    pub index_bytes: i64,
    /// 還沒分析過的表為 None
    pub rows: Option<i64>,
    pub seq_scans: i64,
    pub index_scans: i64,
    pub live_rows: i64,
    pub dead_rows: i64,
    pub last_vacuum: Option<String>,
    pub last_analyze: Option<String>,
}

/// 需要留意的一項；code 決定說明文字與建議動作
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// no_primary_key、needs_vacuum、invalid_index、unused_index、fk_without_index
    pub code: String,
    /// 點開時要開的物件
    pub kind: String,
    pub oid: u32,
    pub name: String,
    /// 補充數字：無效列數、索引大小、外鍵名稱
    pub detail: String,
}

/// 資料庫總覽
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DbOverview {
    /// 沒有權限時為 None
    pub size_bytes: Option<i64>,
    pub connections: i64,
    /// 0 到 100；還沒有讀取紀錄為 None
    pub cache_hit: Option<f64>,
    /// 使用者 schema 內各種物件的數量
    pub counts: Vec<KindCount>,
    /// 由大到小，最多 400 張
    pub tables: Vec<TableStat>,
    pub truncated: bool,
    /// 有表被鎖住時改用估計大小
    pub estimated: bool,
    pub findings: Vec<Finding>,
}

/// 指向另一張表的外鍵
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRef {
    pub constraint: String,
    pub oid: u32,
    /// 含 schema 的名稱
    pub table: String,
    pub from_columns: Vec<String>,
    pub to_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub nullable: bool,
    pub default: Option<String>,
    /// 自動編號
    pub identity: bool,
    /// 計算欄位的運算式
    pub generated: Option<String>,
    pub pk: bool,
    pub unique: bool,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileIndex {
    pub oid: u32,
    pub name: String,
    pub method: String,
    pub columns: String,
    pub primary: bool,
    pub unique: bool,
    pub valid: bool,
    pub bytes: i64,
    pub scans: i64,
}

/// 資料表結構頁
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableProfile {
    pub stat: TableStat,
    pub heap_bytes: i64,
    pub toast_bytes: i64,
    pub comment: Option<String>,
    pub columns: Vec<ProfileColumn>,
    pub indexes: Vec<ProfileIndex>,
    pub references: Vec<ProfileRef>,
    pub referenced_by: Vec<ProfileRef>,
}

/// 物件統計的一項；鍵由前端轉成名稱與單位
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatValue {
    pub key: String,
    pub number: Option<f64>,
    /// 時間（RFC 3339）或文字
    pub text: Option<String>,
}

/// 欄位統計，來自最近一次 ANALYZE
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnStat {
    pub name: String,
    /// 空值比例，0 到 1
    pub null_fraction: f64,
    /// 平均位元組數
    pub width: i32,
    /// 估計的不同值數量
    pub distinct: Option<f64>,
    /// 實體順序與值順序的相關程度，-1 到 1
    pub correlation: Option<f64>,
}

/// 物件的統計分頁
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectStats {
    pub values: Vec<StatValue>,
    pub columns: Vec<ColumnStat>,
}

/// 依物件產生的語句樣板
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectScript {
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowCount {
    pub rows: i64,
    pub elapsed_ms: u64,
}

/// 複寫：正在接收 WAL 的備援節點
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicaItem {
    pub pid: i32,
    pub user: Option<String>,
    pub application: Option<String>,
    pub client: Option<String>,
    /// startup、catchup、streaming、backup、stopping
    pub state: Option<String>,
    /// async、potential、sync、quorum
    pub sync_state: Option<String>,
    pub started: Option<String>,
    pub sent_lsn: Option<String>,
    pub replay_lsn: Option<String>,
    /// 落後的位元組：還沒送出、還沒寫入、還沒寫到磁碟、還沒重播
    pub sent_lag: Option<i64>,
    pub write_lag: Option<i64>,
    pub flush_lag: Option<i64>,
    pub replay_lag: Option<i64>,
    /// 重播落後的秒數；沒有新的寫入時為空
    pub replay_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotItem {
    pub name: String,
    /// physical、logical
    pub slot_type: String,
    pub plugin: Option<String>,
    pub database: Option<String>,
    pub active: bool,
    pub temporary: bool,
    pub restart_lsn: Option<String>,
    /// 為這個複寫槽保留的 WAL 位元組
    pub retained: Option<i64>,
    /// reserved、extended、unreserved、lost
    pub wal_status: Option<String>,
}

/// 這台是備援節點時，它從哪裡接收 WAL
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReceiverInfo {
    pub status: Option<String>,
    pub sender_host: Option<String>,
    pub sender_port: Option<i32>,
    pub slot: Option<String>,
    pub received_lsn: Option<String>,
    pub replayed_lsn: Option<String>,
    /// 已收到但還沒重播的位元組
    pub replay_lag: Option<i64>,
    /// 最後一筆重播的交易距今秒數
    pub replay_seconds: Option<f64>,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionStat {
    pub name: String,
    pub pid: Option<i32>,
    pub received_lsn: Option<String>,
    pub last_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicationStatus {
    /// 這台是備援節點
    pub in_recovery: bool,
    pub wal_level: String,
    pub lsn: Option<String>,
    pub replicas: Vec<ReplicaItem>,
    pub slots: Vec<SlotItem>,
    pub receiver: Option<ReceiverInfo>,
    pub subscriptions: Vec<SubscriptionStat>,
}

/// ERD：資料表欄位
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub nullable: bool,
    pub pk: bool,
    pub fk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdTable {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: String,
    /// 其他 schema 被參照到的表
    pub external: bool,
    pub columns: Vec<ErdColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdRelation {
    pub name: String,
    pub from: u32,
    pub from_columns: Vec<String>,
    pub to: u32,
    pub to_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdModel {
    pub tables: Vec<ErdTable>,
    pub relations: Vec<ErdRelation>,
}

/// ERD 設計：新表與關聯
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdDesignColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub pk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdDesignTable {
    pub name: String,
    pub columns: Vec<ErdDesignColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdDesignRelation {
    pub from_table: String,
    pub from_columns: Vec<String>,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdDesign {
    pub schema: String,
    #[serde(default)]
    pub tables: Vec<ErdDesignTable>,
    #[serde(default)]
    pub relations: Vec<ErdDesignRelation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErdStatements {
    pub statements: Vec<String>,
}

/// 監控：連線數分類
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionCounts {
    pub total: i64,
    pub active: i64,
    pub idle: i64,
    pub idle_in_transaction: i64,
    pub waiting: i64,
}

/// 監控統計快照，累計數字由前端相減算出速率
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorStats {
    pub at: String,
    pub connections: ConnectionCounts,
    pub max_connections: i64,
    pub xact_commit: i64,
    pub xact_rollback: i64,
    pub blks_hit: i64,
    pub blks_read: i64,
    pub tup_returned: i64,
    pub tup_fetched: i64,
    pub tup_inserted: i64,
    pub tup_updated: i64,
    pub tup_deleted: i64,
    pub temp_bytes: i64,
    pub deadlocks: i64,
    pub database_bytes: Option<i64>,
    pub wal_bytes: Option<i64>,
    pub uptime_seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionItem {
    pub pid: i32,
    pub user: Option<String>,
    pub database: Option<String>,
    pub application: Option<String>,
    pub client: Option<String>,
    pub backend_type: Option<String>,
    pub state: Option<String>,
    pub wait: Option<String>,
    pub blocked_by: Vec<i32>,
    pub backend_start: Option<String>,
    pub xact_start: Option<String>,
    pub query_start: Option<String>,
    pub query: Option<String>,
    /// 監控自己用的連線
    #[serde(rename = "self")]
    pub is_self: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockItem {
    pub pid: Option<i32>,
    pub locktype: String,
    pub relation: Option<String>,
    pub mode: String,
    pub granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedItem {
    pub gid: String,
    pub owner: String,
    pub database: String,
    pub prepared: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorActivity {
    pub sessions: Vec<SessionItem>,
    pub locks: Vec<LockItem>,
    pub prepared: Vec<PreparedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActionResult {
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerLog {
    pub file: Option<String>,
    pub content: String,
    pub note: Option<String>,
}

/// 伺服器參數
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingItem {
    pub name: String,
    pub setting: String,
    pub unit: Option<String>,
    pub category: String,
    pub description: String,
    pub context: String,
    pub vartype: String,
    pub source: String,
    pub min: Option<String>,
    pub max: Option<String>,
    pub enumvals: Vec<String>,
    pub boot_value: Option<String>,
    pub reset_value: Option<String>,
    pub pending_restart: bool,
    /// 自動設定檔裡的值
    pub file_value: Option<String>,
    /// reload、restart、readonly
    pub apply: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingChange {
    pub name: String,
    /// null 代表恢復預設
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsRequest {
    pub changes: Vec<SettingChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsPlan {
    pub statements: Vec<String>,
    pub restart_required: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsApplied {
    pub items: Vec<SettingItem>,
    pub restart_required: Vec<String>,
}

/// 備份還原工具的偵測結果
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub path: Option<String>,
    pub version: Option<String>,
    /// 有已知的安全漏洞，還原時不使用
    #[serde(default)]
    pub outdated: bool,
}

/// 檔案空間的名稱規則
pub fn file_name_ok(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    // Windows 的保留名稱，任何副檔名都不能用
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    (1..=200).contains(&name.len())
        && !reserved
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && name.chars().all(|c| c.is_alphanumeric() || " .-_()".contains(c))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub modified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    /// 空白代表最上層
    pub path: String,
    /// 單位是位元組
    pub used: u64,
    pub quota: u64,
    pub upload_limit: u64,
    pub items: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMkdir {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRename {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFile {
    /// 相對於備份資料夾的路徑
    pub name: String,
    pub size: u64,
    pub modified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRequest {
    /// database、globals、roles、tablespaces、server
    pub scope: String,
    pub database: Option<String>,
    /// custom、plain、tar、directory
    pub format: String,
    /// 同時備份幾張資料表，只有 directory 可用
    #[serde(default)]
    pub jobs: Option<i64>,
    /// 檔案空間裡的資料夾，沒給就是備份資料夾
    pub folder: Option<String>,
    /// all、schema、data、statistics，或用逗號組合的 pre-data、data、post-data
    pub section: Option<String>,
    #[serde(default)]
    pub schemas: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    /// 資料表的選取與排除連同子資料表與分割區
    #[serde(default)]
    pub with_children: bool,
    /// 整台伺服器備份時略過的資料庫
    #[serde(default)]
    pub exclude_databases: Vec<String>,
    #[serde(default)]
    pub exclude_schemas: Vec<String>,
    #[serde(default)]
    pub exclude_tables: Vec<String>,
    /// 只留結構、不輸出資料的資料表
    #[serde(default)]
    pub exclude_table_data: Vec<String>,
    #[serde(default)]
    pub no_owner: bool,
    #[serde(default)]
    pub no_privileges: bool,
    /// 其他開關，名稱同 pg_dump 的長選項，例如 no-comments
    #[serde(default)]
    pub flags: Vec<String>,
    /// 用這個角色的權限執行
    pub role: Option<String>,
    pub encoding: Option<String>,
    /// 0 到 9
    pub compress: Option<i64>,
    pub rows_per_insert: Option<i64>,
    /// 等鎖最多幾秒
    pub lock_wait: Option<i64>,
    pub extra_float_digits: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRequest {
    /// 檔案空間裡的路徑
    pub file: String,
    pub database: String,
    #[serde(default)]
    pub clean: bool,
    #[serde(default)]
    pub no_owner: bool,
    #[serde(default)]
    pub single_transaction: bool,
    /// all、schema、data、statistics，或用逗號組合的 pre-data、data、post-data
    pub section: Option<String>,
    #[serde(default)]
    pub schemas: Vec<String>,
    #[serde(default)]
    pub exclude_schemas: Vec<String>,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default)]
    pub indexes: Vec<String>,
    /// 名稱要帶參數型別，例如 add(integer, integer)
    #[serde(default)]
    pub functions: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<String>,
    /// 其他開關，名稱同 pg_restore 的長選項，例如 no-comments
    #[serde(default)]
    pub flags: Vec<String>,
    /// 用這個角色的權限執行
    pub role: Option<String>,
    /// 同時執行幾個工作，不能和單一交易一起用
    pub jobs: Option<i64>,
}

/// 背景程序：維護、匯入、匯出
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: String,
    /// maintenance、import、export、backup、restore、cloud
    pub kind: String,
    pub title: String,
    pub link_name: String,
    pub database: String,
    /// running、succeeded、failed、cancelled
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDetail {
    pub job: JobInfo,
    pub output: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdlApplied {
    pub sql: String,
    pub summary: String,
    /// 物件已被刪除，前端應關閉它的分頁
    pub dropped: bool,
}

/// 網頁版 psql 終端機清單
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalList {
    /// 設定檔是否開啟
    pub enabled: bool,
    /// 這個平台能不能用
    pub supported: bool,
    /// 偵測到的 psql 路徑
    pub psql: Option<String>,
    pub items: Vec<TerminalInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub link_name: String,
    pub database: String,
    pub started_at: String,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpen {
    /// 省略時用 link 的資料庫
    pub database: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutput {
    /// 下次要帶的位置（累計位元組數）
    pub next: u64,
    pub data: String,
    pub running: bool,
    /// 最後的輸出是密碼提示
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInput {
    pub line: Option<String>,
    #[serde(default)]
    pub interrupt: bool,
}

/// 除錯器能不能用
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebuggerStatus {
    /// 已建立 pldbgapi 擴充套件
    pub installed: bool,
    /// shared_preload_libraries 含 plugin_debugger
    pub preloaded: bool,
    /// 連線角色是超級使用者
    pub superuser: bool,
    pub version: Option<String>,
    /// 查詢時帶了 oid 才有
    pub function: Option<DebugTarget>,
}

/// 要除錯的函式，給參數表單用
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugTarget {
    /// schema.名稱(參數型別)
    pub signature: String,
    pub language: String,
    pub procedure: bool,
    /// 呼叫時要給值的參數，依宣告順序
    pub params: Vec<DebugParam>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugParam {
    /// 沒有名稱時為空字串
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    /// 有預設值，可以省略
    pub optional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugMode {
    /// pgMote 代為呼叫函式
    Direct,
    /// 等任一個連線呼叫到
    Indirect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugArg {
    /// null 代表傳 NULL
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugOpen {
    pub oid: u32,
    pub mode: DebugMode,
    #[serde(default)]
    pub args: Vec<DebugArg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugPhase {
    /// 間接模式等人呼叫
    Waiting,
    Paused,
    Running,
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugInfo {
    pub id: String,
    /// schema.名稱(參數型別)
    pub function: String,
    pub mode: DebugMode,
    pub status: DebugPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugFrame {
    /// 0 是最內層
    pub level: i32,
    pub function: String,
    pub oid: u32,
    pub line: i32,
    pub args: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugVariable {
    pub name: String,
    /// A 參數、L 區域變數、P 套件變數
    pub class: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugBreakpoint {
    pub oid: u32,
    pub line: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// 超過 1000 列時捨棄多的
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugState {
    pub version: u64,
    pub status: DebugPhase,
    pub oid: Option<u32>,
    pub source: Option<String>,
    pub line: Option<i32>,
    pub stack: Vec<DebugFrame>,
    pub variables: Vec<DebugVariable>,
    pub breakpoints: Vec<DebugBreakpoint>,
    pub result: Option<DebugResult>,
    pub notices: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugAction {
    StepInto,
    StepOver,
    Continue,
    Stop,
    ToggleBreakpoint,
    Deposit,
    SelectFrame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugCommand {
    pub action: DebugAction,
    pub oid: Option<u32>,
    pub line: Option<i32>,
    pub name: Option<String>,
    pub value: Option<String>,
    pub frame: Option<i32>,
}

/// EDB：Package 的一個成員；kind 為 function、procedure、variable
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageMember {
    pub kind: String,
    pub name: String,
    /// 函式與程序是參數，變數是型別
    pub detail: String,
    pub returns: Option<String>,
    pub public: bool,
}

/// EDB：要產生的語句
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EdbStatement {
    Package { schema: String, name: String },
    Synonym { schema: String, name: String, target_schema: String, target_name: String },
    CompoundTrigger { schema: String, table: String, name: String, events: Vec<String> },
    ResourceGroup { name: String, cpu_rate_limit: Option<f64>, dirty_rate_limit: Option<f64> },
    Program(DbmsProgramSpec),
    Schedule(DbmsScheduleSpec),
    Job(DbmsJobSpec),
    Control { target: DbmsKind, name: String, action: DbmsAction, #[serde(default)] force: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbmsKind {
    Program,
    Schedule,
    Job,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbmsAction {
    Enable,
    Disable,
    Run,
    Drop,
}

/// EDB 排程器：程式的一個參數
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsArgument {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsProgramSpec {
    pub name: String,
    /// PLSQL_BLOCK 或 PROCEDURE
    pub program_type: String,
    pub action: String,
    #[serde(default)]
    pub arguments: Vec<DbmsArgument>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub comments: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsScheduleSpec {
    pub name: String,
    pub repeat_interval: String,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
}

/// 程式加排程，或動作加重複頻率，兩種擇一
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsJobSpec {
    pub name: String,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    /// PLSQL_BLOCK 或 STORED_PROCEDURE
    #[serde(default)]
    pub job_type: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub repeat_interval: Option<String>,
    /// 依序傳給程式的參數值
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub comments: Option<String>,
}

/// EDB 排程器：裝好了沒有；沒有權限看設定時為空
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsStatus {
    pub preloaded: Option<bool>,
    pub database_listed: Option<bool>,
    pub job_scheduler: bool,
    pub dbms_scheduler: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsProgram {
    pub name: String,
    pub program_type: Option<String>,
    pub action: Option<String>,
    pub arguments: Option<String>,
    pub enabled: bool,
    pub comments: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsSchedule {
    pub name: String,
    pub repeat_interval: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub comments: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsJob {
    pub name: String,
    pub program: Option<String>,
    pub schedule: Option<String>,
    pub action: Option<String>,
    pub repeat_interval: Option<String>,
    pub enabled: bool,
    /// r 執行中、s 成功、f 失敗
    pub last_status: Option<String>,
    pub last_start: Option<String>,
    pub next_run: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsList {
    pub programs: Vec<DbmsProgram>,
    pub schedules: Vec<DbmsSchedule>,
    pub jobs: Vec<DbmsJob>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbmsRun {
    pub id: i64,
    pub status: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

/// PGD：連線的資料庫是不是叢集節點
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgdStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub node_name: Option<String>,
    pub group_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgdGroup {
    pub name: String,
    #[serde(rename = "type")]
    pub group_type: Option<String>,
    pub parent: Option<String>,
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgdNode {
    pub name: String,
    pub group: Option<String>,
    pub kind: Option<String>,
    pub state: Option<String>,
    pub target_state: Option<String>,
    /// 其他節點沒有回應時為空
    pub version: Option<String>,
    pub is_local: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PgdSlot {
    pub origin: String,
    pub target: String,
    pub state: Option<String>,
    pub active: bool,
    pub lag_seconds: Option<f64>,
    pub lag_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgdRaft {
    pub group: String,
    pub leader: Option<String>,
    pub voting_nodes: Option<i32>,
    pub states: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PgdReplication {
    pub slots: Vec<PgdSlot>,
    pub raft: Vec<PgdRaft>,
    /// 其他節點沒有回應，Raft 只有這個節點看到的狀態
    pub raft_partial: bool,
}

/// AI 設定；金鑰不會讀回
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSettings {
    /// 設定檔的開關
    pub enabled: bool,
    /// 已經有金鑰
    pub configured: bool,
    pub model: String,
    pub base_url: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AiSettingsUpdate {
    /// 空值代表不變，空字串代表刪除
    pub api_key: Option<String>,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSqlRequest {
    pub question: String,
    pub schemas: Vec<String>,
    /// 回答用的語系
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSqlAnswer {
    /// 答不出來時為空，原因在說明裡
    pub sql: Option<String>,
    pub explanation: String,
    pub tables_sent: u32,
    pub tables_total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRunRequest {
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRunResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiExplainRequest {
    pub sql: String,
    /// 執行計畫的 JSON 原文
    pub plan: String,
    pub language: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiReportKind {
    Security,
    Performance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReportRequest {
    pub kind: AiReportKind,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReport {
    pub summary: String,
    pub findings: Vec<AiFinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiSeverity {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiFinding {
    pub severity: AiSeverity,
    pub title: String,
    pub detail: String,
    pub sql: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    Aws,
    Azure,
    Gcp,
    Starfleet,
}

impl CloudProvider {
    pub const ALL: [Self; 4] = [Self::Aws, Self::Azure, Self::Gcp, Self::Starfleet];

    pub fn code(self) -> &'static str {
        match self {
            Self::Aws => "aws",
            Self::Azure => "azure",
            Self::Gcp => "gcp",
            Self::Starfleet => "starfleet",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aws => "Amazon RDS",
            Self::Azure => "Azure Database for PostgreSQL",
            Self::Gcp => "Google Cloud SQL",
            Self::Starfleet => "pgEdge Starfleet",
        }
    }
}

/// 雲端憑證，只進不出
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum CloudCredentials {
    Aws { access_key_id: String, secret_access_key: String, session_token: Option<String> },
    Azure { tenant_id: String, client_id: String, client_secret: String, subscription_id: String },
    /// 服務帳號金鑰檔的內容
    Gcp { key_json: String },
    Starfleet { client_id: String, client_secret: String },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CloudAccountCreate {
    pub name: String,
    pub credentials: CloudCredentials,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAccount {
    pub id: i64,
    pub provider: CloudProvider,
    pub name: String,
    /// 服務回報的身分
    pub identity: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudIp {
    pub ip: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudInstance {
    /// 匯入與允許連入時原樣帶回
    pub id: String,
    pub name: String,
    pub region: String,
    pub version: String,
    /// 服務回報的原文
    pub status: String,
    pub ready: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub public: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CloudImport {
    pub region: String,
    pub instance: String,
    /// 連線名稱
    pub name: String,
    /// Starfleet 填 admin、application、application_read_only
    pub username: String,
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudChoice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudClass {
    pub id: String,
    pub label: String,
    pub high_availability: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudStorage {
    pub types: Vec<String>,
    /// 有內容時只能選其中之一
    pub sizes_gb: Vec<u32>,
    pub min_gb: u32,
    pub max_gb: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudOptions {
    pub regions: Vec<CloudChoice>,
    /// 查規格用的版本
    pub version: Option<String>,
    pub versions: Vec<CloudChoice>,
    pub classes: Vec<CloudClass>,
    /// 空值代表大小跟著規格走
    pub storage: Option<CloudStorage>,
    /// 只有 Azure 有
    pub resource_groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudDeploy {
    pub region: String,
    pub name: String,
    pub version: String,
    pub class: String,
    pub storage_gb: Option<u32>,
    pub storage_type: Option<String>,
    pub iops: Option<u32>,
    pub admin_user: Option<String>,
    /// 允許連入的 IPv4 範圍；空的代表不開放公開存取
    pub allow: Vec<String>,
    pub high_availability: bool,
    pub resource_group: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CloudDeployStarted {
    pub job: JobInfo,
    /// 只出現這一次；由服務產生時為空
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAllow {
    pub region: String,
    pub instance: String,
    pub cidr: String,
}

/// 這個資料庫裝了哪些排程器；沒裝的是空的
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerStatus {
    pub pgagent: Option<PgAgentInfo>,
    pub timetable: Option<TimetableInfo>,
    /// 伺服器的時區，排程照這個時區執行
    pub time_zone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PgAgentInfo {
    pub version: Option<String>,
    /// 工作分類
    pub classes: Vec<String>,
    /// 執行中的 pgAgent 程式所在的主機
    pub agents: Vec<String>,
}

/// 選到的時間；空的表示不限
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTimes {
    pub minutes: Vec<u8>,
    pub hours: Vec<u8>,
    /// 0 是星期日
    pub weekdays: Vec<u8>,
    /// 1 到 31，32 是當月最後一天
    pub monthdays: Vec<u8>,
    pub months: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobItem {
    pub id: i32,
    pub name: String,
    pub class: String,
    pub enabled: bool,
    pub running: bool,
    pub last_run: Option<String>,
    pub next_run: Option<String>,
    /// r 執行中、s 成功、f 失敗、i 沒有步驟、d 中斷
    pub last_status: Option<String>,
    /// 啟用中的排程
    pub times: Vec<AgentTimes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStepKind {
    Sql,
    /// 在 pgAgent 所在的主機執行指令
    Batch,
}

/// 步驟失敗時整個工作怎麼算
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOnError {
    Fail,
    Success,
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStep {
    /// 沒有編號的是新增的
    pub id: Option<i32>,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub kind: AgentStepKind,
    pub code: String,
    /// SQL 步驟填資料庫名稱或連線字串其中一個
    pub database: String,
    pub connection: String,
    pub on_error: AgentOnError,
}

/// 不執行的日期與時間；空的一邊表示不限
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentException {
    pub date: Option<String>,
    pub time: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSchedule {
    /// 沒有編號的是新增的
    pub id: Option<i32>,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub start: String,
    pub end: Option<String>,
    pub times: AgentTimes,
    pub exceptions: Vec<AgentException>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentJob {
    pub name: String,
    pub class: String,
    pub description: String,
    /// 指定由哪台主機的 pgAgent 執行；空白不限
    pub host: String,
    pub enabled: bool,
    pub steps: Vec<AgentStep>,
    pub schedules: Vec<AgentSchedule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobCreated {
    pub id: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRun {
    pub status: String,
    pub start: String,
    pub duration_ms: Option<i64>,
    pub steps: Vec<AgentStepRun>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStepRun {
    pub name: String,
    pub status: String,
    /// 批次步驟的結束碼，或 SQL 影響的列數
    pub result: Option<i32>,
    pub start: String,
    pub duration_ms: Option<i64>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableInfo {
    /// 連線中的 pg_timetable 程式名稱
    pub workers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableChain {
    pub id: i64,
    pub name: String,
    /// cron 字串；空的是每分鐘
    pub schedule: Option<String>,
    pub live: bool,
    pub client_name: Option<String>,
    pub max_instances: Option<i32>,
    pub self_destruct: bool,
    pub exclusive: bool,
    pub running: bool,
    pub last_run: Option<String>,
    pub last_code: Option<i32>,
    pub tasks: Vec<TimetableTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableTask {
    pub name: Option<String>,
    pub kind: String,
    pub command: String,
    pub parameters: Option<String>,
    pub ignore_error: bool,
    pub live: bool,
    pub run_as: Option<String>,
    /// 在別台資料庫執行；連線字串可能有密碼，不回傳
    pub remote: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimetableKind {
    Sql,
    /// 在 pg_timetable 所在的主機執行程式
    Program,
}

/// 建立只有一個步驟的工作
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableCreate {
    pub name: String,
    pub schedule: String,
    pub kind: TimetableKind,
    pub command: String,
    /// 程式的參數，一個一項
    pub arguments: Vec<String>,
    pub live: bool,
    pub client_name: Option<String>,
    pub max_instances: Option<i32>,
    pub self_destruct: bool,
    pub ignore_errors: bool,
    pub exclusive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableCreated {
    pub id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimetableRun {
    pub task: Option<String>,
    pub command: Option<String>,
    pub start: Option<String>,
    pub duration_ms: Option<i64>,
    pub code: Option<i32>,
    pub output: Option<String>,
}
