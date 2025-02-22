use std::sync::Arc;

use new_bot::engine2::Engine2;
use tracing::Level;
use tracing_subscriber::FmtSubscriber;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenv::dotenv().ok();
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO) // Set the logging level (INFO, DEBUG, TRACE, etc.)
        .finish();

    // Set the global default subscriber
    tracing::subscriber::set_global_default(subscriber).expect("Failed to set global subscriber");
    let engine = Engine2::new(100, 100).await.unwrap();
    engine.run().await.unwrap();
    Ok(())
}
