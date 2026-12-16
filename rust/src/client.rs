//! The client, requests and their execution: authentication, the project
//! scope, timeouts, retries, idempotency keys and pagination.

use std::collections::VecDeque;
use std::fmt;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use futures_util::stream;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::error::{ApiError, Error, Result};

/// The hosted BMA origin; the paths carry `/v1`.
pub const DEFAULT_BASE_URL: &str = "https://api.beeos.ai";
/// Retries after the first attempt (408, 409, 429, 5xx and connection errors).
pub const DEFAULT_MAX_RETRIES: u32 = 2;
/// Timeout of one request attempt. Event streams have none.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
/// This crate's version, sent in `X-BMA-SDK` and `User-Agent`.
pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");

const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(8);

/// The BMA client. Cloning is cheap: clones share the connection pool.
///
/// It reads `BMA_API_KEY`, `BMA_BASE_URL` and `BMA_PROJECT_ID`, never the
/// `ANTHROPIC_*` variables, so no other provider's key is sent to BMA.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

#[derive(Clone)]
struct Inner {
    http: reqwest::Client,
    base_url: Url,
    api_key: HeaderValue,
    project: Option<String>,
    max_retries: u32,
    timeout: Duration,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.inner.base_url.as_str())
            .field("project", &self.inner.project)
            .field("max_retries", &self.inner.max_retries)
            .field("timeout", &self.inner.timeout)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client configured from `BMA_API_KEY`, `BMA_BASE_URL` and `BMA_PROJECT_ID`.
    pub fn new() -> Result<Self> {
        ClientBuilder::default().build()
    }

    /// A builder starting from the same environment variables.
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }

    /// A copy that sends another project scope (`bma-workspace-id`).
    pub fn with_project(&self, project: impl Into<String>) -> Self {
        let mut inner = (*self.inner).clone();
        inner.project = Some(project.into());
        Client {
            inner: Arc::new(inner),
        }
    }

    /// The origin requests go to.
    pub fn base_url(&self) -> &str {
        self.inner.base_url.as_str()
    }

    fn url(&self, segments: &[String], query: &[(String, String)]) -> Result<Url> {
        let mut url = self.inner.base_url.clone();
        url.path_segments_mut()
            .map_err(|()| {
                Error::InvalidRequest(format!(
                    "base URL {} cannot have a path",
                    self.inner.base_url
                ))
            })?
            .pop_if_empty()
            .extend(segments);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// Sends one request with the retry policy and returns the successful response.
    async fn execute(&self, parts: Parts) -> Result<reqwest::Response> {
        let url = self.url(&parts.path, &parts.query)?;
        let Parts {
            method,
            body,
            options,
            accept,
            ..
        } = parts;
        let idempotency_key = options.idempotency_key.clone().or_else(|| {
            options
                .auto_idempotency
                .then(|| uuid::Uuid::new_v4().to_string())
        });
        let mut body = body;
        let max_retries = match body {
            // A multipart form is consumed by the first attempt.
            Body::Multipart(_) => 0,
            _ => options.max_retries.unwrap_or(self.inner.max_retries),
        };
        let timeout = options.timeout.unwrap_or(self.inner.timeout);
        let mut attempt = 0;
        loop {
            let mut request = self
                .inner
                .http
                .request(method.clone(), url.clone())
                .header("x-api-key", self.inner.api_key.clone())
                .header("X-BMA-SDK", format!("bma-sdk-rust/{SDK_VERSION}"))
                .header(
                    reqwest::header::USER_AGENT,
                    format!("bma-sdk-rust/{SDK_VERSION}"),
                )
                .header(reqwest::header::ACCEPT, accept);
            if let Some(project) = options.project.as_ref().or(self.inner.project.as_ref()) {
                request = request.header("bma-workspace-id", project);
            }
            if let Some(key) = &idempotency_key {
                request = request.header("Idempotency-Key", key);
            }
            for (name, value) in &options.headers {
                request = request.header(name.as_str(), value.as_str());
            }
            if accept != EVENT_STREAM {
                request = request.timeout(timeout);
            }
            request = match &mut body {
                Body::None => request,
                Body::Json(Ok(bytes)) => request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(bytes.clone()),
                Body::Json(Err(message)) => return Err(Error::InvalidRequest(message.clone())),
                Body::Multipart(form) => match form.take() {
                    Some(form) => request.multipart(form),
                    None => {
                        return Err(Error::InvalidRequest(
                            "the multipart body was already sent".into(),
                        ));
                    }
                },
            };
            let retries_left = attempt < max_retries;
            match request.send().await {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let status = response.status();
                    let headers = response.headers().clone();
                    if retries_left && should_retry(status, &headers) {
                        tokio::time::sleep(retry_delay(attempt, &headers)).await;
                        attempt += 1;
                        continue;
                    }
                    let body = response.bytes().await.unwrap_or_default();
                    return Err(Error::Api(Box::new(ApiError::from_response(
                        status, &headers, &body,
                    ))));
                }
                Err(err) if err.is_builder() => return Err(Error::InvalidRequest(err.to_string())),
                Err(err) => {
                    if retries_left && (err.is_timeout() || err.is_connect() || err.is_request()) {
                        tokio::time::sleep(retry_delay(attempt, &HeaderMap::new())).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(if err.is_timeout() {
                        Error::Timeout(err)
                    } else {
                        Error::Connection(err)
                    });
                }
            }
        }
    }
}

