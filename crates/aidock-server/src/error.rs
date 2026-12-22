//! 统一的错误返回：`{"error": "<固定代码>", "message": "<给人看的中文说明>"}`。

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::json;

#[derive(Debug)]
pub enum AppError {
    Api {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
    /// 内部错误：详情只写日志，不返回给调用方。
    Internal(anyhow::Error),
}

pub type Result<T, E = AppError> = std::result::Result<T, E>;

impl AppError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> AppError {
        AppError::Api {
            status,
            code,
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> AppError {
        AppError::new(StatusCode::BAD_REQUEST, "invalid", message)
    }
    pub fn not_found() -> AppError {
        AppError::new(StatusCode::NOT_FOUND, "not_found", "内容不存在或已被删除")
    }
    pub fn rate_limited() -> AppError {
        AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "请求太频繁，请稍后再试",
        )
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(e)
    }
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        match e.as_database_error() {
            Some(d) if d.is_unique_violation() => {
                AppError::new(StatusCode::CONFLICT, "conflict", "已存在相同的内容")
            }
            // 外键只用于引用图片
            Some(d) if d.is_foreign_key_violation() => AppError::invalid("图片不存在，请重新上传"),
            _ => AppError::Internal(e.into()),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            AppError::Api {
                status,
                code,
                message,
            } => (status, code, message),
            AppError::Internal(e) => {
                tracing::error!("内部错误：{e:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "服务器出错了，请稍后再试".into(),
                )
            }
        };
        (status, Json(json!({ "error": code, "message": message }))).into_response()
    }
}

/// 与 [`axum::Json`] 相同，只是解析失败时也返回统一的错误格式。
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(ApiJson(v)),
            Err(e) => {
                let status = match &e {
                    // 字段不对（422）和 JSON 语法错误（400）对调用方没有区别
                    JsonRejection::JsonDataError(_) => StatusCode::BAD_REQUEST,
                    e => e.status(),
                };
                Err(AppError::new(status, "invalid", e.body_text()))
            }
        }
    }
}
