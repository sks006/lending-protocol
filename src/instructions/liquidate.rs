use anchor_lang::prelude::*;
use anchor_spl::associated_token::AssociatedToken;
use anchor_spl::token_interface::{ self, Mint, TokenAccount, TokenInterface, TransferChecked };
use pyth_solana_receiver_sdk::price_update::{get_feed_id_from_hex, PriceUpdateV2};
use crate::constants::{MAXIMUM_AGE, SOL_USD_FEED_ID, USDC_USD_FEED_ID};
use crate::state::*;
use crate::error::ErrorCode;

#[derive(Accounts)]
pub struct Liquidate<'info> {
    #[account(mut)]
    pub liquidator: Signer<'info>,
    pub price_update: Account<'info, PriceUpdateV2>,
    pub collateral_mint: InterfaceAccount<'info, Mint>,
    pub borrowed_mint: InterfaceAccount<'info, Mint>,
    /// CHECK: The owner pubkey of the user being liquidated, used to derive the PDA.
    pub target_user_owner: UncheckedAccount<'info>,
    #[account(
        mut, 
        seeds = [collateral_mint.key().as_ref()],
        bump,
    )]  
    pub collateral_bank: Account<'info, Bank>,
    #[account(
        mut, 
        seeds = [b"treasury", collateral_mint.key().as_ref()],
        bump, 
    )]  
    pub collateral_bank_token_account: InterfaceAccount<'info, TokenAccount>,
    #[account(
        mut, 
        seeds = [borrowed_mint.key().as_ref()],
        bump,
    )]  
    pub borrowed_bank: Account<'info, Bank>,
    #[account(
        mut, 
        seeds = [b"treasury", borrowed_mint.key().as_ref()],
        bump, 
    )]  
    pub borrowed_bank_token_account: InterfaceAccount<'info, TokenAccount>,
    // FIX: Derive target_user PDA from the target user's owner pubkey, not the liquidator's.
    #[account(
        mut,
        seeds = [target_user_owner.key().as_ref()],
        bump,
    )]  
    pub target_user: Account<'info, User>,
    #[account( 
        init_if_needed, 
        payer = liquidator,
        associated_token::mint = collateral_mint, 
        associated_token::authority = liquidator,
        associated_token::token_program = token_program,
    )]
    pub liquidator_collateral_token_account: InterfaceAccount<'info, TokenAccount>, 
    #[account( 
        init_if_needed, 
        payer = liquidator,
        associated_token::mint = borrowed_mint, 
        associated_token::authority = liquidator,
        associated_token::token_program = token_program,
    )]
    pub liquidator_borrowed_token_account: InterfaceAccount<'info, TokenAccount>, 
    pub token_program: Interface<'info, TokenInterface>,
    pub associated_token_program: Program<'info, AssociatedToken>,
    pub system_program: Program<'info, System>,
}

