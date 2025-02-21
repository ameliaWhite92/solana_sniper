use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};

use crate::{
    cache::TokenInfo,
    client::GrpcClient,
    config::UserConfig,
    constants::{
        GRPC, INIT_PRICE, JITO, PRICE_INCREASE_BUY_LOWER, PRICE_INCREASE_BUY_UPPER, PRIVATE_KEY,
        PUMPFUN_PROGRAM_ID, RPC,
    },
    pumpfun::{create_buy_transaction, create_sell_transaction},
    types::{BuyAndReason, Reason, TargetEvent},
    utils::{cal_pumpfun_price, convert_to_encoded_tx, find_bonding_curve, send_txn_with_retry},
};

use anyhow::{anyhow, Context, Result};
use futures_util::{lock::Mutex, StreamExt};
use jito_sdk_rust::JitoJsonRpcSDK;
use solana_client::{nonblocking::rpc_client::RpcClient, rpc_config::RpcSendTransactionConfig};
use solana_sdk::{
    pubkey::Pubkey,
    signature::{Keypair, Signature},
    signer::Signer,
    timing::timestamp,
    transaction::Transaction,
};
use solana_transaction_status::{
    option_serializer::OptionSerializer, UiInnerInstructions, UiTransactionStatusMeta,
    UiTransactionTokenBalance,
};

use tracing::{error, info};
use yellowstone_grpc_proto::geyser::subscribe_update::UpdateOneof;

pub struct Engine {
    /// 维护一份代币信息
    pub token_info: Arc<Mutex<HashMap<Pubkey, TokenInfo>>>,
    pub http: reqwest::Client,
    pub rpc: Arc<RpcClient>,
    pub jito_sdk: Arc<JitoJsonRpcSDK>,
    /// 白名单
    pub white_list: Vec<Pubkey>,
    /// 黑名单
    pub black_list: Vec<Pubkey>,
    /// 白名单配置
    pub white_config: UserConfig,
    /// 普通配置
    pub usual_config: UserConfig,
    /// 锁
    pub transaction_lock: Arc<Mutex<()>>,
    /// 维护接收到的交易序列
    pub recv_tx_list: Arc<Mutex<VecDeque<Signature>>>,
    pub keypair: Arc<Keypair>,
}

impl Engine {
    pub fn new() -> Result<Self> {
        Ok(Self {
            token_info: Arc::new(Mutex::new(HashMap::new())),
            http: reqwest::Client::new(),
            rpc: Arc::new(RpcClient::new(RPC.to_string())),
            jito_sdk: Arc::new(JitoJsonRpcSDK::new(&JITO, None)),
            white_list: vec![],
            black_list: vec![],
            white_config: UserConfig::from_env_with_prefix("WHITE")?,
            usual_config: UserConfig::from_env_with_prefix("USUAL")?,
            transaction_lock: Arc::new(Mutex::new(())),
            recv_tx_list: Arc::new(Mutex::new(VecDeque::with_capacity(150))),
            keypair: Arc::new(Keypair::from_base58_string(&PRIVATE_KEY)),
        })
    }

