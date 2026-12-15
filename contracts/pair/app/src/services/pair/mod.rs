#![allow(static_mut_refs)]

use sails_rs::gstd::services::Service as Svc;
use sails_rs::{gstd::msg, prelude::*};

mod amm_math;
mod funcs;
mod lock;
pub mod msg_tracker;
use crate::LpTokenState;
use crate::services::pair::lock::{LockCtx, LockState};
use msg_tracker::{MessageStatus, MessageTracker};
use sails_rs::cell::RefCell;
mod token_operations;
use crate::services::lp_token::LpService;

type LpExposure<'a> = <LpService<'a> as Svc>::Exposure;
pub struct PairService<'a> {
    state: &'a RefCell<State>,
    tracker: &'a RefCell<MessageTracker>,
    lp: &'a LpTokenState,
    admins: &'a RefCell<Vec<ActorId>>,
}

#[derive(Debug, Default)]
pub struct State {
    pub token0: ActorId,
    pub token1: ActorId,
    pub reserve0: U256,
    pub reserve1: U256,
    pub fee_to: ActorId,
    pub(crate) removal_fee_to: ActorId,
    pub factory_id: ActorId,
    pub k_last: U256,
    pub config: Config,
    pub lock: LockState,
    pub treasury_id: ActorId,
    pub migrated: bool,
    pub(crate) settlement: Option<funcs::DeferredSettlement>,
    pub accrued_treasury_fee0: U256,
    pub accrued_treasury_fee1: U256,
}

#[event]
#[derive(Debug, Encode, Decode, TypeInfo, ReflectHash)]
#[reflect_hash(crate = sails_rs)]
pub enum PairEvent {
    LiquidityAdded {
        user_id: ActorId,
        amount_a: U256,
        amount_b: U256,
        liquidity: U256,
    },
    Swap {
        user_id: ActorId,
        amount_in: U256,
        amount_out: U256,
        is_token0_to_token1: bool,
    },
    LiquidityRemoved {
        user_id: ActorId,
        amount_a: U256,
        amount_b: U256,
        liquidity: U256,
    },
    TreasuryFeesCollected {
        treasury_id: ActorId,
        amount_a: U256,
        amount_b: U256,
    },
    LiquidityMigrated {
        to: ActorId,
        amount0: U256,
        amount1: U256,
    },
    NoLiquidityToMigrate,
    AdminPauseChanged {
        caller: ActorId,
        paused: bool,
    },
    PausedRecovered {
        caller: ActorId,
    },
    FeeToChanged {
        caller: ActorId,
        previous: ActorId,
        current: ActorId,
    },
    TreasuryIdChanged {
        caller: ActorId,
        previous: ActorId,
        current: ActorId,
    },
    ConfigUpdated {
        caller: ActorId,
        config: Config,
    },
    AdminAdded {
        caller: ActorId,
        account: ActorId,
    },
    AdminRemoved {
        caller: ActorId,
        account: ActorId,
    },
    MessageStatusRemoved {
        caller: ActorId,
        message_id: MessageId,
    },
    TransferReconciled {
        caller: ActorId,
        root: MessageId,
        request: MessageId,
        executed: bool,
        evidence: [u8; 32],
    },
    MessageTrackerCleared {
        caller: ActorId,
    },
}

#[derive(Debug, Encode, Decode, TypeInfo, ReflectHash)]
#[reflect_hash(crate = sails_rs)]
pub enum PairError {
    NotEnoghAttachedGas,
    InsufficientLiquidity,
    Overflow,
    DeadlineExpired,
    InsufficientAmountA,
    InsufficientAmountB,
    SendFailure,
    ReplyTimeout,
    ReplyFailure,
    InsufficientLiquidityMinted,
    InsufficientAmount,
    InvariantViolation,
    ExcessiveInputAmount,
    AnotherTxInProgress,
    MessageNotFound,
    InvalidMessageStatus,
    TokenTransferFailed,
    ReplyHook,
    ZeroLiquidity,
    InsufficientLiquidityBurned,
    Unauthorized,
    NoTreasuryFees,
    NotTreasuryId,
    PoolMigrated,
    UnableToDecode,
    NotPaused,
    InvalidRecoveryState,
    InvalidAdminLock,
    InvalidConfig,
    EventError,
    TransferOutcomeUnknown,
    InvalidMigrationTarget,
    InsufficientBalance,
    InsufficientAllowance,
}

