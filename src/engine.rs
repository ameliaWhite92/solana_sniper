// use std::{
//     collections::{HashMap, HashSet, VecDeque},
//     sync::Arc,
//     time::Duration,
// };

// use crate::{
//     cache::TokenInfo,
//     client::GrpcClient,
//     config::UserConfig,
//     constants::{
//         GRPC, INIT_PRICE, JITO, PRICE_INCREASE_BUY_LOWER, PRICE_INCREASE_BUY_UPPER, PRIVATE_KEY,
//         PUMPFUN_PROGRAM_ID, RPC,
//     },
//     pumpfun::{create_buy_transaction, create_sell_transaction},
//     types::{BuyAndReason, Reason, TargetEvent},
//     utils::{cal_pumpfun_price, convert_to_encoded_tx, find_bonding_curve, send_txn_with_retry},
// };

// use anyhow::{anyhow, Context, Result};
// use futures_util::{lock::Mutex, StreamExt};
// use jito_sdk_rust::JitoJsonRpcSDK;
// use solana_client::{nonblocking::rpc_client::RpcClient, rpc_config::RpcSendTransactionConfig};
// use solana_sdk::{
//     pubkey::Pubkey,
//     signature::{Keypair, Signature},
//     signer::Signer,
//     timing::timestamp,
//     transaction::Transaction,
// };
// use solana_transaction_status::{
//     option_serializer::OptionSerializer, UiInnerInstructions, UiTransactionStatusMeta,
//     UiTransactionTokenBalance,
// };

// use tracing::{error, info};
// use yellowstone_grpc_proto::geyser::subscribe_update::UpdateOneof;

// pub struct Engine {
//     /// 维护一份代币信息
//     pub token_info: Mutex<HashMap<Pubkey, TokenInfo>>,
//     pub http: reqwest::Client,
//     pub rpc: RpcClient,
//     pub jito_sdk: JitoJsonRpcSDK,
//     /// 白名单
//     pub white_list: Vec<Pubkey>,
//     /// 黑名单
//     pub black_list: Vec<Pubkey>,
//     /// 白名单配置
//     pub white_config: UserConfig,
//     /// 普通配置
//     pub usual_config: UserConfig,
//     /// 线性交易锁
//     pub transaction_lock: Arc<Mutex<()>>,
//     /// 维护接收到的交易序列
//     pub recv_tx_list: Mutex<VecDeque<Signature>>,
//     /// 维护一个价格数据在全局，减少对token info的锁
//     pub now_token_price: Mutex<f32>,
//     /// 维护一个代币
//     pub now_token: Arc<Mutex<(Pubkey, f32)>>,
//     /// 维护一个当前购买的代币
//     pub buyed: Mutex<Vec<Pubkey>>,
//     pub keypair: Keypair,
// }

// impl Engine {
//     pub fn new() -> Result<Self> {
//         Ok(Self {
//             token_info: Mutex::new(HashMap::new()),
//             http: reqwest::Client::new(),
//             rpc: RpcClient::new(RPC.to_string()),
//             jito_sdk: JitoJsonRpcSDK::new(&JITO, None),
//             white_list: vec![],
//             black_list: vec![],
//             white_config: UserConfig::from_env_with_prefix("WHITE")?,
//             usual_config: UserConfig::from_env_with_prefix("USUAL")?,
//             transaction_lock: Arc::new(Mutex::new(())),
//             recv_tx_list: Mutex::new(VecDeque::with_capacity(10000)),
//             now_token_price: Mutex::new(INIT_PRICE),
//             now_token: Arc::new(Mutex::new((Pubkey::new_unique(), INIT_PRICE))),
//             buyed: Mutex::new(Vec::new()),
//             keypair: Keypair::from_base58_string(&PRIVATE_KEY),
//         })
//     }

//     pub async fn run(self: Arc<Self>) -> Result<()> {
//         // 获取grpc交易流
//         let grpc_url = GRPC.to_string();
//         let grpc = GrpcClient::new(grpc_url);
//         let mut stream = grpc
//             .subscribe_transaction(
//                 vec![PUMPFUN_PROGRAM_ID.to_string()],
//                 // vec!["5pYtgeoH9axGAxZnTUdnRyNS6UbcKmikxD1FWUKupump".to_string()],
//                 vec![],
//                 vec![],
//                 yellowstone_grpc_proto::geyser::CommitmentLevel::Confirmed,
//             )
//             .await?;

//         // 阻塞获取交易信息
//         while let Some(Ok(sub)) = stream.next().await {
//             if let Some(update) = sub.update_oneof {
//                 match update {
//                     UpdateOneof::Transaction(sub_tx) => {
//                         if let Some(tx_info) = sub_tx.transaction {
//                             let tx = convert_to_encoded_tx(tx_info)?;