const JSON: &str = "application/json";
pub(crate) const EVENT_STREAM: &str = "text/event-stream";

/// Retry 408, 409, 429 and 5xx unless the server says otherwise (`x-should-retry`).
fn should_retry(status: StatusCode, headers: &HeaderMap) -> bool {
    match headers.get("x-should-retry").and_then(|v| v.to_str().ok()) {
        Some("true") => return true,
        Some("false") => return false,
        _ => {}
    }
    matches!(status.as_u16(), 408 | 409 | 429) || status.is_server_error()
}

/// The server's `retry-after-ms` / `retry-after` (up to 60 s), else exponential
/// backoff from 0.5 s to 8 s with up to 25 % jitter.
fn retry_delay(attempt: u32, headers: &HeaderMap) -> Duration {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
    };
    let server = header("retry-after-ms")
        .map(|ms| ms / 1000.0)
        .or_else(|| header("retry-after"))
        .filter(|seconds| *seconds > 0.0 && *seconds <= 60.0);
    if let Some(seconds) = server {
        return Duration::from_secs_f64(seconds);
    }
    let backoff = INITIAL_BACKOFF
        .saturating_mul(1 << attempt.min(16))
        .min(MAX_BACKOFF);
    backoff.mul_f64(1.0 - 0.25 * fastrand::f64())
}

/// Builds a [`Client`]. Unset options come from the environment.
#[derive(Default)]
pub struct ClientBuilder {
    api_key: Option<String>,
    base_url: Option<String>,
    project: Option<String>,
    max_retries: Option<u32>,
    timeout: Option<Duration>,
    http: Option<reqwest::Client>,
    headers: HeaderMap,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("base_url", &self.base_url)
            .field("project", &self.project)
            .finish_non_exhaustive()
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl ClientBuilder {
    /// The BMA API key; default `BMA_API_KEY`.
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// The deployment origin, e.g. `http://127.0.0.1:58080`; default `BMA_BASE_URL`, else [`DEFAULT_BASE_URL`].
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// The project scope (`bma-workspace-id`); default `BMA_PROJECT_ID`.
    /// Needed when the key can see more than one project.
    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.project = Some(project.into());
        self
    }

    /// Retries after the first attempt; default [`DEFAULT_MAX_RETRIES`].
    pub fn max_retries(mut self, retries: u32) -> Self {
        self.max_retries = Some(retries);
        self
    }