/// Config that will be used to send messages to the other programs.
#[derive(Default, Debug, Decode, Encode, TypeInfo, ReflectHash, Clone)]
#[reflect_hash(crate = sails_rs)]
pub struct Config {
    /// Gas limit for token operations. Token operations include:
    /// - Mint
    /// - Burn
    /// - TransferFrom
    gas_for_token_ops: u64,
    /// Gas to reserve for reply processing.
    gas_for_reply_deposit: u64,
    /// Timeout in blocks that current program will wait for reply from
    /// the other programs such as VFT
    reply_timeout: u32,
    gas_for_full_tx: u64,
}

// Keep the maximum compatible with the existing deployment and Vara block gas limit.
const MAX_REPLY_TIMEOUT: u32 = 1_000;
const BLOCK_GAS_LIMIT: u64 = 750_000_000_000;

impl Config {
    pub(crate) fn validate(&self) -> Result<(), PairError> {
        let reply_cost = self
            .gas_for_token_ops
            .checked_add(self.gas_for_reply_deposit)
            // Two balance and allowance checks, two pulls, one possible refund.
            .and_then(|cost| cost.checked_mul(7))
            .ok_or(PairError::InvalidConfig)?;
        if self.gas_for_token_ops == 0
            || self.gas_for_reply_deposit == 0
            || self.reply_timeout == 0
            || self.reply_timeout > MAX_REPLY_TIMEOUT
            || self.gas_for_full_tx <= reply_cost
            || self.gas_for_full_tx >= BLOCK_GAS_LIMIT
        {
            return Err(PairError::InvalidConfig);
        }
        Ok(())
    }
}

impl<'a> PairService<'a> {
    pub fn new(
        state: &'a RefCell<State>,
        tracker: &'a RefCell<MessageTracker>,
        lp: &'a LpTokenState,
        admins: &'a RefCell<Vec<ActorId>>,
    ) -> Self {
        Self {
            state,
            tracker,
            lp,
            admins,
        }
    }
    #[inline]
    pub fn with_state<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let st = self.state.borrow();
        f(&st)
    }

    #[inline]
    pub fn with_state_mut<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut st = self.state.borrow_mut();
        f(&mut st)
    }

    #[inline]
    pub fn with_tracker<R>(&self, f: impl FnOnce(&MessageTracker) -> R) -> R {
        let tr = self.tracker.borrow();
        f(&tr)
    }

    #[inline]
    pub fn with_tracker_mut<R>(&self, f: impl FnOnce(&mut MessageTracker) -> R) -> R {
        let mut tr = self.tracker.borrow_mut();
        f(&mut tr)
    }
    pub fn lp_service(&self) -> LpExposure<'_> {
        LpService::new(
            &self.lp.pause,
            &self.lp.allowances,
            &self.lp.balances,
            &self.lp.metadata,
            self.admins,
        )
        .expose(2)
    }

    pub fn is_admin(&self, account: &ActorId) -> bool {
        let admins = self.admins.borrow();
        admins.contains(account)
    }

    fn ensure_admin(&self) -> Result<(), PairError> {
        let caller = msg::source();
        if self.is_admin(&caller) {
            Ok(())
        } else {
            Err(PairError::Unauthorized)
        }
    }

    fn ensure_factory_or_admin(&self) -> Result<(), PairError> {
        let caller = msg::source();

        let is_factory = self.with_state(|st| caller == st.factory_id);
        if is_factory || self.is_admin(&caller) {
            Ok(())
        } else {
            Err(PairError::Unauthorized)
        }
    }
}

// Async errors must be returned as data. A panic would roll back lock and
// tracker changes made after the last await while leaving earlier transfers committed.
#[sails_rs::service(events = PairEvent)]
impl<'a> PairService<'a> {
    #[export]
    pub async fn add_liquidity(
        &mut self,
        amount_a_desired: U256,
        amount_b_desired: U256,
        amount_a_min: U256,
        amount_b_min: U256,
        deadline: u64,
    ) -> Result<(), PairError> {
        let event = self
            .add_liquidity_core(
                amount_a_desired,
                amount_b_desired,
                amount_a_min,
                amount_b_min,
                deadline,
            )
            .await?;
        self.emit_pair_event(event)?;
        Ok(())
    }

