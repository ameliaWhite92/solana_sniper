use std::{
    collections::{HashMap, HashSet},
    env, fs,
    str::FromStr,
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt;
use jito_sdk_rust::JitoJsonRpcSDK;
use redis::aio::MultiplexedConnection;
use reqwest::Client;
use solana_client::nonblocking::rpc_client::RpcClient;
use solana_sdk::{
    hash::Hash, pubkey::Pubkey, signature::Keypair, signer::Signer, timing::timestamp,
};
use solana_transaction_status::{
    option_serializer::OptionSerializer, UiInnerInstructions, UiTransactionStatusMeta,
};
use spl_associated_token_account::get_associated_token_address;
use tokio::{
    sync::{Mutex, RwLock},
    time::timeout,
};
use tracing::{error, info, warn};
use yellowstone_grpc_proto::geyser::subscribe_update::UpdateOneof;

use crate::{
    cache::{
        add_token_info, black_contains, check_mk, get_block_hash_str, update_mk, white_contains,
    },
    client::GrpcClient,
    config::UserConfig,
    constants::{
        GRPC, INIT_PRICE, JITO, PRICE_INCREASE_BUY_LOWER, PRICE_INCREASE_BUY_UPPER, PRIVATE_KEY,
        PUMPFUN_PROGRAM_ID, REDIS_URL, RPC,
    },
    pumpfun::{create_buy_transaction, create_sell_transaction},
    types::{BuyAndReason, TargetEvent, TradeEvent},
    utils::{
        cal_pumpfun_marketcap, cal_pumpfun_price, convert_to_encoded_tx, find_bonding_curve,
        have_tg_or_x, send_txn_with_retry,
    },
};
use anyhow::{anyhow, Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    SNIPTER,
    STRATEGY,
}
impl FromStr for Mode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "SNIPTER" => Ok(Mode::SNIPTER),
            "STRATEGY" => Ok(Mode::STRATEGY),
            _ => Err(anyhow!("invalid mode")),
        }
    }
}
pub struct Engine2 {
    pub rpc: Arc<RpcClient>,
    pub http: reqwest::Client,
    pub jito_sdk: Arc<JitoJsonRpcSDK>,
    pub now_token: Arc<RwLock<Pubkey>>,
    pub buyed_list: Arc<Mutex<HashSet<Pubkey>>>,
    pub transaction_lock: Arc<Mutex<()>>,
    pub price_channel: Arc<tokio::sync::mpsc::Sender<f32>>,
    pub price_receiver: Arc<Mutex<tokio::sync::mpsc::Receiver<f32>>>,
    pub buy_channel: Arc<tokio::sync::mpsc::Sender<TradeEvent>>,
    pub buy_receiver: Arc<Mutex<tokio::sync::mpsc::Receiver<TradeEvent>>>,
    pub sell_channel: Arc<tokio::sync::mpsc::Sender<TradeEvent>>,
    pub sell_receiver: Arc<Mutex<tokio::sync::mpsc::Receiver<TradeEvent>>>,
    pub keypair: Arc<Keypair>,
    pub wallet: Pubkey,
    pub usual_config: UserConfig,
    pub white_config: UserConfig,
    pub redis: MultiplexedConnection,
    pub mode: Mode,
}

