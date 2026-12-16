//! Session event streams that resume a dropped connection, and `send_and_stream`.

use std::collections::HashSet;
use std::fmt;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use eventsource_stream::Eventsource;
use futures_util::stream::{self, BoxStream};
use futures_util::{Stream, StreamExt};
use serde::de::DeserializeOwned;

use crate::client::{EVENT_STREAM, Request};
use crate::error::{ApiError, Error, Result};
use crate::resources::SessionsEvents;
use crate::types;

/// Reconnect attempts in a row before a stream gives up.
const MAX_RECONNECTS: u32 = 5;
const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(8);

type Frames = BoxStream<'static, std::result::Result<eventsource_stream::Event, String>>;

/// Opens a session event stream: `.await` it for an [`EventStream`].
#[must_use = "a request does nothing until it is awaited"]
pub struct EventStreamRequest<T> {
    request: Request<()>,
    after: Option<u64>,
    _item: std::marker::PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for EventStreamRequest<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventStreamRequest")
            .field("request", &self.request)
            .field("after", &self.after)
            .finish()
    }
}

impl<T: DeserializeOwned + Send + 'static> EventStreamRequest<T> {
    pub(crate) fn new(request: Request<()>) -> Self {
        EventStreamRequest {
            request: request.accept(EVENT_STREAM),
            after: None,
            _item: std::marker::PhantomData,
        }
    }

    pub(crate) fn query(mut self, query: Vec<(String, String)>) -> Self {
        self.request = self.request.query(query);
        self
    }

    /// Start after this sequence (`Last-Event-ID`): the stream replays every
    /// later event first. Without it the stream starts at the server's default
    /// position (new events only).
    pub fn last_event_id(mut self, sequence: u64) -> Self {
        self.after = Some(sequence);
        self
    }

    /// Adds a header to every connection of this stream.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.request = self.request.header(name, value);
        self
    }

    /// The project scope of this stream.
    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.request = self.request.project(project);
        self
    }

    /// Opens the stream; the same as awaiting it.
    pub async fn send(self) -> Result<EventStream<T>> {
        let first = connect(&self.request, self.after).await?;
        Ok(EventStream {
            inner: resumable(first, self.request, self.after),
        })
    }
}

impl<T: DeserializeOwned + Send + 'static> IntoFuture for EventStreamRequest<T> {
    type Output = Result<EventStream<T>>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<EventStream<T>>> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

/// The events of a session, in order, each once.
///
/// When the connection drops or the server ends the stream, it reconnects
/// with `Last-Event-ID` and carries on: one durable event (one `sequence`)
/// arrives as several frames that share the sequence and the server resumes
/// after a whole sequence, so the stream resumes after the previous sequence
/// and skips the frames it already returned (by event id). It gives up after
/// 5 failed attempts in a row (backoff 0.5 to 8 s), on an API error other
/// than 408, 409, 429 and 5xx, and on an `error` event. Drop it to stop.
pub struct EventStream<T> {
    inner: BoxStream<'static, Result<T>>,
}

impl<T> fmt::Debug for EventStream<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventStream").finish_non_exhaustive()
    }
}

impl<T> Stream for EventStream<T> {
    type Item = Result<T>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

async fn connect(request: &Request<()>, after: Option<u64>) -> Result<Frames> {
    let mut request = request.duplicate();
    if let Some(after) = after {
        request = request.header("Last-Event-ID", after.to_string());
    }
    let response = request.response().await?;
    Ok(response
        .bytes_stream()
        .eventsource()
        .map(|frame| frame.map_err(|err| err.to_string()))
        .boxed())
}

fn retryable(err: &Error) -> bool {
    match err {
        Error::Api(api) => api
            .status
            .is_some_and(|s| matches!(s.as_u16(), 408 | 409 | 429) || s.is_server_error()),
        Error::Timeout(_) | Error::Connection(_) => true,
        _ => false,
    }
}

struct State {
    request: Request<()>,
    frames: Option<Frames>,
    /// Sequence of the last durable frame.
    sequence: u64,
    /// The Last-Event-ID a reconnect sends.
    resume_after: Option<u64>,
    /// Frame ids returned at `sequence`.
    seen: HashSet<String>,
    failures: u32,
    cause: String,
    done: bool,
}

/// What to do with one frame.
enum Frame {
    Yield(serde_json::Value),
    Skip,
    Fail(Error),
}

impl State {
    fn frame(&mut self, event: eventsource_stream::Event) -> Frame {
        if event.event == "error" {
            return Frame::Fail(Error::Api(Box::new(ApiError::from_body(
                event.data.as_bytes(),
            ))));
        }
        if event.data.trim().is_empty() || event.event == "ping" {
            return Frame::Skip;
        }
        let value: serde_json::Value = match serde_json::from_str(&event.data) {
            Ok(value) => value,
            Err(err) => {
                return Frame::Fail(Error::Decode {
                    path: String::new(),
                    message: err.to_string(),
                    body: event.data.chars().take(2048).collect(),
                });
            }
        };
        let id = value
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let seq = value.get("sequence").and_then(|v| v.as_u64()).unwrap_or(0);
        if seq > 0 {
            if seq < self.sequence {
                return Frame::Skip; // replayed after a reconnect
            }
            if seq == self.sequence {
                if self.seen.contains(&id) {
                    return Frame::Skip;
                }
            } else {
                self.sequence = seq;
                self.resume_after = Some(seq - 1);
                self.seen.clear();
            }
            self.seen.insert(id);
        } else if !id.is_empty() {
            // An announcement ahead of its durable copy (such as the
            // session.status_idle of requires_action): a replay of the
            // current sequence must not return it twice.
            if !self.seen.insert(id) {
                return Frame::Skip;
            }
        }
        self.failures = 0;
        Frame::Yield(value)
    }
}

fn resumable<T: DeserializeOwned + Send + 'static>(
    first: Frames,
    request: Request<()>,
    after: Option<u64>,
) -> BoxStream<'static, Result<T>> {
    let state = State {
        request,
        frames: Some(first),
        sequence: 0,
        resume_after: after,
        seen: HashSet::new(),
        failures: 0,
        cause: String::new(),
        done: false,
    };
    stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        loop {
            if let Some(frames) = state.frames.as_mut() {
                match frames.next().await {
                    Some(Ok(event)) => match state.frame(event) {
                        Frame::Skip => continue,
                        Frame::Fail(err) => {
                            state.done = true;
                            return Some((Err(err), state));
                        }
                        Frame::Yield(value) => {
                            let item = serde_path_to_error::deserialize(value.clone())
                                .map_err(|err| Error::decode(err, value.to_string().as_bytes()));
                            return Some((item, state));
                        }
                    },
                    Some(Err(err)) => {
                        state.cause = err;
                        state.frames = None;
                    }
                    None => {
                        state.cause = "the server ended the stream".into();
                        state.frames = None;
                    }
                }
                continue;
            }
            if state.failures >= MAX_RECONNECTS {
                state.done = true;
                let message = format!(
                    "not resumed after {} attempts: {}",
                    state.failures, state.cause
                );
                return Some((Err(Error::Stream(message)), state));
            }
            let backoff = INITIAL_BACKOFF
                .saturating_mul(1 << state.failures)
                .min(MAX_BACKOFF);
            state.failures += 1;
            tokio::time::sleep(backoff).await;
            match connect(&state.request, state.resume_after).await {
                Ok(frames) => state.frames = Some(frames),
                Err(err) if retryable(&err) => state.cause = err.to_string(),
                Err(err) => {
                    state.done = true;
                    return Some((Err(err), state));
                }
            }
        }
    })
    .boxed()
}

