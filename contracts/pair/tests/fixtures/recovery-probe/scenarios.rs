use crate::*;
use extended_vft_client::{vft::Vft as TokenVft, ExtendedVftClient};
use pair_client::{
    pair::{LockState, PairError},
    test_probe::TestProbe,
    vft::Vft as LpVft,
    Pair as PairClient, PairProgram,
};

async fn setup() -> (TestEnv, Actor<PairProgram, GtestEnv>) {
    let system = System::new();
    system.mint_to(ACTOR_ID, 1_000_000_000_000_000);
    let env = GtestEnv::new(system, ACTOR_ID.into());
    let (a, b, pair) = TestEnv::setup_tokens_and_pair(&env, ActorId::zero(), ActorId::zero()).await;
    let harness = TestEnv {
        env,
        token_a: a.vft(),
        token_b: b.vft(),
        pair: pair.pair(),
        lp_vft: pair.vft(),
    };
    (harness, pair)
}

#[tokio::test]
async fn confirmed_deposit_settles_once() {
    let (mut harness, actor) = setup().await;
    let user = ActorId::from(ACTOR_ID);
    let amount = U256::from(100_000u64);
    let zero = U256::zero();
    let mut probe = actor.test_probe();

    // The test ledger represents one executed leg while the other outcome is unknown.
    harness.mint_and_approve_tokens(user, amount).await;
    assert!(harness.token_a.transfer(actor.id(), amount).await.unwrap());
    probe.prepare(user, amount).await.unwrap();

    assert_eq!(harness.pair.reconciliation_request().await.unwrap(), None);
    assert_eq!(
        harness
            .pair
            .reconcile_transfer(
                MessageId::from([1; 32]),
                MessageId::from([2; 32]),
                true,
                [3; 32]
            )
            .await
            .unwrap(),
        Err(PairError::InvalidRecoveryState)
    );
    let paused = harness.pair.lock().await.unwrap();
    assert!(matches!(paused, LockState::Paused(_)));
    assert_eq!(
        harness.pair.recover_paused().await.unwrap(),
        Err(PairError::TransferOutcomeUnknown)
    );
    assert_eq!(harness.pair.lock().await.unwrap(), paused);
    assert_eq!(harness.get_balances(user).await, (zero, amount, zero));
    assert_eq!(harness.get_balances(actor.id()).await, (amount, zero, zero));
    assert_eq!(harness.get_reserves().await, (zero, zero));
    assert_eq!(harness.get_total_supply().await, zero);

    // Advance the model ledger, then tell the recovery code what the token confirmed.
    assert!(harness.token_b.transfer(actor.id(), amount).await.unwrap());
    assert!(probe.observe(true).await.unwrap());
    assert!(!probe.observe(true).await.unwrap());
    harness.pair.recover_paused().await.unwrap().unwrap();

    let lp = amount - U256::from(1000);
    assert_eq!(harness.get_balances(user).await, (zero, zero, lp));
    assert_eq!(
        harness.get_balances(actor.id()).await,
        (amount, amount, zero)
    );
    assert_eq!(harness.get_reserves().await, (amount, amount));
    assert_eq!(harness.get_total_supply().await, amount);
    assert_eq!(harness.pair.lock().await.unwrap(), LockState::Free);
    assert!(!harness.lp_vft.is_paused().await.unwrap());

    assert!(!probe.observe(true).await.unwrap());
    assert_eq!(
        harness.pair.recover_paused().await.unwrap(),
        Err(PairError::NotPaused)
    );
    assert_eq!(harness.get_balances(user).await, (zero, zero, lp));
    assert_eq!(
        harness.get_balances(actor.id()).await,
        (amount, amount, zero)
    );
    assert_eq!(harness.get_reserves().await, (amount, amount));
    assert_eq!(harness.get_total_supply().await, amount);
}

#[tokio::test]
async fn confirmed_refusal_refunds_only_the_executed_leg() {
    let (mut harness, actor) = setup().await;
    let user = ActorId::from(ACTOR_ID);
    let amount = U256::from(100_000u64);
    let zero = U256::zero();
    let mut probe = actor.test_probe();

    harness.mint_and_approve_tokens(user, amount).await;
    assert!(harness.token_a.transfer(actor.id(), amount).await.unwrap());
    probe.prepare(user, amount).await.unwrap();
    assert_eq!(
        harness.pair.recover_paused().await.unwrap(),
        Err(PairError::TransferOutcomeUnknown)
    );
    assert_eq!(harness.get_balances(user).await, (zero, amount, zero));
    assert_eq!(harness.get_balances(actor.id()).await, (amount, zero, zero));
    assert!(probe.observe(false).await.unwrap());
    assert!(!probe.observe(false).await.unwrap());

    harness.pair.recover_paused().await.unwrap().unwrap();
    assert_eq!(
        harness.pair.recover_paused().await.unwrap(),
        Err(PairError::NotPaused)
    );
    assert_eq!(harness.get_balances(user).await, (amount, amount, zero));
    assert_eq!(harness.get_balances(actor.id()).await, (zero, zero, zero));
    assert_eq!(harness.get_reserves().await, (zero, zero));
    assert_eq!(harness.get_total_supply().await, zero);
    assert_eq!(harness.pair.lock().await.unwrap(), LockState::Free);
}
