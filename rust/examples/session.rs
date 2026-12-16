//! Start a session, send a message and print the agent's reply.
//!
//! BMA_API_KEY=... BMA_AGENT_ID=agent_... BMA_ENVIRONMENT_ID=env_... cargo run --example session

use bma_sdk::Client;
use bma_sdk::types::{
    AgentMessageEventContentItem, EventParams, SessionCreateParams, SessionCreateParamsAgent,
    SessionEventSendParams, StreamSessionEvents, TextBlock, UserMessageEventParams,
    UserMessageEventParamsContentItem,
};
use futures_util::StreamExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::new()?;
    let session = client
        .beta()
        .sessions()
        .create(SessionCreateParams {
            agent: SessionCreateParamsAgent::String(std::env::var("BMA_AGENT_ID")?),
            environment_id: std::env::var("BMA_ENVIRONMENT_ID")?,
            budget: None,
            executor_config: None,
            harness: None,
            initial_events: None,
            metadata: None,
            model_override: None,
            placement: None,
            resources: None,
            title: None,
            vault_ids: None,
        })
        .await?;
    println!("session {}", session.id);

    let message = UserMessageEventParams {
        content: vec![UserMessageEventParamsContentItem::TextBlock(TextBlock {
            text: "Say hello in one sentence.".into(),
            ..Default::default()
        })],
        ..Default::default()
    };
    let body = SessionEventSendParams {
        events: vec![EventParams::UserMessageEventParams(message)],
    };
    // Sends, then streams from the cursor read before the send: no frame of this turn is missed.
    let mut sent = client
        .beta()
        .sessions()
        .events()
        .send_and_stream(&session.id, body, Default::default())
        .await?;
    while let Some(event) = sent.stream.next().await {
        match event? {
            StreamSessionEvents::AgentMessageEvent(reply) => {
                for block in reply.content {
                    if let AgentMessageEventContentItem::TextBlock(text) = block {
                        println!("{}", text.text);
                    }
                }
            }
            StreamSessionEvents::SessionStatusIdleEvent(_) => break,
            _ => {}
        }
    }

    client.beta().sessions().archive(&session.id).await?;
    Ok(())
}