//                             // 分析交易
//                             if let Some(meta) = tx.meta {
//                                 // 维护交易接收队列
//                                 if meta.status.is_ok() {
//                                     if let Some(decoded) = tx.transaction.decode() {
//                                         let mut locked = self.recv_tx_list.lock().await;
//                                         locked.push_back(decoded.signatures[0]);
//                                     }
//                                 }

//                                 // 维护token info以及当前代币价格
//                                 let buy_and_reason = self.clone().update_cache(meta).await?;

//                                 if let Some(_buy_and_reason) = buy_and_reason {
//                                     // 只购买pumpfun
//                                     if _buy_and_reason.mint.to_string().ends_with("pump") {
//                                         // 配置信息
//                                         let config = match _buy_and_reason.reason {
//                                             Reason::USUAL => self.usual_config,
//                                             Reason::WHITE => self.white_config,
//                                         };

//                                         // 交易串行锁
//                                         let tx_lock = self.transaction_lock.clone();
//                                         let self_clone = self.clone();

//                                         // 分析是否购买过
//                                         let can_buy = {
//                                             let locked = self_clone.token_info.lock().await;
//                                             if locked.contains_key(&_buy_and_reason.mint) {
//                                                 let mut locked = self_clone.buyed.lock().await;
//                                                 // 已购买，跳过
//                                                 if locked.contains(&_buy_and_reason.mint) {
//                                                     false
//                                                 } else {
//                                                     locked.push(_buy_and_reason.mint);
//                                                     true
//                                                 }
//                                             } else {
//                                                 false
//                                             }
//                                         };

//                                         if can_buy {
//                                             // 更新now token
//                                             {
//                                                 let mut locked = self_clone.now_token.lock().await;
//                                                 (*locked).0 = _buy_and_reason.mint;
//                                             }

//                                             // 开启线程管理买入卖出
//                                             tokio::spawn(async move {
//                                                 // 交易锁
//                                                 let _guard = tx_lock.lock().await;
//                                                 info!("触发购买 {:?}", _buy_and_reason);
//                                                 // 管理买入卖出
//                                                 match self_clone
//                                                     .manage(&_buy_and_reason.mint, config)
//                                                     .await
//                                                 {
//                                                     Ok(sig) => {
//                                                         info!("卖出交易哈希：{:?}", sig);
//                                                     }
//                                                     Err(err) => {
//                                                         error!("{:?}", err);
//                                                         if err.to_string().contains("卖出") {
//                                                             let _guard = tx_lock.lock().await;
//                                                         }
//                                                     }
//                                                 }
//                                             });
//                                         }
//                                     }
//                                 }
//                             }
//                         }
//                     }
//                     _ => {}
//                 }
//             }
//         }
//         Ok(())
//     }

//     async fn update_cache(
//         self: Arc<Self>,
//         meta: UiTransactionStatusMeta,
//     ) -> Result<Option<BuyAndReason>> {
//         if let OptionSerializer::Some(inner_ixs) = meta.inner_instructions {
//             self.check_instruction(inner_ixs, meta.post_token_balances)
//                 .await
//         } else {
//             Ok(None)
//         }
//     }

//     async fn check_instruction(
//         self: Arc<Self>,
//         inner_ixs: Vec<UiInnerInstructions>,
//         post_token_balances: OptionSerializer<Vec<UiTransactionTokenBalance>>,
//     ) -> Result<Option<BuyAndReason>> {
//         let mut buy_and_reason: Option<BuyAndReason> = None;
//         // 更新所有token的余额
//         if let OptionSerializer::Some(post_token_balance) = post_token_balances {
//             let mut locked = self.token_info.lock().await;
//             for user_balance in &post_token_balance {
//                 let token_mint = user_balance.mint.parse()?;
//                 if let Some(token_info) = locked.get_mut(&token_mint) {
//                     if let OptionSerializer::Some(owner) = &user_balance.owner {
//                         let balance = user_balance.ui_token_amount.amount.parse::<u64>()?;
//                         token_info.balances.insert(owner.to_string(), balance);
//                     }
//                 }
//             }
//         }

//         for inner in inner_ixs {
//             for ix in inner.instructions {
//                 if let Ok(target_event) = TargetEvent::try_from(ix) {
//                     match target_event {
//                         TargetEvent::PumpfunBuy(buy) => {
//                             // 基本数据
//                             let sol_reserves = buy.virtual_sol_reserves;
//                             let token_reserves = buy.virtual_token_reserves;
//                             let price = cal_pumpfun_price(sol_reserves, token_reserves);

//                             // 更新数据到token info
//                             let mut locked = self.token_info.lock().await;

