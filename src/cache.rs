use std::collections::HashMap;

use redis::{aio::MultiplexedConnection, AsyncCommands, RedisResult};
use solana_sdk::timing::timestamp;

use crate::{constants::MARKET_CAP, types::CreateEvent};
const TOKEN_SET_KEY: &str = "token_info_set";

// ! blockhash 相关
pub async fn get_block_hash_str(conn: &mut MultiplexedConnection) -> RedisResult<String> {
    redis::cmd("get").arg("blockhash").query_async(conn).await
}

// ! 白名单 相关
pub async fn white_contains(conn: &mut MultiplexedConnection, user: &str) -> RedisResult<bool> {
    conn.exists(format!("white_list:{}", user)).await
}
pub async fn add_to_whitelist(conn: &mut MultiplexedConnection, user: &str) -> RedisResult<()> {
    conn.set(format!("white_list:{}", user), "1").await
}
pub async fn remove_to_whitelist(conn: &mut MultiplexedConnection, user: &str) -> RedisResult<()> {
    conn.del(format!("white_list:{}", user)).await
}
// ! 黑名单 相关
pub async fn black_contains(conn: &mut MultiplexedConnection, user: &str) -> RedisResult<bool> {
    conn.exists(format!("black_list:{}", user)).await
}
pub async fn add_to_blacklist(conn: &mut MultiplexedConnection, user: &str) -> RedisResult<()> {
    conn.set(format!("black_list:{}", user), "1").await
}

// ! 代币 相关
pub async fn add_token_info(
    conn: &mut MultiplexedConnection,
    create: &CreateEvent,
) -> RedisResult<()> {
    // info = dev|mk|create_time
    let info = format!("{}|{}|{}", create.user, 0, timestamp());
    conn.hset(TOKEN_SET_KEY, create.mint.to_string(), info)
        .await
}

pub async fn update_mk(
    conn: &mut MultiplexedConnection,
    mint: &str,
    market_cap: f32,
) -> RedisResult<()> {
    match conn.hget::<_, _, String>(TOKEN_SET_KEY, mint).await {
        Ok(old_info) => {
            let splits: Vec<_> = old_info.split("|").collect();

            let (dev, create_time) = (splits[0], splits[2]);
            let new_info = format!("{}|{}|{}", dev, market_cap, create_time);
            conn.hset(TOKEN_SET_KEY, mint, new_info).await
        }
        Err(_) => Ok(()),
    }
}

pub async fn check_mk(conn: &mut MultiplexedConnection) -> RedisResult<()> {
    // 获取所有数据
    match conn
        .hgetall::<'_, _, HashMap<String, String>>(TOKEN_SET_KEY)
        .await
    {
        Ok(result) => {
            for (_, info) in result {
                let splits: Vec<_> = info.split("|").collect();
                let (dev, mk, create_time) = (
                    splits[0],
                    splits[1].parse::<f32>().unwrap(),
                    splits[2].parse::<u64>().unwrap(),
                );

                // 超时
                if create_time + 300_000 < timestamp() && mk < *MARKET_CAP {
                    // 在白名单内，则去除
                    if white_contains(conn, dev).await? {
                        remove_to_whitelist(conn, dev).await?;
                    }
                    // 加入黑名单
                    add_to_blacklist(conn, dev).await?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod test {
    use std::{thread::sleep, time::Duration};

    use solana_sdk::pubkey::Pubkey;

    use crate::{
        cache::{add_token_info, black_contains, check_mk, update_mk, white_contains},
        constants::REDIS_URL,
        types::CreateEvent,
    };

    #[tokio::test]
    async fn test() -> anyhow::Result<()> {
        dotenv::dotenv().ok();
        let redis = redis::Client::open(REDIS_URL.to_string())?;
        let mut con = redis.get_multiplexed_async_connection().await?;
        // 1. 添加一个token info
        let dev = Pubkey::new_unique();
        let mint = Pubkey::new_unique();
        add_token_info(
            &mut con,
            &CreateEvent {
                name: "".to_string(),
                symbol: "".to_string(),
                uri: "".to_string(),
                mint,
                bonding_curve: Pubkey::new_unique(),
                user: dev,
            },
        )
        .await?;

        // 2. 更新mk
        update_mk(&mut con, &mint.to_string(), 100.0).await?;

        // 3. 停顿后检查
        sleep(Duration::from_secs(11));
        check_mk(&mut con).await?;

        // 在黑名单，不在白名单
        assert!(black_contains(&mut con, &dev.to_string()).await?);
        assert!(!white_contains(&mut con, &dev.to_string()).await?);
        Ok(())
    }
}

/*

用一个数组，记录当前检查过的所有代币信息，具体是 mint|dev|mk|create_time

当一笔交易进入，如果有需要，则更新每个代币的mk

每30s，检查一次所有代币，只要create_time至今超过5分钟，并且mk还低于7000，则将该代币的dev从白名单|普通人 -> 黑名单

*/