impl Engine2 {
    pub async fn new(
        price_channel_size: usize,
        sig_channel_size: usize,
        mode: Mode,
    ) -> Result<Self> {
        let redis = redis::Client::open(REDIS_URL.to_string())?;
        let mut conn = redis
            .get_multiplexed_async_connection()
            .await
            .context("get redis connection error")
            .unwrap();
        let black_list_path = env::var("BLACK_LIST_PATH").unwrap();
        let black_file = fs::File::open(black_list_path)
            .context("open black list file error")
            .unwrap();
        let list1: Vec<String> = serde_json::from_reader(black_file)
            .context("black list content error")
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
            .context("open white list file error")
            .unwrap();
        let list2: Vec<String> = serde_json::from_reader(white_file)
            .context("white list content error")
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

        let (price_tx, price_rx) = tokio::sync::mpsc::channel(price_channel_size);
        let (buy_tx, buy_rx) = tokio::sync::mpsc::channel(sig_channel_size);
        let (sell_tx, sell_rx) = tokio::sync::mpsc::channel(sig_channel_size);

        let price_channel = Arc::new(price_tx);

        let buy_channel = Arc::new(buy_tx);

        let sell_channel = Arc::new(sell_tx);

        let keypair = Arc::new(Keypair::from_base58_string(&PRIVATE_KEY));

        Ok(Self {
            rpc: Arc::new(RpcClient::new(RPC.to_string())),
            http: Client::new(),
            jito_sdk: Arc::new(JitoJsonRpcSDK::new(&JITO, None)),
            transaction_lock: Arc::new(Mutex::new(())),
            now_token: Arc::new(RwLock::new(Pubkey::new_unique())),
            buyed_list: Arc::new(Mutex::new(HashSet::new())),
            price_channel,
            price_receiver: Arc::new(Mutex::new(price_rx)),
            buy_channel,
            buy_receiver: Arc::new(Mutex::new(buy_rx)),
            sell_channel,
            sell_receiver: Arc::new(Mutex::new(sell_rx)),
            wallet: keypair.pubkey(),
            keypair,
            white_config: UserConfig::from_env_with_prefix("WHITE")?,
            usual_config: UserConfig::from_env_with_prefix("USUAL")?,
            redis: conn,
            mode,
        })
    }

