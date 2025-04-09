use std::{env, str::FromStr};

use new_bot::engine::Engine2;

use tracing::Level;
use tracing_subscriber::FmtSubscriber;
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenv::dotenv().ok();
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .finish();

    tracing::subscriber::set_global_default(subscriber).expect("Failed to set global subscriber");

    let engine = Engine2::new(
        100,
        100,
        new_bot::engine::Mode::from_str(&env::var("MODE")?)?,
    )
    .await
    .unwrap();
    engine.run().await.unwrap();
    Ok(())
}
