use solana_sdk::{
    compute_budget::ComputeBudgetInstruction, hash::Hash, pubkey::Pubkey, signature::Keypair,
    signer::Signer, system_instruction, timing::timestamp, transaction::Transaction,
};
use spl_associated_token_account::{
    get_associated_token_address, get_associated_token_address_with_program_id,
    instruction::create_associated_token_account_idempotent,
};
use spl_token::{instruction::close_account, ui_amount_to_amount};
use tracing::info;

use crate::{constants::*, jito::get_tip_account};
use anyhow::Result;
use solana_program::instruction::{AccountMeta, Instruction};

pub fn buy_amount_out_ix(
    mint: &Pubkey,
    bonding_curve: &Pubkey,
    associated_bonding_curve: &Pubkey,
    wallet: &Pubkey,
    associated_token_account: &Pubkey,
    amount_out: u64,
    max_amount_in_sol: u64,
) -> Instruction {
    let accounts = vec![
        AccountMeta::new_readonly(PUMPFUN_GLOBAL, false),
        AccountMeta::new(PUMPFUN_FEE_RECIPIENT, false),
        AccountMeta::new_readonly(*mint, false),
        AccountMeta::new(*bonding_curve, false),
        AccountMeta::new(*associated_bonding_curve, false),
        AccountMeta::new(*associated_token_account, false),
        AccountMeta::new(*wallet, true),
        AccountMeta::new_readonly(solana_program::system_program::id(), false),
        AccountMeta::new_readonly(TOKEN_PROGRAM_ID, false),
        AccountMeta::new_readonly(SYSTEM_RENT_PROGRAM_ID, false),
        AccountMeta::new_readonly(EVENT_AUTHORITY, false),
        AccountMeta::new_readonly(PUMPFUN_PROGRAM_ID, false),
    ];

    let mut data: Vec<u8> = Vec::new();
    data.extend_from_slice(&[0x66, 0x06, 0x3d, 0x12, 0x01, 0xda, 0xeb, 0xea]);
    data.extend_from_slice(&amount_out.to_le_bytes());
    data.extend_from_slice(&max_amount_in_sol.to_le_bytes());

    Instruction {
        program_id: PUMPFUN_PROGRAM_ID,
        accounts,
        data,
    }
}

pub fn sell_amount_in_ix(
    mint: &Pubkey,
    bonding_curve: &Pubkey,
    associated_bonding_curve: &Pubkey,
    wallet: &Pubkey,
    associated_token_account: &Pubkey,
    amount_in: u64,
    min_amount_out_sol: u64,
) -> Instruction {
    let accounts = vec![
        AccountMeta::new_readonly(PUMPFUN_GLOBAL, false),
        AccountMeta::new(PUMPFUN_FEE_RECIPIENT, false),
        AccountMeta::new_readonly(*mint, false),
        AccountMeta::new(*bonding_curve, false),
        AccountMeta::new(*associated_bonding_curve, false),
        AccountMeta::new(*associated_token_account, false),
        AccountMeta::new(*wallet, true),
        AccountMeta::new_readonly(solana_program::system_program::id(), false),
        AccountMeta::new_readonly(ASSOC_TOKEN_ACC_PROGRAM_ID, false),
        AccountMeta::new_readonly(TOKEN_PROGRAM_ID, false),
        AccountMeta::new_readonly(EVENT_AUTHORITY, false),
        AccountMeta::new_readonly(PUMPFUN_PROGRAM_ID, false),
    ];

    let mut data: Vec<u8> = Vec::new();
    // 33e685a4017f83ad
    data.extend_from_slice(&[0x33, 0xe6, 0x85, 0xa4, 0x01, 0x7f, 0x83, 0xad]);
    data.extend_from_slice(&amount_in.to_le_bytes());
    data.extend_from_slice(&min_amount_out_sol.to_le_bytes());

    Instruction {
        program_id: PUMPFUN_PROGRAM_ID,
        accounts,
        data,
    }
}