    /// Removes liquidity from the AMM pool
    ///
    /// # Parameters
    /// * `liquidity` - Amount of LP tokens to burn
    /// * `amount_a_min` - Minimum amount of token A to receive (slippage protection)
    /// * `amount_b_min` - Minimum amount of token B to receive (slippage protection)
    /// * `deadline` - Timestamp after which the transaction is considered invalid
    ///
    /// # Algorithm
    /// 1. Validates deadline and user's LP token balance
    /// 2. Mints accumulated protocol fees (modifies state permanently)
    /// 3. Calculates proportional amounts of tokens A and B to return
    /// 4. Validates amounts against minimum thresholds
    /// 5. Burns user's LP tokens and transfers underlying tokens back
    /// 6. Updates pool reserves
    #[export]
    pub async fn remove_liquidity(
        &mut self,
        liquidity: U256,
        amount_a_min: U256,
        amount_b_min: U256,
        deadline: u64,
    ) -> Result<(), PairError> {
        let event = self
            .remove_liquidity_core(liquidity, amount_a_min, amount_b_min, deadline)
            .await?;
        self.emit_event(event).expect("Event emission error");
        Ok(())
    }

    /// Migrates all pool liquidity and accrued treasury fees to a target address.
    ///
    /// After migration:
    /// - `reserve0`, `reserve1`, `k_last`,
    ///   `accrued_treasury_fee0`, `accrued_treasury_fee1` are reset to zero.
    ///
    /// NOTE:
    /// - Intended for final pool shutdown / migration to a new contract.
    /// - Should be callable only by an admin
    #[export]
    pub async fn migrate_all_liquidity(&mut self, target: ActorId) -> Result<(), PairError> {
        let event = self.migrate_all_liquidity_core(target).await?;
        self.emit_event(event).expect("Event emission error");
        Ok(())
    }

    /// Swaps an exact amount of input tokens for as many output tokens as possible in a single pair.
    /// Direction is specified by is_token0_to_token1 (true for token0 -> token1, false for token1 -> token0).
    /// Combines high-level swap logic with low-level swap execution for a single-contract setup.
    /// # Arguments
    /// * `amount_in` - Exact amount of input token to swap
    /// * `amount_out_min` - Minimum amount of output token expected (slippage protection)
    /// * `is_token0_to_token1` - Direction of swap (true: token0 to token1, false: token1 to token0)
    /// * `deadline` - Unix timestamp after which the transaction will revert
    #[export]
    pub async fn swap_exact_tokens_for_tokens(
        &mut self,
        amount_in: U256,
        amount_out_min: U256,
        is_token0_to_token1: bool,
        deadline: u64,
    ) -> Result<(), PairError> {
        let event = self
            .swap_exact_tokens_for_tokens_core(
                amount_in,
                amount_out_min,
                is_token0_to_token1,
                deadline,
            )
            .await?;
        self.emit_pair_event(event)?;
        Ok(())
    }

    /// Swaps as few input tokens as possible for an exact amount of output tokens in a single pair.
    /// Direction is specified by is_token0_to_token1 (true for token0 -> token1, false for token1 -> token0).
    /// Combines high-level swap logic with low-level swap execution for a single-contract setup.
    /// # Arguments
    /// * `amount_out` - Exact amount of output token desired
    /// * `amount_in_max` - Maximum amount of input token willing to pay (slippage protection)
    /// * `is_token0_to_token1` - Direction of swap (true: token0 to token1, false: token1 to token0)
    /// * `deadline` - Unix timestamp after which the transaction will revert
    #[export]
    pub async fn swap_tokens_for_exact_tokens(
        &mut self,
        amount_out: U256,
        amount_in_max: U256,
        is_token0_to_token1: bool,
        deadline: u64,
    ) -> Result<(), PairError> {
        let event = self
            .swap_tokens_for_exact_tokens_core(
                amount_out,
                amount_in_max,
                is_token0_to_token1,
                deadline,
            )
            .await?;
        self.emit_pair_event(event)?;
        Ok(())
    }

    /// Only a terminal, unreadable reply may be reconciled. A timeout alone
    /// leaves the request pending and never permits a manual decision.
    #[export]
    pub fn reconciliation_request(&self) -> Option<(MessageId, MessageId)> {
        self.with_tracker(|tr| tr.terminal.filter(|(root, _)| tr.unresolved == Some(*root)))
    }