    pub async fn run(&self) -> Result<()> {
        // grpc
        let grpc_url = GRPC.to_string();
        let grpc = GrpcClient::new(grpc_url);
        let mut stream = grpc
            .subscribe_transaction(
                vec![PUMPFUN_PROGRAM_ID.to_string()],
                vec![],
                vec![],
                yellowstone_grpc_proto::geyser::CommitmentLevel::Confirmed,
            )
            .await?;

        let mut block_times = 0;
        // 接收消息
        // receive messages
        while let Some(Ok(sub)) = stream.next().await {
            if let Some(update) = sub.update_oneof {
                match update {
                    UpdateOneof::Transaction(sub_tx) => {
                        if let Some(tx_info) = sub_tx.transaction {
                            let tx = convert_to_encoded_tx(tx_info)?;
                            if let Some(meta) = tx.meta {
                                let result = self.update_token_info(meta).await?;

                                if let Some(res) = result {
                                    let _config = match res.reason {
                                        crate::types::Reason::USUAL => self.usual_config,
                                        crate::types::Reason::WHITE => self.white_config,
                                    };

                                    let tx_lock = self.transaction_lock.clone();
                                    let token_lock = self.now_token.clone();
                                    let _keypair = self.keypair.clone();
                                    let _rpc = self.rpc.clone();
                                    let _jito = self.jito_sdk.clone();
                                    let _price_receiver = Arc::clone(&self.price_receiver);
                                    let _buy_receiver = Arc::clone(&self.buy_receiver);
                                    let _sell_receiver = Arc::clone(&self.sell_receiver);
                                    let _buyed_list = Arc::clone(&self.buyed_list);
                                    let mut _redis = self.redis.clone();

                                    // 管理买入卖出
                                    // manage buy and sell
                                    tokio::spawn(async move {
                                        let _guard = tx_lock.lock().await;
                                        {
                                            let mut locked = _buyed_list.lock().await;
                                            if locked.contains(&res.mint) {
                                                // info!("代币 {:?} 已购买过，不重复购买", res.mint);
                                                // directly end
                                                return;
                                            } else {
                                                locked.insert(res.mint);
                                            }
                                        };

                                        // 更新当前的token
                                        // update current token
                                        {
                                            let mut locked = token_lock.write().await;
                                            *locked = res.mint;
                                        }
                                        info!("---------------{:?}---------------", res.reason);
                                        match manage(
                                            &mut _redis,
                                            &_rpc,
                                            &_jito,
                                            &_keypair,
                                            res,
                                            _config,
                                            _price_receiver,
                                            _buy_receiver,
                                            _sell_receiver,
                                        )
                                        .await
                                        {
                                            Ok(_) => {}
                                            Err(e) => {
                                                if e.to_string().contains("卖出") {
                                                    let _guard = tx_lock.lock().await;
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }

                    UpdateOneof::BlockMeta(meta) => {
                        block_times += 1;
                        let mut conn = self.redis.clone();
                        redis::cmd("set")
                            .arg("blockhash")
                            .arg(&meta.blockhash)
                            .exec_async(&mut conn)
                            .await?;
                        if block_times == 100 {
                            check_mk(&mut conn).await?;
                            block_times = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    // 更新token info
    // update token info
    async fn update_token_info(
        &self,
        meta: UiTransactionStatusMeta,
    ) -> Result<Option<BuyAndReason>> {
        if let OptionSerializer::Some(inner_ixs) = meta.inner_instructions {
            self.check_instruction(inner_ixs).await
        } else {
            Ok(None)
        }
    }

    // 检查内部指令
    // check instruction
    async fn check_instruction(
        &self,
        inner_ixs: Vec<UiInnerInstructions>,
    ) -> Result<Option<BuyAndReason>> {
        let mut buy_and_reason: Option<BuyAndReason> = None;
        let mut conn = self.redis.clone();

        let mut temp_price = HashMap::new();
        for inner in inner_ixs {
            for ix in inner.instructions {
                if let Ok(target_event) = TargetEvent::try_from(ix) {
                    match target_event {
                        TargetEvent::PumpfunBuy(buy) => {
                            if buy.user.eq(&self.wallet) {
                                let _ = self.buy_channel.send(buy).await;
                            }
                            // 基本数据
                            // basic data
                            let sol_reserves = buy.virtual_sol_reserves;
                            let token_reserves = buy.virtual_token_reserves;
                            let price = cal_pumpfun_price(sol_reserves, token_reserves);
                            let market_cap = cal_pumpfun_marketcap(price);
                            temp_price.insert(buy.mint, (price, market_cap));

                            let price_change_percent = (price - INIT_PRICE) / INIT_PRICE;
                            // 价格波动&社交媒体
                            // price change & social media
                            if self.mode.eq(&Mode::STRATEGY)
                                && price_change_percent > *PRICE_INCREASE_BUY_LOWER
                                && price_change_percent < *PRICE_INCREASE_BUY_UPPER
                            {
                                buy_and_reason = Some(BuyAndReason {
                                    mint: buy.mint,
                                    reason: crate::types::Reason::USUAL,
                                    price,
                                });
                            }
                        }

                        TargetEvent::PumpfunSell(sell) => {
                            // 出现了出售，通道发送
                            // sell occurred, channel sent
                            if sell.user.eq(&self.wallet) {
                                let _ = self.sell_channel.send(sell).await;
                            }
                            // 基本数据
                            // basic data
                            let sol_reserves = sell.virtual_sol_reserves;
                            let token_reserves = sell.virtual_token_reserves;
                            let price = cal_pumpfun_price(sol_reserves, token_reserves);
                            let market_cap = cal_pumpfun_marketcap(price);

                            temp_price.insert(sell.mint, (price, market_cap));
                        }

                        TargetEvent::PumpfunCreate(create) => {
                            let mint = create.mint;
                            // 默认是没有
                            // default is false
                            if mint.to_string().ends_with("pump") {
                                let have_x_or_tg = have_tg_or_x(&self.http, &mint.to_string())
                                    .await
                                    .unwrap_or(false);
                                add_token_info(&mut conn, &create).await?;
                                let _is_white =
                                    white_contains(&mut conn, &create.user.to_string()).await?;

                                let condition = if self.mode == Mode::SNIPTER {
                                    white_contains(&mut conn, &create.user.to_string()).await?
                                        && !black_contains(&mut conn, &create.user.to_string())
                                            .await?
                                        || have_x_or_tg
                                } else {
                                    white_contains(&mut conn, &create.user.to_string()).await?
                                };

                                if condition {
                                    buy_and_reason = Some(BuyAndReason {
                                        mint,
                                        reason: crate::types::Reason::WHITE,
                                        price: INIT_PRICE,
                                    });
                                }

                                // 非狙击模式下的额外操作
                                // additional operations in non-sniper mode
                                if !self.mode.eq(&Mode::SNIPTER) && have_x_or_tg {
                                    add_token_info(&mut conn, &create).await?;
                                }
                            }
                        }

                        TargetEvent::PumpfunComplete(_) => {
                            // 安全删除
                            // safe delete
                        }
                    }
                }
            }
        }

        let locked = self.now_token.read().await;
        for (key, (price, mk)) in temp_price {
            // 关注的代币价格发生变化，则发出消息
            // if the price of the token changes, send a message
            if key.eq(&locked) {
                let _ = self.price_channel.send(price).await;
            }
            // 更新代币的marketcap
            // update marketcap
            update_mk(&mut conn, &key.to_string(), mk).await?;
        }

        Ok(buy_and_reason) 
    }
}

// 交易管理
// transaction management
async fn manage(
    redis: &mut MultiplexedConnection,
    rpc: &RpcClient,
    jito: &JitoJsonRpcSDK,
    keypair: &Keypair,
    res: BuyAndReason,
    config: UserConfig,
    price_channel: Arc<Mutex<tokio::sync::mpsc::Receiver<f32>>>,
    buy_channel: Arc<Mutex<tokio::sync::mpsc::Receiver<TradeEvent>>>,
    sell_channel: Arc<Mutex<tokio::sync::mpsc::Receiver<TradeEvent>>>,
) -> Result<()> {
    let mut price_recv = price_channel.lock().await;
    let mut buy_recv = buy_channel.lock().await;
    let sell_recv = sell_channel.lock().await;

    let bonding_curve = &find_bonding_curve(&res.mint);

    let blockhash = get_block_hash_str(redis).await?.parse::<Hash>()?;
    // 获取锁
    // get lock
    let buy_tx = create_buy_transaction(
        bonding_curve,
        res.price,
        &res.mint,
        &keypair,
        config.buy_amount,
        config.slippage_bps,
        config.use_jito,
        config.tip,
        blockhash,
    );

    // 买入只尝试一次，没买入成功就直接跳过
    // only try once, skip if not successful
    send_txn_with_retry(&jito, buy_tx, 1)
        .await
        .context("send buy transaction to jito error")?;

    let mut token_balance = 0;

    // 等待buy交易完成
    // wait for buy transaction to complete
    if let Ok(Some(_data)) = timeout(Duration::from_secs(30), buy_recv.recv()).await {
        info!("---------------buy token {:?} success---------------", res.mint);
        token_balance = _data.token_amount;
    }

    if token_balance == 0 {
        error!("---------------buy token {:?} failed---------------", res.mint);
        return Err(anyhow!("buy token failed!!!"));
    }

    let mut price = 0.0;
    // 价格监控
    let end_time = timestamp() + config.max_hold_time;
    while timestamp() < end_time {
        if let Ok(now_price) = price_recv.try_recv() {
            price = now_price;
            let price_change = (now_price - INIT_PRICE) / INIT_PRICE;
            info!(
                "---------------token {:?} {:.2}% ---------------",
                res.mint,
                price_change * 100.0
            );
            if price_change > config.increase_sell || price_change < config.decrease_sell {
                info!(
                    "---------------token {:?} {:.2}%, trigger sell---------------",
                    res.mint,
                    price_change * 100.0
                );
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // 丢弃通道接收者
    // drop channel receiver
    drop(price_recv);
    drop(sell_recv);
    drop(buy_recv);
    // 等待卖出
    // wait for sell
    sell_until_success(
        redis,
        rpc,
        jito,
        price_channel,
        sell_channel,
        price,
        bonding_curve,
        &res.mint,
        keypair,
        token_balance,
        config,
    )
    .await
    .map_err(|e| anyhow!("sell failed!!! {:?}", e))
    // 当前sell交易未完成，需要进行循环直到卖出
    // current sell transaction is not completed, need to loop until sell
}

pub async fn sell_until_success(
    redis: &mut MultiplexedConnection,
    rpc: &RpcClient,
    jito: &JitoJsonRpcSDK,
    price_channel: Arc<Mutex<tokio::sync::mpsc::Receiver<f32>>>,
    sell_channel: Arc<Mutex<tokio::sync::mpsc::Receiver<TradeEvent>>>,
    price: f32,
    bonding_curve: &Pubkey,
    mint: &Pubkey,
    keypair: &Keypair,
    balance: u64,
    config: UserConfig,
) -> Result<()> {
    let mut sell_times = 2;
    let mut price_recv = price_channel.lock().await;
    let mut sell_recv = sell_channel.lock().await;

    let blockhash = get_block_hash_str(redis).await?.parse::<Hash>()?;
    let mut slippage = config.slippage_bps;

    //先尝试购买一次
    // first try to sell once
    let sell_tx = create_sell_transaction(
        bonding_curve,
        price,
        mint,
        &keypair,
        balance,
        slippage,
        config.use_jito,
        config.tip,
        blockhash,
    )
    .context(format!("create sell transaction for {:?} failed", mint))?;

    send_txn_with_retry(&jito, sell_tx, config.max_retries)
        .await
        .context("send sell transaction to jito error")?;

    info!(
        "---------------sell token {:?} transaction sent, waiting---------------",
        mint
    );

    // 等待sell交易完成
    // wait for sell transaction to complete
    if let Ok(Some(_data)) = timeout(Duration::from_secs(20), sell_recv.recv()).await {
        info!("---------------sell token {:?} success---------------", mint);
        return Ok(());
    }
    warn!(
        "---------------first sell token {:?} failed---------------",
        mint
    );

    // 没卖出去，再卖
    // didn't sell, sell again
    let token_ata = get_associated_token_address(&keypair.pubkey(), mint);
    loop {
        let mut price_list = vec![];
        slippage = slippage * 1.1;
        if let Ok(_) = timeout(
            Duration::from_secs(4),
            price_recv.recv_many(&mut price_list, 100),
        )
        .await
        {
            let now_price = price_list.last().unwrap();
            info!("price list {:?}", price_list);
            info!(
                "---------------using latest price to sell token {:?} {:?} times, price {:?}---------------",
                mint, sell_times, now_price
            );
            let blockhash = get_block_hash_str(redis).await?.parse::<Hash>()?;

            // 构造一笔交易
            // create a transaction
            let sell_tx = create_sell_transaction(
                bonding_curve,
                *now_price,
                mint,
                &keypair,
                balance,
                slippage,
                config.use_jito,
                config.tip,
                blockhash,
            )
            .context(format!("create sell transaction for {:?} failed", mint))?;
            // 发送
            // send
            send_txn_with_retry(&jito, sell_tx, config.max_retries)
                .await
                .context("send sell transaction to jito error")?;
            sell_times += 1;
            // 等待
            // wait
            if let Ok(Some(_data)) = timeout(Duration::from_secs(20), sell_recv.recv()).await {
                info!("---------------sell token {:?} success---------------", mint);
                return Ok(());
            }
        } else {
            info!(
                "---------------using old price to sell token {:?} {:?} times---------------",
                mint, sell_times
            );
            let blockhash = get_block_hash_str(redis).await?.parse::<Hash>()?;

            let sell_tx = create_sell_transaction(
                bonding_curve,
                price,
                mint,
                &keypair,
                balance,
                slippage,
                config.use_jito,
                config.tip,
                blockhash,
            )
            .context(format!("create sell transaction for {:?} failed", mint))?;
            // 发送
            // send
            send_txn_with_retry(&jito, sell_tx, config.max_retries)
                .await
                .context("send sell transaction to jito error")?;
            sell_times += 1;
            // 等待
            // wait
            if let Ok(Some(_data)) = timeout(Duration::from_secs(20), sell_recv.recv()).await {
                info!("---------------sell token {:?} success---------------", mint);
                return Ok(());
            }
        }
        warn!("---------------sell token {:?} failed---------------", mint);
        if let Ok(ui_balanace) = rpc.get_token_account_balance(&token_ata).await {
            let balance = ui_balanace.amount.parse::<f64>()?;
            if balance == 0.0 {
                info!("---------------sell token {:?} success---------------", mint);
                return Ok(());
            }
        }
    }
}

/*

1. 狙击 => 白名单 + 社交媒体

2. 普通 => 白名单 + 价格波动&社交媒体

*/

/*

1. Sniper => Whitelist + Social Media

2. Normal => Whitelist + Price Fluctuations & Social Media

*/


