use std::{str::FromStr, time::Duration};

use anyhow::{anyhow, Result};
use base64::{engine::general_purpose, Engine};
use jito_sdk_rust::JitoJsonRpcSDK;
use reqwest::Client;
use serde_json::{json, Value};
use solana_sdk::{pubkey::Pubkey, signature::Signature, transaction::Transaction};
use solana_transaction_status::{EncodedTransactionWithStatusMeta, UiTransactionEncoding};
use tracing::warn;
use yellowstone_grpc_proto::{convert_from, geyser::SubscribeUpdateTransactionInfo};

use crate::constants::PUMPFUN_PROGRAM_ID;
pub fn convert_to_encoded_tx(
    tx_info: SubscribeUpdateTransactionInfo,
) -> Result<EncodedTransactionWithStatusMeta> {
    convert_from::create_tx_with_meta(tx_info)
        .unwrap()
        .encode(UiTransactionEncoding::Base64, Some(u8::MAX), true)
        .map_err(|e| anyhow!("{}", e))
}

pub fn cal_pumpfun_price(virtual_sol_reserves: u64, virtual_token_reserves: u64) -> f32 {
    (virtual_sol_reserves as f32 / 10f32.powi(9)) / (virtual_token_reserves as f32 / 10f32.powi(6))
}

pub fn cal_pumpfun_marketcap(price: f32) -> f32 {
    price * 1_000_000_000_000.0
}

pub async fn have_tg_or_x(client: &Client, mint: &str) -> Result<bool> {
    let response = client
        .get(format!(
            "https://frontend-api.pump.fun/coins/{mint}?sync=false"
        ))
        .timeout(Duration::from_millis(300))
        .send()
        .await?;

    if response.status().is_success() {
        let data: Value = response.json().await?;
        if data.get("twitter").is_some()
            || data.get("telegram").is_some()
            || data.get("website").is_some()
        {
            return Ok(true);
        }
    }

    Ok(false)
}

pub async fn send_txn_with_retry(
    jito_sdk: &JitoJsonRpcSDK,
    txn: Transaction,
    max_retries: u8,
) -> Result<Signature> {
    let serialized_tx = general_purpose::STANDARD.encode(bincode::serialize(&txn)?);

    let params = json!({
        "tx": serialized_tx
    });

    // 发送交易
    let mut retries = 0;
    while retries < max_retries {
        match jito_sdk.send_txn(Some(params.clone()), false).await {
            Ok(resp) => match resp["result"].as_str() {
                Some(signature) => {
                    return Ok(Signature::from_str(signature)?);
                }
                None => {
                    retries += 1;
                    if let Some(mes) = resp["message"].as_str() {
                        if mes.contains("bundle contains an already processed transaction") {
                            return Ok(Signature::new_unique());
                        }
                    }
                    warn!("failed to send transaction to jito, retry");
                }
            },
            Err(e) => {
                retries += 1;
                warn!("try to send transaction to jito failed, error: {}", e);
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await
    }

    Err(anyhow!("failed to send transaction to jito after {} retries", max_retries))
}

pub fn find_bonding_curve(mint: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &["bonding-curve".as_bytes(), mint.as_ref()],
        &PUMPFUN_PROGRAM_ID,
    )
    .0
}