pub fn process_liquidate(ctx: Context<Liquidate>) -> Result<()> { 
    let collateral_bank = &mut ctx.accounts.collateral_bank;
    let borrowed_bank = &mut ctx.accounts.borrowed_bank;
    let user = &mut ctx.accounts.target_user;
    let price_update = &mut ctx.accounts.price_update;

    let sol_feed_id = get_feed_id_from_hex(SOL_USD_FEED_ID)?; 
    let usdc_feed_id = get_feed_id_from_hex(USDC_USD_FEED_ID)?;

    let sol_price = price_update.get_price_no_older_than(&Clock::get()?, MAXIMUM_AGE, &sol_feed_id)?;
    let usdc_price = price_update.get_price_no_older_than(&Clock::get()?, MAXIMUM_AGE, &usdc_feed_id)?;

    // FIX: Use u128 for intermediate multiplication to avoid overflow.
    // total_collateral and total_borrowed are in price units (Price * Tokens).
    let total_collateral = (sol_price.price as u128)
        .checked_mul(user.deposited_sol as u128).unwrap()
        .checked_add(
            (usdc_price.price as u128).checked_mul(user.deposited_usdc as u128).unwrap()
        ).unwrap();

    let total_borrowed = (sol_price.price as u128)
        .checked_mul(user.borrowed_sol as u128).unwrap()
        .checked_add(
            (usdc_price.price as u128).checked_mul(user.borrowed_usdc as u128).unwrap()
        ).unwrap();

    if total_borrowed == 0 {
        return Err(ErrorCode::NotUndercollateralized.into());
    }

    // health_factor = (total_collateral * liquidation_threshold) / total_borrowed
    // If health_factor < 100, the position is undercollateralized.
    let health_factor = total_collateral
        .checked_mul(collateral_bank.liquidation_threshold as u128).unwrap()
        .checked_div(total_borrowed).unwrap();

    if health_factor >= 100 {
        return Err(ErrorCode::NotUndercollateralized.into());
    }

    // Calculate how much of the borrowed asset the liquidator will repay (close factor %).
    let borrowed_amount = if ctx.accounts.borrowed_mint.key() == user.usdc_address {
        user.borrowed_usdc
    } else {
        user.borrowed_sol
    };

    let liquidation_amount = borrowed_amount
        .checked_mul(collateral_bank.liquidation_close_factor).unwrap()
        .checked_div(100).unwrap();

    // Liquidator repays the borrowed amount back to the bank.
    let transfer_to_bank = TransferChecked {
        from: ctx.accounts.liquidator_borrowed_token_account.to_account_info(),
        mint: ctx.accounts.borrowed_mint.to_account_info(),
        to: ctx.accounts.borrowed_bank_token_account.to_account_info(),
        authority: ctx.accounts.liquidator.to_account_info(),
    };

    let cpi_program = ctx.accounts.token_program.to_account_info();
    let cpi_ctx_to_bank = CpiContext::new(cpi_program.clone(), transfer_to_bank);
    let decimals = ctx.accounts.borrowed_mint.decimals;

    token_interface::transfer_checked(cpi_ctx_to_bank, liquidation_amount, decimals)?;

    // FIX: Use u128 for price math to avoid overflow, then convert back to u64.
    let borrowed_price = if ctx.accounts.borrowed_mint.key() == user.usdc_address {
        usdc_price.price as u128
    } else {
        sol_price.price as u128
    };
    let collateral_price = if ctx.accounts.collateral_mint.key() == user.usdc_address {
        usdc_price.price as u128
    } else {
        sol_price.price as u128
    };

    // collateral_to_transfer = (liquidation_amount * borrowed_price * (100 + bonus)) / (collateral_price * 100)
    let debt_repaid_value = (liquidation_amount as u128).checked_mul(borrowed_price).unwrap();
    let collateral_to_transfer = debt_repaid_value
        .checked_mul(100 + collateral_bank.liquidation_bonus as u128).unwrap()
        .checked_div(collateral_price).unwrap()
        .checked_div(100).unwrap() as u64;

    // Transfer collateral to the liquidator from the collateral bank.
    let transfer_to_liquidator = TransferChecked {
        from: ctx.accounts.collateral_bank_token_account.to_account_info(),
        mint: ctx.accounts.collateral_mint.to_account_info(),
        to: ctx.accounts.liquidator_collateral_token_account.to_account_info(),
        authority: ctx.accounts.collateral_bank_token_account.to_account_info(),
    };

    let mint_key = ctx.accounts.collateral_mint.key();
    let signer_seeds: &[&[&[u8]]] = &[
        &[
            b"treasury",
            mint_key.as_ref(),
            &[ctx.bumps.collateral_bank_token_account],
        ],
    ];
    let cpi_ctx_to_liquidator = CpiContext::new(cpi_program.clone(), transfer_to_liquidator)
        .with_signer(signer_seeds);
    let collateral_decimals = ctx.accounts.collateral_mint.decimals;
    token_interface::transfer_checked(cpi_ctx_to_liquidator, collateral_to_transfer, collateral_decimals)?;

    // Update borrowed state: reduce user's debt and shares.
    if ctx.accounts.borrowed_mint.key() == user.usdc_address {
        let shares_reduced = if user.borrowed_usdc == 0 { 0 } else {
            user.borrowed_usdc_shares
                .checked_mul(liquidation_amount).unwrap()
                .checked_div(user.borrowed_usdc).unwrap()
        };
        user.borrowed_usdc -= liquidation_amount;
        user.borrowed_usdc_shares -= shares_reduced;
        borrowed_bank.total_borrowed -= liquidation_amount;
        borrowed_bank.total_borrowed_shares -= shares_reduced;
    } else {
        let shares_reduced = if user.borrowed_sol == 0 { 0 } else {
            user.borrowed_sol_shares
                .checked_mul(liquidation_amount).unwrap()
                .checked_div(user.borrowed_sol).unwrap()
        };
        user.borrowed_sol -= liquidation_amount;
        user.borrowed_sol_shares -= shares_reduced;
        borrowed_bank.total_borrowed -= liquidation_amount;
        borrowed_bank.total_borrowed_shares -= shares_reduced;
    }

    // Update collateral state: reduce user's deposit and shares.
    if ctx.accounts.collateral_mint.key() == user.usdc_address {
        let shares_reduced = if user.deposited_usdc == 0 { 0 } else {
            user.deposited_usdc_shares
                .checked_mul(collateral_to_transfer).unwrap()
                .checked_div(user.deposited_usdc).unwrap()
        };
        user.deposited_usdc -= collateral_to_transfer;
        user.deposited_usdc_shares -= shares_reduced;
        collateral_bank.total_deposits -= collateral_to_transfer;
        collateral_bank.total_deposit_shares -= shares_reduced;
    } else {
        let shares_reduced = if user.deposited_sol == 0 { 0 } else {
            user.deposited_sol_shares
                .checked_mul(collateral_to_transfer).unwrap()
                .checked_div(user.deposited_sol).unwrap()
        };
        user.deposited_sol -= collateral_to_transfer;
        user.deposited_sol_shares -= shares_reduced;
        collateral_bank.total_deposits -= collateral_to_transfer;
        collateral_bank.total_deposit_shares -= shares_reduced;
    }

    Ok(())
}
