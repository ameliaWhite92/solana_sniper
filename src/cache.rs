use crate::constants::KEY_PREFIX;
use anyhow::Result;
use r2d2::PooledConnection;
use redis::{
    aio::MultiplexedConnection, AsyncCommands, Client, Commands, Connection, FromRedisValue,
    PubSub, RedisResult, RedisWrite, ToRedisArgs, Value,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use solana_sdk::{hash::Hash, message::Message, pubkey::Pubkey};
use std::{collections::HashMap, thread::sleep, time::Duration};
use tracing::info;

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct TokenInfo {
    // 不变
    pub bonding_curve: Pubkey,
    pub dev: Pubkey,
    pub create_timestamp: u64,

    // 要变
    pub virtual_sol_reserves: u64,
    pub virtual_token_reserves: u64,
    pub price: f32,
    pub balances: HashMap<Pubkey, u64>,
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

pub async fn get_block_hash_str(conn: &mut MultiplexedConnection) -> RedisResult<String> {
    redis::cmd("get").arg("blockhash").query_async(conn).await
}

pub async fn white_contains(conn: &mut MultiplexedConnection, user: String) -> RedisResult<bool> {
    conn.exists(format!("white_list:{}", user)).await
}

pub async fn add_to_whitelist(conn: &mut MultiplexedConnection, user: String) -> RedisResult<()> {
    conn.set(format!("white_list:{}", user), "1").await
}

#[cfg(test)]
mod test {
    use futures_util::StreamExt;
    use yellowstone_grpc_proto::geyser::subscribe_update::UpdateOneof;

    use crate::{
        client::GrpcClient,
        constants::{GRPC, PUMPFUN_PROGRAM_ID},
    };

    #[tokio::test]
    async fn example() {
        dotenv::dotenv().ok();
        let redis = redis::Client::open("redis://127.0.0.1/").unwrap();
        let mut conn = redis.get_multiplexed_async_connection().await.unwrap();
        let grpc_url = GRPC.to_string();
        let grpc = GrpcClient::new(grpc_url);
        let mut stream = grpc
            .subscribe_transaction(
                vec![PUMPFUN_PROGRAM_ID.to_string()],
                vec![],
                vec![],
                yellowstone_grpc_proto::geyser::CommitmentLevel::Confirmed,
            )
            .await
            .unwrap();

        // 接收消息
        while let Some(Ok(sub)) = stream.next().await {
            if let Some(update) = sub.update_oneof {
                match update {
                    UpdateOneof::BlockMeta(meta) => {
                        redis::cmd("set")
                            .arg("blockhash")
                            .arg(meta.blockhash)
                            .exec_async(&mut conn)
                            .await
                            .unwrap();
                    }
                    _ => {}
                }
            }
        }
    }
}
