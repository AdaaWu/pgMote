//! API 的錯誤型別與 JSON 取值

use axum::{
    Json,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use pgmote_shared::{ApiError, Diagnosis, FieldError, Permission};
use serde::de::DeserializeOwned;

#[derive(Debug)]
pub struct ApiErr {
    pub status: StatusCode,
    pub body: Box<ApiError>,
}

pub type ApiResult<T> = Result<T, ApiErr>;

impl ApiErr {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        let body = ApiError { code: code.into(), message: message.into(), ..ApiError::default() };
        Self { status, body: Box::new(body) }
    }

    pub fn unauthenticated() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthenticated", "請先登入")
    }

    pub fn permission_denied(permission: Permission) -> Self {
        let message = format!("你的角色沒有「{}」的權限", permission.label());
        Self::new(StatusCode::FORBIDDEN, "permission_denied", message)
    }

    /// 端點沒有寫進權限表
    pub fn not_classified() -> Self {
        Self::new(StatusCode::FORBIDDEN, "permission_denied", "這個功能還沒有設定權限，已拒絕")
    }

    /// 看得到但不是自己的連線
    pub fn owner_only() -> Self {
        Self::new(StatusCode::FORBIDDEN, "owner_only", "這條連線是別人共用給你的，只有擁有者能做這個動作")
    }

    pub fn password_change_required() -> Self {
        Self::new(StatusCode::FORBIDDEN, "password_change_required", "請先變更密碼")
    }

    pub fn mfa_setup_required() -> Self {
        Self::new(StatusCode::FORBIDDEN, "mfa_setup_required", "請先設定兩階段驗證")
    }

    /// 設定檔沒有開這個登入方式
    pub fn source_disabled() -> Self {
        Self::new(StatusCode::FORBIDDEN, "source_disabled", "沒有開放這個登入方式")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "找不到這個資源")
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    pub fn locked(retry_after_secs: u64) -> Self {
        let mut error = Self::new(StatusCode::TOO_MANY_REQUESTS, "locked", "嘗試次數過多，請稍後再試");
        error.body.retry_after_secs = Some(retry_after_secs);
        error
    }

    pub fn limit_reached(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", message)
    }

    pub fn vault_locked() -> Self {
        Self::new(StatusCode::LOCKED, "vault_locked", "金鑰尚未解鎖，請重新登入")
    }

    pub fn validation(fields: Vec<FieldError>) -> Self {
        let mut error = Self::new(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed", "欄位內容不正確");
        error.body.fields = fields;
        error
    }

    pub fn field(field: &str, message: impl Into<String>) -> Self {
        Self::validation(vec![FieldError { field: field.into(), message: message.into() }])
    }

    pub fn pg_connect_failed(diagnosis: Diagnosis) -> Self {
        let mut error = Self::new(StatusCode::BAD_GATEWAY, "pg_connect_failed", "連不上資料庫");
        error.body.diagnosis = Some(diagnosis);
        error
    }

    pub fn pg_error(sqlstate: Option<String>, server_message: String) -> Self {
        let mut error = Self::new(StatusCode::BAD_GATEWAY, "pg_error", "資料庫回報錯誤");
        error.body.sqlstate = sqlstate;
        error.body.server_message = Some(server_message);
        error
    }

    /// 資料庫驅動回報的錯誤
    pub fn pg(error: &pgmote_core::tokio_postgres::Error) -> Self {
        match error.as_db_error() {
            Some(db) => Self::pg_error(Some(db.code().code().to_owned()), db.message().to_owned()),
            None => Self::pg_error(None, error.to_string()),
        }
    }

    /// 未預期的錯誤：細節只寫日誌，回應訊息固定
    pub fn internal(detail: impl std::fmt::Display) -> Self {
        eprintln!("內部錯誤：{detail}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "伺服器發生未預期的錯誤")
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (self.status, Json(*self.body)).into_response()
    }
}

impl From<crate::db::Error> for ApiErr {
    fn from(error: crate::db::Error) -> Self {
        match error {
            crate::db::Error::Unavailable(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "store_unavailable",
                "連不到存放設定的資料庫，請稍後再試；一直沒有恢復時請通知管理員",
            ),
            other => Self::internal(other),
        }
    }
}

/// 收集欄位驗證錯誤
#[derive(Default)]
pub struct Fields(Vec<FieldError>);

impl Fields {
    pub fn add(&mut self, field: &str, message: impl Into<String>) {
        self.0.push(FieldError { field: field.into(), message: message.into() });
    }

    pub fn check(&mut self, ok: bool, field: &str, message: &str) {
        if !ok {
            self.add(field, message);
        }
    }

    pub fn has(&self, field: &str) -> bool {
        self.0.iter().any(|f| f.field == field)
    }

    pub fn finish(self) -> ApiResult<()> {
        if self.0.is_empty() { Ok(()) } else { Err(ApiErr::validation(self.0)) }
    }
}

/// 取出 JSON 內容，失敗時回傳統一的錯誤形狀
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiErr;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                Err(ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "請求內容超過上限"))
            }
            Err(JsonRejection::MissingJsonContentType(_)) => {
                Err(ApiErr::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type", "內容類型必須是 JSON"))
            }
            Err(_) => Err(ApiErr::field("body", "請求內容不是合法的 JSON，或欄位型別不符")),
        }
    }
}