pub fn create_buy_transaction(
    bonding_curve: &Pubkey,
    price: f32,
    mint: &Pubkey,
    keypair: &Keypair,
    amount_in_sol: u64,
    slippage_bps: f64,
    use_jito: bool,
    jito_tip: f64,
    recent_block_hash: Hash,
) -> Transaction {
    let start = timestamp();

    let owner = keypair.pubkey();
    let amount_out = (amount_in_sol as f32 / price / 1_000.0) as u64;
    let max_amount_in_sol = (amount_in_sol as f64 * (10000.0 + slippage_bps) / 10000.0) as u64;

    let mut ixs: Vec<Instruction> = Vec::new();

    // 不使用jito才给优先费
    if !use_jito {
        let modify_compute_units = ComputeBudgetInstruction::set_compute_unit_limit(*UNIT_LIMIT);
        let add_priority_fee = ComputeBudgetInstruction::set_compute_unit_price(*UNIT_PRICE);
        ixs.insert(0, modify_compute_units);
        ixs.insert(1, add_priority_fee);
    }

    let create_ata_ix =
        create_associated_token_account_idempotent(&owner, &owner, mint, &spl_token::id());

    ixs.push(create_ata_ix.clone());
    let token_ata = create_ata_ix.accounts[1].pubkey;

    let curve_ata = get_associated_token_address(&bonding_curve, mint);
    ixs.push(buy_amount_out_ix(
        mint,
        &bonding_curve,
        &curve_ata,
        &owner,
        &token_ata,
        amount_out,
        max_amount_in_sol,
    ));

    if use_jito {
        let tip_account = get_tip_account().unwrap();
        let tip_lamports = ui_amount_to_amount(jito_tip, spl_token::native_mint::DECIMALS);
        ixs.push(system_instruction::transfer(
            &owner,
            &tip_account,
            tip_lamports,
        ));
    }

    let tx = Transaction::new_signed_with_payer(
        &ixs.to_vec(),
        Some(&owner),
        &[&keypair],
        recent_block_hash,
    );
    let end = timestamp();
    info!(
        "构建一笔买入交易花费时间 {:?}",
        (end - start) as f32 / 1000.0
    );
    tx
}

pub fn create_sell_transaction(
    bonding_curve: &Pubkey,
    price: f32,
    mint: &Pubkey,
    keypair: &Keypair,
    amount_in_token: u64,
    slippage_bps: f64,
    use_jito: bool,
    jito_tip: f64,
    recent_block_hash: Hash,
) -> Result<Transaction> {
    let start = timestamp();
    let owner = keypair.pubkey();

    let amount_out_sol = (amount_in_token as f32 * price * 1000.0) as u64;
    let min_amount_out_sol = (amount_out_sol as f64 * (10000.0 - slippage_bps) / 10000.0) as u64;

    let mut ixs: Vec<Instruction> = Vec::new();

    if !use_jito {
        let modify_compute_units = ComputeBudgetInstruction::set_compute_unit_limit(*UNIT_LIMIT);
        let add_priority_fee = ComputeBudgetInstruction::set_compute_unit_price(*UNIT_PRICE);
        ixs.insert(0, modify_compute_units);
        ixs.insert(1, add_priority_fee);
    }

    let token_ata = get_associated_token_address_with_program_id(&owner, mint, &spl_token::id());

    ixs.push(sell_amount_in_ix(
        mint,
        &bonding_curve,
        &get_associated_token_address(bonding_curve, mint),
        &owner,
        &token_ata,
        amount_in_token,
        min_amount_out_sol,
    ));

    if use_jito {
        let tip_account = get_tip_account().unwrap();
        let tip_lamports = ui_amount_to_amount(jito_tip, spl_token::native_mint::DECIMALS);
        ixs.push(system_instruction::transfer(
            &owner,
            &tip_account,
            tip_lamports,
        ));
    }

    ixs.push(close_account(
        &spl_token::id(),
        &token_ata,
        &owner,
        &owner,
        &[], // no rent account
    )?);

    let tx = Transaction::new_signed_with_payer(
        &ixs.to_vec(),
        Some(&owner),
        &[&keypair],
        recent_block_hash,
    );

    let end = timestamp();
    info!(
        "构建卖出一笔交易花费时间 {:?}",
        (end - start) as f32 / 1000.0
    );
    Ok(tx)
}
