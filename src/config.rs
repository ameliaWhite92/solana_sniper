use std::env;

use anyhow::Result;

#[derive(Debug, Copy, Clone, Default)]
pub struct UserConfig {
    pub buy_amount: u64,
    pub slippage_bps: f64,
    pub use_jito: bool,
    pub tip: f64,
    pub max_retries: u8,
    pub max_hold_time: u64,

    pub decrease_sell: f32,
    pub increase_sell: f32,
}

impl UserConfig {
    /// 从环境变量初始化 UserConfig
    /// Initialize UserConfig from environment variables
    pub fn from_env() -> Result<Self> {
        let buy_amount = env::var("BUY_AMOUNT")?.parse::<u64>().unwrap_or_default();
        let slippage_bps = env::var("SLIPPAGE_BPS")?.parse::<f64>().unwrap_or_default();
        let use_jito = env::var("USE_JITO")?.parse::<bool>().unwrap_or_default();
        let tip = env::var("TIP")?.parse::<f64>().unwrap_or_default();
        let max_retries = env::var("MAX_RETRIES")?.parse::<u8>().unwrap_or(3);
        let max_hold_time = env::var("MAX_HOLD_TIME")?
            .parse::<u64>()
            .unwrap_or_default();
        let decrease_sell = env::var("DECREASE_SELL")?
            .parse::<f32>()
            .unwrap_or_default();
        let increase_sell = env::var("INCREASE_SELL")?
            .parse::<f32>()
            .unwrap_or_default();

        Ok(Self {
            buy_amount,
            slippage_bps,
            use_jito,
            tip,
            max_retries,
            max_hold_time,
            decrease_sell,
            increase_sell,
        })
    }

    pub fn from_env_with_prefix(prefix: &str) -> Result<Self> {
        let buy_amount = env::var(format!("{prefix}_BUY_AMOUNT"))?
            .parse::<u64>()
            .unwrap_or_default();
        let slippage_bps = env::var(format!("{prefix}_SLIPPAGE_BPS"))?
            .parse::<f64>()
            .unwrap_or_default();
        let use_jito = env::var(format!("{prefix}_USE_JITO"))?
            .parse::<bool>()
            .unwrap_or_default();
        let tip = env::var(format!("{prefix}_TIP"))?
            .parse::<f64>()
            .unwrap_or_default();
        let max_retries = env::var(format!("{prefix}_MAX_RETRIES"))?
            .parse::<u8>()
            .unwrap_or(3);
        let max_hold_time = env::var(format!("{prefix}_MAX_HOLD_TIME"))?
            .parse::<u64>()
            .unwrap_or_default();
        let decrease_sell = env::var(format!("{prefix}_DECREASE_SELL"))?
            .parse::<f32>()
            .unwrap_or_default();
        let increase_sell = env::var(format!("{prefix}_INCREASE_SELL"))?
            .parse::<f32>()
            .unwrap_or_default();

        Ok(Self {
            buy_amount,
            slippage_bps,
            use_jito,
            tip,
            max_retries,
            max_hold_time,
            decrease_sell,
            increase_sell,
        })
    }
}