//                             // 更新数据到当前代币以及价格
//                             {
//                                 let mut locked = self.now_token.lock().await;
//                                 if buy.mint.eq(&locked.0) {
//                                     (*locked).1 = price;
//                                     info!("当前购买的代币 {:?} 价格为 {:?}", buy.mint, price);
//                                 }
//                             }

//                             // 分析是否购买
//                             let price_change_percent = (price - INIT_PRICE) / INIT_PRICE;
//                             if price_change_percent > *PRICE_INCREASE_BUY_LOWER
//                                 && price_change_percent < *PRICE_INCREASE_BUY_UPPER
//                             {
//                                 buy_and_reason = Some(BuyAndReason {
//                                     mint: buy.mint,
//                                     reason: crate::types::Reason::USUAL,
//                                 });
//                             }
//                         }

//                         TargetEvent::PumpfunSell(sell) => {
//                             // 基本数据
//                             let sol_reserves = sell.virtual_sol_reserves;
//                             let token_reserves = sell.virtual_token_reserves;
//                             let price = cal_pumpfun_price(sol_reserves, token_reserves);

//                             // 更新数据到token info
//                             let mut locked = self.token_info.lock().await;

//                             // 更新数据到当前购买
//                             {
//                                 let mut locked = self.now_token.lock().await;
//                                 if sell.mint.eq(&locked.0) {
//                                     (*locked).1 = price;
//                                     info!("当前购买的代币 {:?} 价格为 {:?}", sell.mint, price);
//                                 }
//                             }
//                         }

//                         TargetEvent::PumpfunCreate(create) => {
//                             let mint_str = create.mint.to_string();

//                             // 过滤条件
//                             if !mint_str.ends_with("pump") || self.black_list.contains(&create.user)
//                             {
//                                 continue;
//                             }

//                             // 更新数据到token info
//                             let mut token_info = TokenInfo::default();
//                             token_info.bonding_curve = create.bonding_curve.to_string();
//                             token_info.dev = create.user.to_string();
//                             token_info.create_timestamp = timestamp();
//                             {
//                                 let mut locked = self.token_info.lock().await;
//                                 locked.insert(create.mint, token_info);
//                             }

//                             // 白名单触发购买
//                             if self.white_list.contains(&create.user) {
//                                 buy_and_reason = Some(BuyAndReason {
//                                     mint: create.mint,
//                                     reason: crate::types::Reason::WHITE,
//                                 });
//                             }

//                             // tg或tw触发购买
//                             // if let Ok(res) = have_tg_or_x(self.http.clone(), &mint_str).await {
//                             //     if res {
//                             //         buy_and_reason = Some(BuyAndReason {
//                             //             mint: create.mint,
//                             //             reason: crate::types::Reason::USUAL,
//                             //             token_info: token_info.clone(),
//                             //         });
//                             //     }
//                             // }
//                         }

//                         TargetEvent::PumpfunComplete(complete) => {
//                             // complete则删除代币
//                             let mut locked = self.token_info.lock().await;
//                             locked.remove(&complete.mint);
//                             continue;
//                         }
//                     }
//                 }
//             }
//         }

//         Ok(buy_and_reason)
//     }

//     async fn manage(self: Arc<Self>, mint: &Pubkey, config: UserConfig) -> Result<Signature> {
//         let owner = self.keypair.pubkey().to_string();
//         // 1. 创建买入交易
//         let (bonding_curve, price) = {
//             let locked = self.token_info.lock().await;
//             let token_info = locked.get(mint).unwrap();
//             if token_info.bonding_curve != "" {
//                 (token_info.bonding_curve.parse()?, token_info.price)
//             } else {
//                 (find_bonding_curve(mint), token_info.price)
//             }
//         };

//         let buy_tx = create_buy_transaction(
//             &bonding_curve,
//             price,
//             mint,
//             &self.keypair,
//             config.buy_amount,
//             config.slippage_bps,
//             config.use_jito,
//             config.jito_tip,
//             self.rpc.get_latest_blockhash().await?,
//         );

//         // 2. 发送交易并获取签名
//         let buy_sig = send_transaction(
//             &self.rpc,
//             &self.jito_sdk,
//             &buy_tx,
//             config.use_jito,
//             config.max_retries,
//         )
//         .await
//         .context("发送买入交易失败")?;

//         // 3. 等待买入确认
//         let end_time = timestamp() + 24_000;
//         let mut buy_success = false;
//         while timestamp() < end_time {
//             {
//                 let locked = self.recv_tx_list.lock().await;
//                 if locked.contains(&buy_sig) {
//                     info!(
//                         "-------------------------------mint {:?} 买入成功-------------------------------",
//                         mint
//                     );
//                     info!("买入交易哈希：{:?}", buy_sig);
//                     buy_success = true;
//                     break;
//                 }
//             }
//             tokio::time::sleep(Duration::from_millis(400)).await;
//         }

