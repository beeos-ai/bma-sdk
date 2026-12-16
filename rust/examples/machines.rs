//! List every machine of the project, page after page.
//!
//! BMA_API_KEY=... cargo run --example machines

use bma_sdk::{Client, types::MachineListParams};
use futures_util::TryStreamExt;

#[tokio::main]
async fn main() -> Result<(), bma_sdk::Error> {
    let client = Client::new()?;
    let params = MachineListParams {
        limit: Some(50),
        ..Default::default()
    };
    let mut machines = Box::pin(client.beta().machines().list(params).into_stream());
    while let Some(machine) = machines.try_next().await? {
        let name = machine.display_name.as_deref().unwrap_or("-");
        println!("{}\t{}\t{:?}", machine.id, name, machine.lifecycle_state);
    }
    Ok(())
}