    /// The admin must verify finalized token ledger records off chain.
    /// Evidence is their digest, not a proof validated by this contract.
    #[export(unwrap_result)]
    pub fn reconcile_transfer(
        &mut self,
        root: MessageId,
        request: MessageId,
        executed: bool,
        evidence: [u8; 32],
    ) -> Result<(), PairError> {
        self.ensure_admin()?;
        if evidence == [0; 32] || !self.with_state(|st| matches!(st.lock, LockState::Paused(_))) {
            return Err(PairError::InvalidRecoveryState);
        }
        self.with_tracker_mut(|tr| {
            let (bound_root, stage) = tr
                .reply_to_root
                .get(&request)
                .ok_or(PairError::InvalidRecoveryState)?;
            if tr.terminal != Some((root, request))
                || tr.unresolved != Some(root)
                || *bound_root != root
                || tr.get_msg_status(&root) != Some(stage)
            {
                return Err(PairError::InvalidRecoveryState);
            }
            if stage.reply_codec() == msg_tracker::ReplyCodec::None {
                return Err(PairError::InvalidRecoveryState);
            }
            let result = stage.confirmed(executed);
            tr.take_root(&request);
            tr.terminal = None;
            tr.update_msg_status(root, result);
            Ok(())
        })?;
        self.emit_pair_event(PairEvent::TransferReconciled {
            caller: msg::source(),
            root,
            request,
            executed,
            evidence,
        })
    }

    #[export]
    pub async fn recover_paused(&mut self) -> Result<(), PairError> {
        let res = self.recover_paused_core().await?;
        if let Some(event) = res {
            self.emit_pair_event(event)?;
        }
        self.emit_pair_event(PairEvent::PausedRecovered {
            caller: msg::source(),
        })
    }

    #[export]
    pub async fn send_treasury_fees(&mut self) -> Result<(), PairError> {
        let event = self.send_treasury_fees_from_pool().await?;
        self.emit_pair_event(event)?;
        Ok(())
    }

    #[export(unwrap_result)]
    pub fn set_lock(&mut self, lock: LockState) -> Result<(), PairError> {
        self.ensure_admin()?;
        let paused = match lock {
            LockState::Free => false,
            LockState::Paused(LockCtx::AdminPause) => true,
            _ => return Err(PairError::InvalidAdminLock),
        };
        let changed = self.with_state_mut(|st| match (&st.lock, paused) {
            (LockState::Free, false) | (LockState::Paused(LockCtx::AdminPause), true) => Ok(false),
            (LockState::Free, true) | (LockState::Paused(LockCtx::AdminPause), false) => {
                st.lock = lock;
                Ok(true)
            }
            _ => Err(PairError::AnotherTxInProgress),
        })?;
        if changed {
            self.emit_pair_event(PairEvent::AdminPauseChanged {
                caller: msg::source(),
                paused,
            })?;
        }
        Ok(())
    }

    /// Calculates protocol fees for the liquidity pool, similar to Uniswap V2, without minting.
    ///
    /// This function checks if protocol fees are enabled (via `fee_to` address) and calculates
    /// the growth in pool reserves due to accumulated swap fees (0.3% per swap, with 1/6 or
    /// 0.05% going to the protocol). Returns the amount of new liquidity tokens (LP tokens)
    /// that would be minted to the `fee_to` address, proportional to the increase in the square root
    /// of the constant product (`reserve0 * reserve1`). If protocol fees are disabled or no growth,
    /// returns 0.
    ///
    /// Can be called for estimation or off-chain calculations. Does not modify state.
    #[export]
    pub fn calculate_protocol_fee(&self) -> U256 {
        let total_supply = self.lp_service().total_supply().unwrap_or(U256::zero());
        self.with_state(|st| funcs::calculate_protocol_fee(st, total_supply).unwrap_or_default())
    }

    /// Calculates accumulated swap fees for a specific LP provider.
    ///
    /// Similar to calculate_lp_fee, but returns the share of LP fees for a user with a given
    /// LP token balance (pro-rata based on `user_lp_balance / total_supply`). Returns 0 if no growth.
    #[export]
    pub fn calculate_lp_user_fee(&self, user: ActorId) -> U256 {
        let user_lp_balance = self.lp_service().balance_of(user).unwrap_or(U256::zero());
        let total_supply = self.lp_service().total_supply().unwrap_or(U256::zero());
        self.with_state(|st| {
            funcs::calculate_lp_user_fee(st, user_lp_balance, total_supply).unwrap_or_default()
        })
    }

