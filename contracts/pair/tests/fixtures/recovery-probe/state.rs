impl PairService<'_> {
    pub(crate) fn prepare_recovery_fixture(&self, user: ActorId, amount: U256) {
        self.with_state_mut(|state| {
            assert!(state.lock.is_free());
            assert!(state.reserve0.is_zero() && state.reserve1.is_zero());
            let plan = AddLiquidityPlan {
                token0: state.token0,
                token1: state.token1,
                amount_a: amount,
                amount_b: amount,
                liquidity: amount - U256::from(amm_math::MINIMUM_LIQUIDITY),
                protocol_fee: U256::zero(),
                first_liquidity: true,
                reserve0: amount,
                reserve1: amount,
                k_last: U256::zero(),
                fee_to: ActorId::zero(),
                config: state.config.clone(),
            };
            state.settlement = Some(DeferredSettlement::Add(user, plan));
            state.lock = LockState::Paused(LockCtx::AddLiqRefund {
                user,
                token: state.token0,
                amount,
            });
        });
    }
}