    pub async fn run(self: Arc<Self>) -> Result<()> {
        // 获取grpc交易流
        let grpc_url = GRPC.to_string();
        let grpc = GrpcClient::new(grpc_url);
        let mut stream = grpc
            .subscribe_transaction(
                vec![PUMPFUN_PROGRAM_ID.to_string()],
                // vec!["5pYtgeoH9axGAxZnTUdnRyNS6UbcKmikxD1FWUKupump".to_string()],
                vec![],
                vec![],
                yellowstone_grpc_proto::geyser::CommitmentLevel::Confirmed,
            )
            .await?;

        let lock = Arc::new(Mutex::new(()));

        // 阻塞获取交易信息
        while let Some(Ok(sub)) = stream.next().await {
            if let Some(update) = sub.update_oneof {
                match update {
                    UpdateOneof::Transaction(sub_tx) => {
                        if let Some(tx_info) = sub_tx.transaction {
                            let tx = convert_to_encoded_tx(tx_info)?;
                            if let Some(meta) = tx.meta {
                                if meta.status.is_ok() {
                                    if let Some(decoded) = tx.transaction.decode() {
                                        let mut locked = self.recv_tx_list.lock().await;
                                        locked.push_back(decoded.signatures[0]);
                                    }
                                }
                                // 更新数据
                                let buy_and_reason = self.clone().update_cache(meta).await?;

                                if let Some(_buy_and_reason) = buy_and_reason {
                                    if _buy_and_reason.mint.to_string().ends_with("pump") {
                                        let config = match _buy_and_reason.reason {
                                            Reason::USUAL => self.usual_config,
                                            Reason::WHITE => self.white_config,
                                        };

                                        let self_clone = self.clone();
                                        let lock = lock.clone();
                                        tokio::spawn(async move {
                                            let _guard = lock.lock().await;
                                            info!("触发购买 {:?}", _buy_and_reason);

                                            match self_clone
                                                .manage(&_buy_and_reason.mint, config)
                                                .await
                                            {
                                                Ok(sig) => {
                                                    info!("卖出交易哈希：{:?}", sig);
                                                }
                                                Err(err) => {
                                                    error!("{:?}", err);
                                                    let _guard = lock.lock().await;
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn update_cache(
        self: Arc<Self>,
        meta: UiTransactionStatusMeta,
    ) -> Result<Option<BuyAndReason>> {
        if let OptionSerializer::Some(inner_ixs) = meta.inner_instructions {
            self.check_instruction(inner_ixs, meta.post_token_balances)
                .await
        } else {
            Ok(None)
        }
    }

    async fn check_instruction(
        self: Arc<Self>,
        inner_ixs: Vec<UiInnerInstructions>,
        post_token_balances: OptionSerializer<Vec<UiTransactionTokenBalance>>,
    ) -> Result<Option<BuyAndReason>> {
        let mut buy_and_reason: Option<BuyAndReason> = None;
        // 更新所有token的余额
        if let OptionSerializer::Some(post_token_balance) = post_token_balances {
            for user_balance in &post_token_balance {
                let token_mint = user_balance.mint.parse()?;
                let mut locked = self.token_info.lock().await;
                if let Some(token_info) = locked.get_mut(&token_mint) {
                    if let OptionSerializer::Some(owner) = &user_balance.owner {
                        let balance = user_balance.ui_token_amount.amount.parse::<u64>()?;
                        token_info.balances.insert(owner.to_string(), balance);
                    }
                }
            }
        }

        for inner in inner_ixs {
            for ix in inner.instructions {
                if let Ok(target_event) = TargetEvent::try_from(ix) {
                    match target_event {
                        TargetEvent::PumpfunBuy(buy) => {
                            let mut locked = self.token_info.lock().await;

                            if let Some(token_info) = locked.get_mut(&buy.mint) {
                                let sol_reserves = buy.virtual_sol_reserves;

                                let token_reserves = buy.virtual_token_reserves;
                                let price = cal_pumpfun_price(sol_reserves, token_reserves);

                                token_info.real_sol_reserves = buy.real_sol_reserves;
                                token_info.real_token_reserves = buy.real_token_reserves;
                                token_info.virtual_sol_reserves = buy.virtual_sol_reserves;
                                token_info.virtual_token_reserves = buy.virtual_token_reserves;
                                token_info.price = price;

                                let price_change_percent = (price - INIT_PRICE) / INIT_PRICE;
                                if price_change_percent > *PRICE_INCREASE_BUY_LOWER
                                    && price_change_percent < *PRICE_INCREASE_BUY_UPPER
                                {
                                    buy_and_reason = Some(BuyAndReason {
                                        mint: buy.mint,
                                        reason: crate::types::Reason::USUAL,
                                    });
                                }
                            }
                        }

                        TargetEvent::PumpfunSell(sell) => {
                            let mut locked = self.token_info.lock().await;

                            if let Some(token_info) = locked.get_mut(&sell.mint) {
                                let sol_reserves = sell.virtual_sol_reserves;
                                let token_reserves = sell.virtual_token_reserves;
                                let price = cal_pumpfun_price(sol_reserves, token_reserves);

                                token_info.real_sol_reserves = sell.real_sol_reserves;
                                token_info.real_token_reserves = sell.real_token_reserves;
                                token_info.virtual_sol_reserves = sell.virtual_sol_reserves;
                                token_info.virtual_token_reserves = sell.virtual_token_reserves;
                                token_info.price = price;
                            }
                        }

                        TargetEvent::PumpfunCreate(create) => {
                            let mint_str = create.mint.to_string();

                            if !mint_str.ends_with("pump") || self.black_list.contains(&create.user)
                            {
                                continue;
                            }

                            let mut token_info = TokenInfo::default();

                            token_info.bonding_curve = create.bonding_curve.to_string();
                            token_info.dev = create.user.to_string();
                            token_info.create_timestamp = timestamp();
                            let mut locked = self.token_info.lock().await;
                            locked.insert(create.mint, token_info);

                            // 白名单触发购买
                            if self.white_list.contains(&create.user) {
                                buy_and_reason = Some(BuyAndReason {
                                    mint: create.mint,
                                    reason: crate::types::Reason::WHITE,
                                });
                            }

                            // tg或tw触发购买
                            // if let Ok(res) = have_tg_or_x(self.http.clone(), &mint_str).await {
                            //     if res {
                            //         buy_and_reason = Some(BuyAndReason {
                            //             mint: create.mint,
                            //             reason: crate::types::Reason::USUAL,
                            //             token_info: token_info.clone(),
                            //         });
                            //     }
                            // }
                        }

                        TargetEvent::PumpfunComplete(complete) => {
                            let mut locked = self.token_info.lock().await;
                            locked.remove(&complete.mint);
                            continue;
                        }
                    }
                }
            }
        }

        Ok(buy_and_reason)
    }

    async fn manage(self: Arc<Self>, mint: &Pubkey, config: UserConfig) -> Result<Signature> {
        let owner = self.keypair.pubkey().to_string();
        // 1. 创建买入交易
        let (bonding_curve, price) = {
            let locked = self.token_info.lock().await;
            let token_info = locked.get(mint).unwrap();
            if token_info.bonding_curve != "" {
                (token_info.bonding_curve.parse()?, token_info.price)
            } else {
                (find_bonding_curve(mint), token_info.price)
            }
        };

        let buy_tx = create_buy_transaction(
            &bonding_curve,
            price,
            mint,
            &self.keypair,
            config.buy_amount,
            config.slippage_bps,
            config.use_jito,
            config.jito_tip,
            self.rpc.get_latest_blockhash().await?,
        );

        // 2. 发送交易并获取签名
        let buy_sig = send_transaction(
            &self.rpc,
            Some(self.jito_sdk.clone()),
            &buy_tx,
            config.use_jito,
            config.max_retries,
        )
        .await
        .context("发送交易失败")?;

        // 3. 等待买入确认
        let end_time = timestamp() + 24_000;
        let mut buy_success = false;
        while timestamp() < end_time {
            {
                let locked = self.recv_tx_list.lock().await;
                if locked.contains(&buy_sig) {
                    info!(
                        "-------------------------------mint {:?} 买入成功-------------------------------",
                        mint
                    );
                    info!("买入交易哈希：{:?}", buy_sig);
                    buy_success = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        let token_balance = if buy_success {
            let locked = self.token_info.lock().await;
            let token_info = locked.get(mint).unwrap();
            *token_info.balances.get(&owner).unwrap()
        } else {
            return Err(anyhow!(
                ">>>>>>>>>>>>>>>>>>>>>>>买入失败！！！<<<<<<<<<<<<<<<<<<<<<<"
            ));
        };

        // 5. 监控价格变化
        let end_time = timestamp() + config.max_hold_time;

        while timestamp() < end_time {
            let (_, price_change) = {
                let locked = self.token_info.lock().await;
                let token_info = locked.get(mint).unwrap();
                let change = (token_info.price - INIT_PRICE) / INIT_PRICE;
                info!("价格变化 {:?}", change);
                (token_info.price, change)
            };
            if price_change <= config.decrease_sell || price_change >= config.increase_sell {
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        let current_price = {
            let locked = self.token_info.lock().await;
            let token_info = locked.get(mint).unwrap();
            token_info.price
        };

        // 6. 创建并发送卖出交易
        let sell_tx = create_sell_transaction(
            &bonding_curve,
            current_price,
            mint,
            &self.keypair,
            token_balance,
            config.slippage_bps,
            config.use_jito,
            config.jito_tip,
            self.rpc.get_latest_blockhash().await?,
        )
        .context("无法创建卖出交易")?;

        let sell_sig = send_transaction(
            &self.rpc,
            Some(self.jito_sdk.clone()),
            &sell_tx,
            config.use_jito,
            config.max_retries,
        )
        .await
        .context("卖出失败！！！")?;

        // 7. 等待卖出确认
        let end_time = timestamp() + 24_000;
        while timestamp() < end_time {
            {
                let locked = self.recv_tx_list.lock().await;
                if locked.contains(&sell_sig) {
                    info!(
                        "-------------------------------mint {:?} 卖出成功-------------------------------",
                        mint
                    );
                    return Ok(sell_sig);
                }
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        return Err(anyhow!(
            ">>>>>>>>>>>>>>>>>>>>>>>卖出失败！！！<<<<<<<<<<<<<<<<<<<<<<"
        ));
    }
}

async fn send_transaction(
    rpc: &RpcClient,
    jito_sdk: Option<Arc<JitoJsonRpcSDK>>,
    transaction: &Transaction,
    use_jito: bool,
    max_retries: u8,
) -> Result<Signature> {
    if use_jito {
        if let Some(jito) = jito_sdk {
            send_txn_with_retry(jito.clone(), transaction.clone(), max_retries)
                .await
                .context("Jito transaction failed")
        } else {
            Err(anyhow!("Jito SDK not provided for Jito transaction"))
        }
    } else {
        rpc.send_transaction_with_config(
            transaction,
            RpcSendTransactionConfig {
                preflight_commitment: Some(
                    solana_sdk::commitment_config::CommitmentLevel::Confirmed,
                ),
                ..Default::default()
            },
        )
        .await
        .context("RPC transaction failed")
    }
}