    /// Calculates the amounts of token A and B a user would receive when removing liquidity.
    ///
    /// This function simulates the removal of liquidity by burning a given amount of LP tokens.
    /// It accounts for protocol fees (by simulating mint_fee dilution), calculates pro-rata shares
    /// based on reserves (assuming they include swap fees), and sorts amounts by token_a/token_b.
    /// Does not modify state or perform any transactions.
    #[export]
    pub fn calculate_remove_liquidity(&self, liquidity: U256) -> (U256, U256) {
        let total_supply = self.lp_service().total_supply().unwrap_or(U256::zero());
        self.with_state(|st| {
            funcs::calculate_remove_liquidity(st, liquidity, total_supply).unwrap_or_default()
        })
    }

    /// Calculates the expected output amount for a swap, given the input amount and
    /// current reserves, including both the internal 0.3% swap fee (Uniswap-style)
    /// and the optional treasury fee in the input token.
    /// Uses floor division
    ///
    /// - If `treasury` is configured (non-zero address), the input is split into:
    ///     * a small part reserved as treasury fee (e.g. 0.05%), and
    ///     * the remaining part that actually enters the pool and is priced
    ///       with the Uniswap V2 formula (0.3% fee via 997/1000 multiplier).
    /// - If `treasury` is not configured (zero address), the behavior matches
    ///   the classic Uniswap V2 `getAmountOut` with 0.3% fee.
    ///
    /// # Arguments
    /// * `amount_in` - Amount of input asset being swapped
    /// * `is_token0_to_token1` - Direction of swap (true: token0 to token1, false: token1 to token0)
    #[export]
    pub fn get_amount_out(&self, amount_in: U256, is_token0_to_token1: bool) -> U256 {
        self.with_state(|st| {
            let (reserve_in, reserve_out) = if is_token0_to_token1 {
                (st.reserve0, st.reserve1)
            } else {
                (st.reserve1, st.reserve0)
            };
            let treasury_fee_bps = if st.treasury_id.is_zero() {
                0
            } else {
                amm_math::TREASURY_FEE_BPS
            };

            amm_math::get_amount_out_with_treasury(
                amount_in,
                reserve_in,
                reserve_out,
                treasury_fee_bps,
            )
            .map(|(_, amount_out, _)| amount_out)
            .unwrap_or_default()
        })
    }

    /// Calculates the required input amount for a desired output, given current reserves,
    /// including both the internal 0.3% swap fee (Uniswap-style) and the optional
    /// treasury fee in the input token.
    ///
    /// - First, the function determines how much must actually enter the pool
    ///   (`amount_in_for_pool`) using the standard Uniswap 0.3% math.
    /// - Then, if treasury fee is enabled, it computes a higher total input
    ///   `amount_in_total` such that:
    ///       amount_in_for_pool = amount_in_total * (1 - treasury_fee_bps / 10_000)
    ///   and the difference `amount_in_total - amount_in_for_pool` is the treasury fee.
    /// - If treasury is disabled, the result matches classic Uniswap V2
    ///   `getAmountIn` with 0.3% fee.
    ///
    /// # Arguments
    /// * `amount_out` - Desired amount of output asset
    /// * `is_token0_to_token1` - Direction of swap (true: token0 to token1, false: token1 to token0)
    #[export]
    pub fn get_amount_in(&self, amount_out: U256, is_token0_to_token1: bool) -> U256 {
        self.with_state(|st| {
            let (reserve_in, reserve_out) = if is_token0_to_token1 {
                (st.reserve0, st.reserve1)
            } else {
                (st.reserve1, st.reserve0)
            };
            let treasury_fee_bps = if st.treasury_id.is_zero() {
                0
            } else {
                amm_math::TREASURY_FEE_BPS
            };

            amm_math::get_amount_in_with_treasury(
                amount_out,
                reserve_in,
                reserve_out,
                treasury_fee_bps,
            )
            .map(|(_, amount_in_total, _)| amount_in_total)
            .unwrap_or_default()
        })
    }

    #[export(unwrap_result)]
    pub fn change_fee_to(&mut self, new_fee_to: ActorId) -> Result<(), PairError> {
        self.ensure_factory_or_admin()?;
        // Deposits and withdrawals retain their original recipient across awaits.
        let previous = self.with_state_mut(|st| core::mem::replace(&mut st.fee_to, new_fee_to));
        self.emit_pair_event(PairEvent::FeeToChanged {
            caller: msg::source(),
            previous,
            current: new_fee_to,
        })
    }