//         let token_balance = if buy_success {
//             let locked = self.token_info.lock().await;
//             let token_info = locked.get(mint).unwrap();
//             *token_info.balances.get(&owner).unwrap()
//         } else {
//             return Err(anyhow!(
//                 ">>>>>>>>>>>>>>>>>>>>>>>代币 {:?} 买入失败！！！<<<<<<<<<<<<<<<<<<<<<<",
//                 mint
//             ));
//         };

//         // 5. 监控价格变化
//         let end_time = timestamp() + config.max_hold_time;

//         while timestamp() < end_time {
//             let price = self.get_price().await;
//             let change = (price - INIT_PRICE) / INIT_PRICE;
//             info!("代币 {:?} 价格变化 {:?}", mint, change);
//             if change <= config.decrease_sell || change >= config.increase_sell {
//                 break;
//             }
//             tokio::time::sleep(Duration::from_millis(400)).await;
//         }

//         let current_price = self.get_price().await;

//         // 6. 创建并发送卖出交易
//         let sell_tx = create_sell_transaction(
//             &bonding_curve,
//             current_price,
//             mint,
//             &self.keypair,
//             token_balance,
//             config.slippage_bps,
//             config.use_jito,
//             config.jito_tip,
//             self.rpc.get_latest_blockhash().await?,
//         )
//         .context("无法创建卖出交易")?;

//         let sell_sig = send_transaction(
//             &self.rpc,
//             &self.jito_sdk,
//             &sell_tx,
//             config.use_jito,
//             config.max_retries,
//         )
//         .await
//         .context("卖出失败！！！")?;

//         // 直到卖出为止
//         Ok(self
//             .until_sell(
//                 &bonding_curve,
//                 mint,
//                 token_balance,
//                 config,
//                 sell_sig,
//                 40_000,
//             )
//             .await
//             .unwrap())
//     }

//     async fn until_sell(
//         self: Arc<Self>,
//         bonding_curve: &Pubkey,
//         mint: &Pubkey,
//         token_balance: u64,
//         config: UserConfig,
//         sig: Signature,
//         time_out: u64,
//     ) -> Result<Signature> {
//         // 等待一段时间
//         while timestamp() < timestamp() + time_out {
//             {
//                 let locked = self.recv_tx_list.lock().await;
//                 if locked.contains(&sig) {
//                     return Ok(sig);
//                 }
//             }
//             tokio::time::sleep(Duration::from_millis(400)).await;
//         }

//         // 没有卖出，动态滑点，直到卖出为止
//         let slippage = config.slippage_bps;
//         loop {
//             let current_price = self.get_price().await;
//             let sell_tx = create_sell_transaction(
//                 &bonding_curve,
//                 current_price,
//                 mint,
//                 &self.keypair,
//                 token_balance,
//                 slippage * 1.1,
//                 config.use_jito,
//                 config.jito_tip,
//                 self.rpc.get_latest_blockhash().await?,
//             )
//             .context("无法创建卖出交易")?;
//             let sell_sig = send_transaction(
//                 &self.rpc,
//                 &self.jito_sdk,
//                 &sell_tx,
//                 config.use_jito,
//                 config.max_retries,
//             )
//             .await
//             .context("卖出失败！！！")?;

//             while timestamp() < time_out {
//                 {
//                     let locked = self.recv_tx_list.lock().await;
//                     if locked.contains(&sell_sig) {
//                         return Ok(sell_sig);
//                     }
//                 }
//                 tokio::time::sleep(Duration::from_millis(400)).await;
//             }
//         }
//     }

//     async fn get_price(&self) -> f32 {
//         let locked = self.now_token_price.lock().await;
//         *locked
//     }
// }

// async fn send_transaction(
//     rpc: &RpcClient,
//     jito_sdk: &JitoJsonRpcSDK,
//     transaction: &Transaction,
//     use_jito: bool,
//     max_retries: u8,
// ) -> Result<Signature> {
//     if use_jito {
//         send_txn_with_retry(jito_sdk, transaction.clone(), max_retries)
//             .await
//             .context("Jito transaction failed")
//     } else {
//         rpc.send_transaction_with_config(
//             transaction,
//             RpcSendTransactionConfig {
//                 preflight_commitment: Some(
//                     solana_sdk::commitment_config::CommitmentLevel::Confirmed,
//                 ),
//                 ..Default::default()
//             },
//         )
//         .await
//         .context("RPC transaction failed")
//     }
// }