    /// Timeout of one request attempt; default [`DEFAULT_TIMEOUT`].
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// The HTTP client to send with (proxies, TLS roots, connection pool).
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }

    /// A header sent on every request.
    pub fn default_header(mut self, name: &'static str, value: &str) -> Result<Self> {
        let value =
            HeaderValue::from_str(value).map_err(|err| Error::InvalidRequest(err.to_string()))?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// The client; fails without an API key or with an invalid base URL.
    pub fn build(self) -> Result<Client> {
        let api_key = self.api_key.or_else(|| env("BMA_API_KEY")).ok_or_else(|| {
            Error::Config("set the API key (ClientBuilder::api_key or BMA_API_KEY)".into())
        })?;
        let mut api_key = HeaderValue::from_str(&api_key)
            .map_err(|_| Error::Config("the API key is not a valid header value".into()))?;
        api_key.set_sensitive(true);
        let base = self
            .base_url
            .or_else(|| env("BMA_BASE_URL"))
            .unwrap_or_else(|| DEFAULT_BASE_URL.into());
        let base_url =
            Url::parse(&base).map_err(|err| Error::Config(format!("base URL {base}: {err}")))?;
        if base_url.cannot_be_a_base() {
            return Err(Error::Config(format!(
                "base URL {base} is not an http(s) origin"
            )));
        }
        let http = match self.http {
            Some(http) => http,
            None => reqwest::Client::builder()
                .default_headers(self.headers)
                .build()
                .map_err(|err| Error::Config(err.to_string()))?,
        };
        Ok(Client {
            inner: Arc::new(Inner {
                http,
                base_url,
                api_key,
                project: self.project.or_else(|| env("BMA_PROJECT_ID")),
                max_retries: self.max_retries.unwrap_or(DEFAULT_MAX_RETRIES),
                timeout: self.timeout.unwrap_or(DEFAULT_TIMEOUT),
            }),
        })
    }
}

pub(crate) enum Body {
    None,
    Json(std::result::Result<Bytes, String>),
    Multipart(Option<reqwest::multipart::Form>),
}

#[derive(Default, Clone)]
pub(crate) struct Options {
    headers: Vec<(String, String)>,
    idempotency_key: Option<String>,
    auto_idempotency: bool,
    timeout: Option<Duration>,
    max_retries: Option<u32>,
    project: Option<String>,
}

pub(crate) struct Parts {
    method: Method,
    path: Vec<String>,
    query: Vec<(String, String)>,
    body: Body,
    options: Options,
    accept: &'static str,
}

/// One API call. Set per-request options with its methods, then `.await` it
/// (or call [`Request::send`]).
#[must_use = "a request does nothing until it is awaited"]
pub struct Request<T> {
    client: Client,
    parts: Parts,
    decode: fn(Bytes) -> Result<T>,
}

impl<T> fmt::Debug for Request<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.parts.method)
            .field("path", &self.parts.path)
            .field("query", &self.parts.query)
            .finish_non_exhaustive()
    }
}

fn decode_json<T: DeserializeOwned>(bytes: Bytes) -> Result<T> {
    let mut deserializer = serde_json::Deserializer::from_slice(&bytes);
    serde_path_to_error::deserialize(&mut deserializer).map_err(|err| Error::decode(err, &bytes))
}

impl<T> Request<T> {
    fn new(
        client: &Client,
        method: Method,
        path: Vec<String>,
        accept: &'static str,
        decode: fn(Bytes) -> Result<T>,
    ) -> Self {
        Request {
            client: client.clone(),
            parts: Parts {
                method,
                path,
                query: Vec::new(),
                body: Body::None,
                options: Options::default(),
                accept,
            },
            decode,
        }
    }

    /// Adds a header to this request.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.parts.options.headers.push((name.into(), value.into()));
        self
    }

    /// The `Idempotency-Key` of a create: the server replays the first result
    /// for the same key. Creates that declare the header get a random key per
    /// call without this; retries resend the same key.
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.parts.options.idempotency_key = Some(key.into());
        self
    }

    /// Timeout of each attempt of this request.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.parts.options.timeout = Some(timeout);
        self
    }

    /// Retries of this request after the first attempt.
    pub fn max_retries(mut self, retries: u32) -> Self {
        self.parts.options.max_retries = Some(retries);
        self
    }

    /// The project scope (`bma-workspace-id`) of this request.
    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.parts.options.project = Some(project.into());
        self
    }

    pub(crate) fn body<B: Serialize>(mut self, body: &B) -> Self {
        self.parts.body = Body::Json(
            serde_json::to_vec(body)
                .map(Bytes::from)
                .map_err(|err| err.to_string()),
        );
        self
    }

    pub(crate) fn multipart(mut self, form: reqwest::multipart::Form) -> Self {
        self.parts.body = Body::Multipart(Some(form));
        self
    }

    pub(crate) fn query(mut self, query: Vec<(String, String)>) -> Self {
        self.parts.query = query;
        self
    }

    pub(crate) fn idempotent(mut self) -> Self {
        self.parts.options.auto_idempotency = true;
        self
    }

    pub(crate) fn accept(mut self, accept: &'static str) -> Self {
        self.parts.accept = accept;
        self
    }

    /// The same request without a body (lists and streams have none).
    pub(crate) fn duplicate(&self) -> Self {
        let body = match &self.parts.body {
            Body::Json(json) => Body::Json(json.clone()),
            _ => Body::None,
        };
        Request {
            client: self.client.clone(),
            parts: Parts {
                method: self.parts.method.clone(),
                path: self.parts.path.clone(),
                query: self.parts.query.clone(),
                body,
                options: self.parts.options.clone(),
                accept: self.parts.accept,
            },
            decode: self.decode,
        }
    }

    pub(crate) fn set_query(&mut self, name: &str, value: Option<String>) {
        self.parts.query.retain(|(n, _)| n != name);
        if let Some(value) = value {
            self.parts.query.push((name.to_string(), value));
        }
    }

    /// The successful response, undecoded.
    pub(crate) async fn response(self) -> Result<reqwest::Response> {
        self.client.execute(self.parts).await
    }

    /// Sends the request; the same as awaiting it.
    pub async fn send(self) -> Result<T> {
        let decode = self.decode;
        let response = self.client.execute(self.parts).await?;
        let bytes = response.bytes().await.map_err(Error::Connection)?;
        decode(bytes)
    }
}

