# Rust Solana Challenge: Lending Protocol Fixes

This project involved debugging and stabilizing a Solana lending protocol built with the Anchor framework. Below is a comprehensive list of all architectural, logical, and dependency fixes implemented during the challenge.

## 1. Architectural & Syntax Fixes

### Duplicate Module Declarations (`src/mod.rs`)
- **Issue**: `src/mod.rs` was re-declaring `pub mod state`, `pub mod error`, etc.
- **Fix**: Deleted `src/mod.rs`. Since `lib.rs` is the crate root and already performs these declarations, having both caused duplicate module errors.

### Dependency Conflict (The "Borsh War")
- **Issue**: Conflict between `borsh 0.10.4` (Anchor 0.30.1) and `borsh 1.x` (Pyth SDK/Anchor 1.0.0).
- **Fix**: Unified the dependency stack to **Anchor 1.0.0** and **Borsh 1.5.1**, or applied a `[patch.crates-io]` to force override the Borsh version.

### The "Borsh Trait War": Why This Happens
This error is unique to the current state of the Solana ecosystem (2024/2025). 

- **Technical Incompatibility**: In Rust, a trait defined in `borsh v0.10` is **not the same** as the same trait in `borsh v1.6`, even if they have the same name and fields. 
- **The Ecosystem Split**: 
    - Most long-standing Solana libraries (like `solana-program v1.x`) are still pinned to **Borsh 0.10**. 
    - The new **Anchor 1.0.0** and **Pyth Receiver SDK** have jumped ahead to **Borsh 1.x**.
- **The Deadlock**: When you use `PriceUpdateV2` from the Pyth SDK inside an Anchor `Account` struct, the compiler tries to use Anchor's version of the trait on Pyth's version of the type. Since they are from different major versions of the `borsh` crate, the compiler sees them as completely "Unsatisfied Trait Bounds."

**Can we fix it?** 
Not without choosing a side. You must either:
1.  **Stay Legacy**: Use only crates that follow the `solana-program 1.x` / `anchor 0.30` / `borsh 0.10` path.
2.  **Go Modern**: Move everything to `v1.0.0`. 

Mixing them will results in the `E0277` trait bound error shown in the build logs.

---

## 2. Instruction Logic Fixes

### `repay.rs` — Shares Calculation Bug
- **Old Logic**: `amount.checked_div(bank.total_borrowed)` → Integer division truncated to 0 whenever `amount < total_borrowed`, meaning shares were never reduced.
- **Fixed Logic**: `(amount * total_borrowed_shares) / total_borrowed` — Implemented the correct proportional shares formula.

### `withdraw.rs` — Math & State Bugs
- **Floating Point Removal**: Removed `f64` usage for shares math. Floats are non-deterministic and can cause on-chain panics. Replaced with integer math: `(amount * total_deposit_shares) / total_deposits`.
- **Field Update Fix**: Corrected a bug where it was subtracting `shares_to_remove` from token amount fields instead of share fields.

### `borrow.rs` — SDK & Asset Logic
- **Unused Imports**: Removed `use std::f32::consts::E` (incompatible with BPF targets).
- **Collateral Asset Mismatch**: Fixed a bug where a USDC borrow was incorrectly valued against USDC collateral instead of the user's SOL deposits (cross-collateralization).
- **Correct Cap Check**: Switched from `liquidation_threshold` to `max_ltv` for gating new borrows.

### `liquidate.rs` — Safety & Overflow Protection
- **PDA Seed Validation**: Added missing `seeds = [...]` to the `target_user` account. This ensures Anchor properly verifies the account is the correct user PDA.
- **Overflow Protection**: Pyth prices are scaled by $10^{10}$. Changed intermediate price/asset calculations from `u64` to `u128` to prevent overflows.
- **Division-by-Zero Guard**: Added checks to ensure `user.borrowed_X != 0` before reduction to prevent panics during liquidation.

---

## 3. Project Management & Git Workflow

For this project, a **Rebase** workflow is preferred to maintain a clean, linear history, which is essential for auditability in DeFi protocols.

### Rebase Workflow
```bash
git checkout dev
git rebase master
git checkout master
git merge dev --ff-only
git push origin master
```

### Communication Principles
- **Clarity first**: Avoid making assumptions about unmentioned components (e.g., Bridges/Oracles) until explicitly discussed.
- **Precision**: Professionalism in DeFi requires exact terminology and direct responses to technical challenges.

---
👏 👍 😊