/// The result of [`SessionsEvents::send_and_stream`].
#[derive(Debug)]
pub struct SentStream {
    /// The send response.
    pub sent: types::SendSessionEvents,
    /// Starts at the cursor read before the send: its first frames are the sent `user.message` and its turn.
    pub stream: EventStream<types::StreamSessionEvents>,
    /// True when the server gave no `resume_cursor` for a `user.message`: the
    /// stream replays the session from its first event; pick this turn by `input_id`.
    pub replayed: bool,
}

impl SessionsEvents {
    /// Sends events, then opens the resuming stream at the cursor the send
    /// returned (`resume_cursor`: the session's last sequence before the
    /// send), so a frame an executor wrote before the stream opened is not
    /// lost. The usual pattern, a stream opened before the send, needs no
    /// cursor; this one is for a caller that sends first.
    ///
    /// Without a cursor for a `user.message` the stream starts at
    /// `Last-Event-ID: 0` and `replayed` is true. A send with no
    /// `user.message` (an interrupt) streams from the server's default
    /// position. A send error returns no stream; an error opening the stream
    /// is returned too, after the message was accepted.
    pub async fn send_and_stream(
        &self,
        session_id: &str,
        body: types::SessionEventSendParams,
        params: types::SessionEventStreamParams,
    ) -> Result<SentStream> {
        let sent = self.send(session_id, body).await?;
        let (after, replayed) = resume_cursor(&serde_json::to_value(&sent).unwrap_or_default());
        let mut request = self.stream(session_id, params);
        if let Some(after) = after {
            request = request.last_event_id(after);
        }
        let stream = request.await?;
        Ok(SentStream {
            sent,
            stream,
            replayed,
        })
    }
}

/// The smallest `resume_cursor` of the response's `user.message` events; 0
/// and replayed when one has none; none without a `user.message`.
fn resume_cursor(sent: &serde_json::Value) -> (Option<u64>, bool) {
    let mut after: Option<u64> = None;
    let events = sent
        .get("data")
        .and_then(|d| d.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    for event in events {
        if event.get("type").and_then(|t| t.as_str()) != Some("user.message") {
            continue;
        }
        match event.get("resume_cursor").and_then(|c| c.as_u64()) {
            Some(cursor) => after = Some(after.map_or(cursor, |a| a.min(cursor))),
            None => return (Some(0), true),
        }
    }
    (after, false)
}

#[cfg(test)]
mod tests {
    use super::resume_cursor;
    use serde_json::json;

    #[test]
    fn resume_cursor_is_the_smallest_user_message_cursor() {
        let sent = json!({"data": [
            {"type": "user.message", "resume_cursor": 7},
            {"type": "user.message", "resume_cursor": 5},
            {"type": "user.interrupt"}
        ]});
        assert_eq!(resume_cursor(&sent), (Some(5), false));
    }

    #[test]
    fn a_user_message_without_cursor_replays_from_zero() {
        let sent = json!({"data": [{"type": "user.message"}]});
        assert_eq!(resume_cursor(&sent), (Some(0), true));
    }

    #[test]
    fn no_user_message_streams_from_the_default_position() {
        let sent = json!({"data": [{"type": "user.interrupt"}]});
        assert_eq!(resume_cursor(&sent), (None, false));
    }
}