    #[export(unwrap_result)]
    pub fn change_treasury_id(&mut self, new_treasury_id: ActorId) -> Result<(), PairError> {
        self.ensure_admin()?;
        let previous =
            self.with_state_mut(|st| core::mem::replace(&mut st.treasury_id, new_treasury_id));
        self.emit_pair_event(PairEvent::TreasuryIdChanged {
            caller: msg::source(),
            previous,
            current: new_treasury_id,
        })
    }

    #[export(unwrap_result)]
    pub fn update_config(&mut self, config: Config) -> Result<(), PairError> {
        self.ensure_admin()?;
        config.validate()?;
        self.with_state_mut(|st| st.config = config.clone());
        self.emit_pair_event(PairEvent::ConfigUpdated {
            caller: msg::source(),
            config,
        })
    }

    #[export]
    pub fn admins(&self) -> Vec<ActorId> {
        self.admins.borrow().clone()
    }

    #[export]
    pub fn config(&self) -> Config {
        self.with_state(|st| st.config.clone())
    }

    #[export]
    pub fn fee_to(&self) -> ActorId {
        self.with_state(|st| st.fee_to)
    }

    #[export]
    pub fn treasury_id(&self) -> ActorId {
        self.with_state(|st| st.treasury_id)
    }

    #[export]
    pub fn get_reserves(&self) -> (U256, U256) {
        self.with_state(|st| (st.reserve0, st.reserve1))
    }

    #[export(unwrap_result)]
    pub fn remove_msg_status(&mut self, msg_id: MessageId) -> Result<(), PairError> {
        self.ensure_admin()?;
        if !self.with_state(|st| st.lock.is_free()) {
            return Err(PairError::AnotherTxInProgress);
        }
        if self
            .with_tracker_mut(|tr| tr.remove_msg_status(&msg_id))
            .is_some()
        {
            self.emit_pair_event(PairEvent::MessageStatusRemoved {
                caller: msg::source(),
                message_id: msg_id,
            })?;
        }
        Ok(())
    }

    #[export(unwrap_result)]
    pub fn clear_msg_tracker(&mut self) -> Result<(), PairError> {
        self.ensure_admin()?;
        if !self.with_state(|st| st.lock.is_free()) {
            return Err(PairError::AnotherTxInProgress);
        }
        self.with_tracker_mut(|tr| tr.clear_all());
        self.emit_pair_event(PairEvent::MessageTrackerCleared {
            caller: msg::source(),
        })
    }

    #[export]
    pub fn msgs_in_msg_tracker(&self) -> Vec<(MessageId, MessageStatus)> {
        self.with_tracker(|tr| tr.message_info.clone().into_iter().collect())
    }

    #[export]
    pub fn lock(&self) -> LockState {
        self.with_state(|st| st.lock.clone())
    }

    #[export]
    pub fn migrated(&self) -> bool {
        self.with_state(|st| st.migrated)
    }

    #[export]
    pub fn get_tokens(&self) -> (ActorId, ActorId) {
        self.with_state(|st| (st.token0, st.token1))
    }

    /// Returns basic treasury info:
    /// - treasury address,
    /// - accrued fee in token0,
    /// - accrued fee in token1.
    #[export]
    pub fn get_treasury_info(&self) -> (ActorId, U256, U256) {
        self.with_state(|st| {
            (
                st.treasury_id,
                st.accrued_treasury_fee0,
                st.accrued_treasury_fee1,
            )
        })
    }

    #[export(unwrap_result)]
    pub fn set_admin(&mut self, account: ActorId) -> Result<(), PairError> {
        self.ensure_admin()?;

        if account.is_zero() {
            return Err(PairError::Unauthorized);
        }
        {
            let mut admins = self.admins.borrow_mut();
            if admins.contains(&account) {
                return Ok(());
            }
            admins.push(account);
        }

        self.emit_pair_event(PairEvent::AdminAdded {
            caller: msg::source(),
            account,
        })
    }

    #[export(unwrap_result)]
    pub fn remove_admin(&mut self, account: ActorId) -> Result<(), PairError> {
        self.ensure_admin()?;
        {
            let mut admins = self.admins.borrow_mut();
            let Some(pos) = admins.iter().position(|a| *a == account) else {
                return Ok(());
            };
            if admins.len() == 1 {
                return Err(PairError::Unauthorized);
            }
            admins.swap_remove(pos);
        }

        self.emit_pair_event(PairEvent::AdminRemoved {
            caller: msg::source(),
            account,
        })
    }

    fn emit_pair_event(&self, event: PairEvent) -> Result<(), PairError> {
        self.emit_event(event).map_err(|_| PairError::EventError)
    }
}
