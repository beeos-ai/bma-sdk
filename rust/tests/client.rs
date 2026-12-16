//! The HTTP behavior of the client against a local mock server.

use std::time::Duration;

use bma_sdk::{Client, Error, types};
use futures_util::StreamExt;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn example(operation: &str) -> Value {
    let examples: Value = serde_json::from_str(include_str!("fixtures/examples.json")).unwrap();
    examples[operation].clone()
}

fn client(server: &MockServer) -> Client {
    Client::builder()
        .api_key("test-key")
        .base_url(server.uri())
        .project("proj_1")
        .build()
        .unwrap()
}

#[tokio::test]
async fn sends_the_key_project_and_sdk_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1"))
        .and(header("x-api-key", "test-key"))
        .and(header("bma-workspace-id", "proj_1"))
        .and(header(
            "x-bma-sdk",
            format!("bma-sdk-rust/{}", bma_sdk::SDK_VERSION).as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("sessions.create")))
        .expect(1)
        .mount(&server)
        .await;
    let session = client(&server)
        .beta()
        .sessions()
        .retrieve("ses_1")
        .await
        .unwrap();
    assert_eq!(session.id, example("sessions.create")["id"]);
}

#[tokio::test]
async fn a_request_overrides_the_project() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1"))
        .and(header("bma-workspace-id", "proj_2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("sessions.create")))
        .expect(1)
        .mount(&server)
        .await;
    client(&server)
        .beta()
        .sessions()
        .retrieve("ses_1")
        .project("proj_2")
        .await
        .unwrap();
}

#[tokio::test]
async fn path_parameters_are_escaped() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/a%2Fb"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("sessions.create")))
        .expect(1)
        .mount(&server)
        .await;
    client(&server)
        .beta()
        .sessions()
        .retrieve("a/b")
        .await
        .unwrap();
}

#[tokio::test]
async fn retries_a_503_and_resends_the_same_idempotency_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/sessions/ses_1/fork"))
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after-ms", "10"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/sessions/ses_1/fork"))
        .and(header_exists("idempotency-key"))
        .and(body_json(json!({"title": "copy"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("sessions.create")))
        .with_priority(2)
        .mount(&server)
        .await;
    let body = types::ForkSessionRequest {
        title: Some("copy".into()),
        ..Default::default()
    };
    client(&server)
        .beta()
        .sessions()
        .forks()
        .create("ses_1", body)
        .await
        .unwrap();
    let keys: Vec<String> = received(&server)
        .await
        .iter()
        .map(|r| {
            r.headers
                .get("idempotency-key")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], keys[1]);
}

#[tokio::test]
async fn an_explicit_idempotency_key_is_sent() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/sessions/ses_1/fork"))
        .and(header("idempotency-key", "k-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("sessions.create")))
        .expect(1)
        .mount(&server)
        .await;
    client(&server)
        .beta()
        .sessions()
        .forks()
        .create("ses_1", Default::default())
        .idempotency_key("k-1")
        .await
        .unwrap();
}

#[tokio::test]
async fn an_api_error_carries_status_and_code() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1"))
        .respond_with(
            ResponseTemplate::new(404)
                .insert_header("request-id", "req_1")
                .set_body_json(json!({
                    "type": "error",
                    "error": {"type": "not_found_error", "message": "no such session", "code": "session_not_found"}
                })),
        )
        .expect(1) // 404 is not retried
        .mount(&server)
        .await;
    let err = client(&server)
        .beta()
        .sessions()
        .retrieve("ses_1")
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("session_not_found"));
    assert_eq!(err.status().map(|s| s.as_u16()), Some(404));
    let Error::Api(api) = err else {
        panic!("not an API error")
    };
    assert_eq!(api.error_type.as_deref(), Some("not_found_error"));
    assert_eq!(api.request_id.as_deref(), Some("req_1"));
}

#[tokio::test]
async fn gives_up_after_max_retries() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1"))
        .respond_with(ResponseTemplate::new(500).insert_header("retry-after-ms", "1"))
        .expect(2)
        .mount(&server)
        .await;
    let err = client(&server)
        .beta()
        .sessions()
        .retrieve("ses_1")
        .max_retries(1)
        .await
        .unwrap_err();
    assert_eq!(err.status().map(|s| s.as_u16()), Some(500));
}

#[tokio::test]
async fn a_timeout_is_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let err = client(&server)
        .beta()
        .sessions()
        .retrieve("ses_1")
        .timeout(Duration::from_millis(50))
        .max_retries(0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
}

#[tokio::test]
async fn into_stream_follows_next_page() {
    let server = MockServer::start().await;
    let session = example("sessions.create");
    let mut second = session.clone();
    second["id"] = json!("ses_second");
    Mock::given(method("GET"))
        .and(path("/v1/sessions"))
        .and(query_param("page", "cursor-2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": [second], "next_page": null})),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/sessions"))
        .and(query_param("limit", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [session], "next_page": "cursor-2"})),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    let params = types::SessionListParams {
        limit: Some(1.0),
        ..Default::default()
    };
    let ids: Vec<String> = client(&server)
        .beta()
        .sessions()
        .list(params)
        .into_stream()
        .map(|s| s.unwrap().id)
        .collect()
        .await;
    assert_eq!(
        ids,
        vec![
            example("sessions.create")["id"]
                .as_str()
                .unwrap()
                .to_string(),
            "ses_second".into()
        ]
    );
}

fn frame(id: &str, sequence: u64, text: &str) -> String {
    let event = json!({
        "id": id,
        "type": "agent.message",
        "content": [{"type": "text", "text": text}],
        "processed_at": "2026-12-01T00:00:00Z",
        "sequence": sequence,
    });
    format!("event: agent.message\ndata: {event}\n\n")
}

#[tokio::test]
async fn the_event_stream_resumes_after_the_previous_sequence() {
    let server = MockServer::start().await;
    // The second connection resumes after sequence 0 and replays sequence 1.
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1/events/stream"))
        .and(header("last-event-id", "0"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    frame("a", 1, "one") + &frame("b", 1, "two") + &frame("c", 2, "three"),
                ),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    // The first connection ends after the first frame of sequence 1.
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1/events/stream"))
        .and(header("accept", "text/event-stream"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(frame("a", 1, "one")),
        )
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&server)
        .await;
    let stream = client(&server)
        .beta()
        .sessions()
        .events()
        .stream("ses_1", Default::default())
        .await
        .unwrap();
    let ids: Vec<String> = stream
        .take(3)
        .map(|event| match event.unwrap() {
            types::StreamSessionEvents::AgentMessageEvent(message) => message.id,
            other => panic!("unexpected event {other:?}"),
        })
        .collect()
        .await;
    assert_eq!(ids, ["a", "b", "c"]);
}

#[tokio::test]
async fn an_error_event_ends_the_stream() {
    let server = MockServer::start().await;
    let error = json!({"type": "error", "error": {"type": "api_error", "message": "boom", "code": "stream_failed"}});
    Mock::given(method("GET"))
        .and(path("/v1/sessions/ses_1/events/stream"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!("event: error\ndata: {error}\n\n")),
        )
        .mount(&server)
        .await;
    let mut stream = client(&server)
        .beta()
        .sessions()
        .events()
        .stream("ses_1", Default::default())
        .await
        .unwrap();
    let err = stream.next().await.unwrap().unwrap_err();
    assert_eq!(err.code(), Some("stream_failed"));
    assert!(stream.next().await.is_none());
}

async fn received(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap_or_default()
}
