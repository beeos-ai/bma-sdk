//! Live tests against a staging deployment: BMA_INTEGRATION=1 with BMA_API_KEY,
//! BMA_BASE_URL, BMA_PROJECT_ID, BMA_AGENT_ID and BMA_ENVIRONMENT_ID. They
//! create a session and archive it, and refuse to run against api.beeos.ai.

use std::time::Duration;

use bma_sdk::Client;
use bma_sdk::types::{
    AgentMessageEventContentItem, EventParams, MachineListParams, SessionCreateParams,
    SessionCreateParamsAgent, SessionEventSendParams, StreamSessionEvents, TextBlock,
    UserMessageEventParams, UserMessageEventParamsContentItem,
};
use futures_util::StreamExt;

fn staging() -> Option<(Client, String, String)> {
    if std::env::var("BMA_INTEGRATION").as_deref() != Ok("1") {
        eprintln!("skipped: set BMA_INTEGRATION=1");
        return None;
    }
    let client = Client::new().expect("BMA_API_KEY");
    assert!(
        !client.base_url().contains("api.beeos.ai"),
        "refusing to run against production"
    );
    let agent = std::env::var("BMA_AGENT_ID").expect("BMA_AGENT_ID");
    let environment = std::env::var("BMA_ENVIRONMENT_ID").expect("BMA_ENVIRONMENT_ID");
    Some((client, agent, environment))
}

#[tokio::test]
async fn a_turn_streams_its_reply() {
    let Some((client, agent, environment_id)) = staging() else {
        return;
    };
    let session = client
        .beta()
        .sessions()
        .create(SessionCreateParams {
            agent: SessionCreateParamsAgent::String(agent),
            environment_id,
            budget: None,
            executor_config: None,
            harness: None,
            initial_events: None,
            metadata: None,
            model_override: None,
            placement: None,
            resources: None,
            title: Some(Some("bma-sdk-rust staging test".into())),
            vault_ids: None,
        })
        .await
        .unwrap();
    let text = TextBlock {
        text: "Reply with the single word pong.".into(),
        ..Default::default()
    };
    let message = UserMessageEventParams {
        content: vec![UserMessageEventParamsContentItem::TextBlock(text)],
        ..Default::default()
    };
    let body = SessionEventSendParams {
        events: vec![EventParams::UserMessageEventParams(message)],
    };
    let mut sent = client
        .beta()
        .sessions()
        .events()
        .send_and_stream(&session.id, body, Default::default())
        .await
        .unwrap();
    assert!(!sent.replayed);
    let mut reply = String::new();
    let turn = async {
        while let Some(event) = sent.stream.next().await {
            match event.unwrap() {
                StreamSessionEvents::AgentMessageEvent(message) => {
                    assert!(message.sequence.is_some(), "events carry their sequence");
                    for block in message.content {
                        if let AgentMessageEventContentItem::TextBlock(text) = block {
                            reply.push_str(&text.text);
                        }
                    }
                }
                StreamSessionEvents::SessionStatusIdleEvent(_) if !reply.is_empty() => break,
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(300), turn)
        .await
        .expect("the turn ended within 5 minutes");
    println!("reply: {reply}");
    assert!(reply.to_lowercase().contains("pong"), "{reply}");
    client.beta().sessions().archive(&session.id).await.unwrap();
}

#[tokio::test]
async fn lists_machines() {
    let Some((client, _, _)) = staging() else {
        return;
    };
    let page = client
        .beta()
        .machines()
        .list(MachineListParams {
            limit: Some(5),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(page.data.len() <= 5);
}
