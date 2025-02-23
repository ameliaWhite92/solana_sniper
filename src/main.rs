use std::{env, fs, str::FromStr, sync::Arc};

use anyhow::Context;
use new_bot::{
    cache::{black_contains, white_contains},
    constants::REDIS_URL,
    engine2::Engine2,
};
use redis::Commands;
use solana_sdk::pubkey::Pubkey;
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

    let engine = Engine2::new(
        100,
        100,
        new_bot::engine2::Mode::from_str(&env::var("MODE")?)?,
    )
    .await
    .unwrap();
    engine.run().await.unwrap();
    Ok(())
}

#[tokio::test]
async fn add_white_list() {
    dotenv::dotenv().ok();
    let redis = redis::Client::open(REDIS_URL.to_string())
        .context("打开redis错误")
        .unwrap();
    let mut conn = redis
        .get_multiplexed_async_connection()
        .await
        .context("获取redis连接错误")
        .unwrap();
    let black_list_path = env::var("BLACK_LIST_PATH").unwrap();
    let black_file = fs::File::open(black_list_path)
        .context("打开文件错误")
        .unwrap();
    let list1: Vec<String> = serde_json::from_reader(black_file)
        .context("黑名单内容错误")
        .unwrap();

    for item in &list1 {
        let key = format!("black_list:{}", item);
        redis::cmd("set")
            .arg(key)
            .arg("1")
            .exec_async(&mut conn)
            .await
            .unwrap();
    }

    let white_list_path = env::var("WHITE_LIST_PATH").unwrap();
    let white_file = fs::File::open(white_list_path)
        .context("打开文件错误")
        .unwrap();
    let list2: Vec<String> = serde_json::from_reader(white_file)
        .context("白名单内容错误")
        .unwrap();
    for item in &list2 {
        let key = format!("white_list:{}", item);
        redis::cmd("set")
            .arg(key)
            .arg("1")
            .exec_async(&mut conn)
            .await
            .unwrap();
    }

    // // 该地址在白名单中
    assert!(black_contains(&mut conn, &list1[0]).await.unwrap());
    assert!(white_contains(&mut conn, &list2[0]).await.unwrap());

    // // 该地址在黑名单中
    // let addr1 = "ArzWfhQ2nRWpmAHuXcVjrvxpMJFvUDSJRY7zXZdCo79p";
    // let result = black_contains(&mut conn, addr1.to_string()).await.unwrap();
    // assert!(result);
}