impl<T: DeserializeOwned> Request<T> {
    pub(crate) fn json(client: &Client, method: Method, path: Vec<String>) -> Self {
        Request::new(client, method, path, JSON, decode_json::<T>)
    }
}

impl Request<()> {
    pub(crate) fn empty(client: &Client, method: Method, path: Vec<String>) -> Self {
        Request::new(client, method, path, JSON, |_| Ok(()))
    }
}

impl Request<Bytes> {
    pub(crate) fn bytes(client: &Client, method: Method, path: Vec<String>) -> Self {
        Request::new(client, method, path, "application/octet-stream", Ok)
    }
}

impl<T: Send + 'static> IntoFuture for Request<T> {
    type Output = Result<T>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

/// One page of a list: `data` and the `next_page` cursor (absent on the last page).
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Page<T> {
    /// The items of this page.
    pub data: Vec<T>,
    /// The cursor of the next page; pass it as the `page` parameter.
    #[serde(default)]
    pub next_page: Option<String>,
}

/// A list call: `.await` it for one [`Page`], or call [`List::into_stream`]
/// for every item of every page.
#[must_use = "a request does nothing until it is awaited"]
#[derive(Debug)]
pub struct List<T> {
    request: Request<Page<T>>,
    _item: PhantomData<fn() -> T>,
}

impl<T: DeserializeOwned + Send + 'static> List<T> {
    pub(crate) fn new(request: Request<Page<T>>) -> Self {
        List {
            request,
            _item: PhantomData,
        }
    }

    pub(crate) fn query(mut self, query: Vec<(String, String)>) -> Self {
        self.request = self.request.query(query);
        self
    }

    /// Adds a header to every page request.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.request = self.request.header(name, value);
        self
    }

    /// Timeout of each page request attempt.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.request = self.request.timeout(timeout);
        self
    }

    /// Retries of each page request.
    pub fn max_retries(mut self, retries: u32) -> Self {
        self.request = self.request.max_retries(retries);
        self
    }

    /// The project scope of every page request.
    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.request = self.request.project(project);
        self
    }

    /// Every item of this page and the pages after it, fetched as the stream is read.
    pub fn into_stream(self) -> impl Stream<Item = Result<T>> + Send + 'static {
        struct State<T> {
            next: Option<Request<Page<T>>>,
            items: VecDeque<T>,
        }
        let state = State {
            next: Some(self.request),
            items: VecDeque::new(),
        };
        stream::unfold(state, |mut state| async move {
            loop {
                if let Some(item) = state.items.pop_front() {
                    return Some((Ok(item), state));
                }
                let request = state.next.take()?;
                let mut following = request.duplicate();
                match request.send().await {
                    Ok(page) => {
                        state.items.extend(page.data);
                        if let Some(cursor) = page.next_page.filter(|c| !c.is_empty()) {
                            following.set_query("page", Some(cursor));
                            state.next = Some(following);
                        }
                    }
                    Err(err) => return Some((Err(err), state)),
                }
            }
        })
    }
}

impl<T: DeserializeOwned + Send + 'static> IntoFuture for List<T> {
    type Output = Result<Page<T>>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<Page<T>>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.request.send())
    }
}
