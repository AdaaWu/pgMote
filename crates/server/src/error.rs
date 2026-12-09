//! API 的錯誤型別與 JSON 取值

use axum::{
    Json,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use pgmote_shared::{ApiError, FieldError};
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

    pub fn validation(fields: Vec<FieldError>) -> Self {
        let mut error = Self::new(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed", "欄位內容不正確");
        error.body.fields = fields;
        error
    }

    pub fn field(field: &str, message: impl Into<String>) -> Self {
        Self::validation(vec![FieldError { field: field.into(), message: message.into() }])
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

impl From<rusqlite::Error> for ApiErr {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(error)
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
