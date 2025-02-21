use r2d2::PooledConnection;
use redis::{
    aio::MultiplexedConnection, AsyncCommands, Client, Commands, Connection, FromRedisValue,
    RedisResult, RedisWrite, ToRedisArgs, Value,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use solana_sdk::message::Message;
use std::{collections::HashMap, thread::sleep, time::Duration};
use tracing::info;

use crate::constants::KEY_PREFIX;

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct TokenInfo {
    // 不变
    pub bonding_curve: String,
    pub dev: String,
    pub create_timestamp: u64,

    // 要变
    pub virtual_sol_reserves: u64,
    pub virtual_token_reserves: u64,
    pub real_sol_reserves: u64,
    pub real_token_reserves: u64,
    pub price: f32,
    pub balances: HashMap<String, u64>,
    pub market_cap: f64,
    pub total_volume_for_tx: u64,
}

impl FromRedisValue for TokenInfo {
    fn from_redis_value(v: &Value) -> RedisResult<Self> {
        match v {
            Value::BulkString(bytes) => serde_json::from_slice(bytes).map_err(|e| {
                redis::RedisError::from((
                    redis::ErrorKind::TypeError,
                    "JSON deserialization failed",
                    e.to_string(),
                ))
            }),
            _ => Err(redis::RedisError::from((
                redis::ErrorKind::TypeError,
                "Expected bulk string",
            ))),
        }
    }
}

impl ToRedisArgs for TokenInfo {
    fn write_redis_args<W>(&self, out: &mut W)
    where
        W: ?Sized + RedisWrite,
    {
        // 直接序列化整个结构体，避免手动构建 JSON
        out.write_arg(&serde_json::to_vec(self).unwrap_or_default())
    }
}

pub async fn get_token_info(conn: &MultiplexedConnection, mint: &str) -> RedisResult<TokenInfo> {
    let mut conn = conn.clone();
    redis::cmd("GET")
        .arg(&get_key(mint))
        .query_async(&mut conn)
        .await
}

pub async fn update_token_info(
    conn: &MultiplexedConnection,
    mint: &str,
    token_info: &TokenInfo,
) -> RedisResult<()> {
    info!("k {:?} v {:?}", mint, token_info);
    let mut conn = conn.clone();
    redis::cmd("SET")
        .arg(&get_key(mint))
        .arg(token_info)
        .exec_async(&mut conn)
        .await
}

pub async fn remove_token_info(conn: &MultiplexedConnection, mint: &str) -> RedisResult<()> {
    let mut conn = conn.clone();
    redis::cmd("DEL")
        .arg(&get_key(mint))
        .exec_async(&mut conn)
        .await
}

pub fn get_key(mint: &str) -> String {
    format!("{}{}", KEY_PREFIX, mint)
}

#[tokio::test]
async fn example() {
    let redis = redis::Client::open("redis://127.0.0.1/").unwrap();
    let mut conn = redis.get_connection().unwrap();
    let result: TokenInfo = conn
        .get(get_key("DGPESXxQ1G1PEhpavqCzCFtCtSo9bZL7bJGcPiCupump"))
        .unwrap();
    println!("{:?}", result);
}
