//! Errors.

use std::fmt;

use reqwest::StatusCode;
use reqwest::header::HeaderMap;

/// The result of every call.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The API answered with an error (after any retries), or an event stream
    /// sent an `error` event. [`Error::code`] is BMA's reason.
    #[error(transparent)]
    Api(Box<ApiError>),
    /// An attempt timed out (after any retries).
    #[error("request timed out")]
    Timeout(#[source] reqwest::Error),
    /// The request could not be sent or the response not read (after any retries).
    #[error("connection error")]
    Connection(#[source] reqwest::Error),
    /// A successful response did not match the contract's type.
    #[error("unexpected response body at `{path}`: {message}")]
    Decode {
        /// Where in the body decoding failed, e.g. `data[3].status`.
        path: String,
        /// The decoder's message.
        message: String,
        /// The start of the body (up to 2 KiB).
        body: String,
    },
    /// The request could not be built.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The client is not configured (no API key, a bad base URL).
    #[error("client configuration: {0}")]
    Config(String),
    /// An event stream could not be resumed.
    #[error("event stream: {0}")]
    Stream(String),
}

impl Error {
    /// BMA's reason for an API error (`error.code`, e.g. `idempotency_key_reused`).
    /// Branch on it rather than on the message.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Api(api) => api.code.as_deref(),
            _ => None,
        }
    }

    /// The HTTP status of an API error.
    pub fn status(&self) -> Option<StatusCode> {
        match self {
            Error::Api(api) => api.status,
            _ => None,
        }
    }

    pub(crate) fn decode(err: serde_path_to_error::Error<serde_json::Error>, body: &[u8]) -> Self {
        let end = body.len().min(2048);
        Error::Decode {
            path: err.path().to_string(),
            message: err.inner().to_string(),
            body: String::from_utf8_lossy(&body[..end]).into_owned(),
        }
    }
}

/// An error answer of the API: `{"type": "error", "error": {"type", "message", "code"}, "request_id"}`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ApiError {
    /// The HTTP status; `None` for an `error` event of an event stream.
    pub status: Option<StatusCode>,
    /// `error.type`, e.g. `not_found_error`.
    pub error_type: Option<String>,
    /// `error.code`: BMA's reason, e.g. `idempotency_key_in_use`.
    pub code: Option<String>,
    /// `error.message`, or the body when it is not the error envelope.
    pub message: String,
    /// The `request-id` header, or `request_id` of the body.
    pub request_id: Option<String>,
    /// The parsed body, when it is JSON.
    pub body: Option<serde_json::Value>,
}

impl ApiError {
    pub(crate) fn from_response(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Self {
        let mut error = ApiError::from_body(body);
        error.status = Some(status);
        if let Some(id) = headers.get("request-id").and_then(|v| v.to_str().ok()) {
            error.request_id = Some(id.to_string());
        }
        error
    }

    pub(crate) fn from_body(body: &[u8]) -> Self {
        let json: Option<serde_json::Value> = serde_json::from_slice(body).ok();
        let field = |name: &str| {
            json.as_ref()
                .and_then(|j| j.get("error"))
                .and_then(|e| e.get(name))
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let message =
            field("message").unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
        ApiError {
            status: None,
            error_type: field("type"),
            code: field("code"),
            message,
            request_id: json
                .as_ref()
                .and_then(|j| j.get("request_id"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            body: json,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(status) = self.status {
            write!(f, "{} ", status.as_u16())?;
        }
        if let Some(kind) = &self.error_type {
            write!(f, "{kind}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(code) = &self.code {
            write!(f, " ({code})")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}
