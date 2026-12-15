//! Run with RIVR_DELAYED_VFT_WASM built by scripts/build-delayed-test-vft.sh.
use extended_vft_client::{
    ExtendedVftClient, ExtendedVftClientCtors, ExtendedVftClientProgram, vft::Vft,
};
use pair_client::{
    Pair, PairCtors, PairProgram,
    pair::{LockState, MessageStatus, Pair as PairService, PairError},
    vft::Vft as Lp,
};
use sails_rs::{U256, client::*, gtest::*, prelude::*};

#[tokio::test]
#[ignore = "requires delayed VFT fixture"]
async fn late_vft_success() {
    run(true).await
}

#[tokio::test]
#[ignore = "requires delayed VFT fixture"]
async fn late_vft_refusal() {
    run(false).await
}

async fn run(confirmed: bool) {
    let user = ActorId::from(42u64);
    let system = System::new();
    system.mint_to(user, 1_000_000_000_000_000);
    let env = GtestEnv::new(system, user);
    let code = env
        .system()
        .submit_code_file(std::env::var("RIVR_DELAYED_VFT_WASM").unwrap());
    let a = env
        .deploy::<ExtendedVftClientProgram>(code, b"a".to_vec())
        .new("Token A".into(), "Normal".into(), 6)
        .await
        .unwrap();
    let symbol = if confirmed { "LateTrue" } else { "LateFalse" };
    let b = env
        .deploy::<ExtendedVftClientProgram>(code, b"b".to_vec())
        .new("Token B".into(), symbol.into(), 6)
        .await
        .unwrap();
    let code = env.system().submit_code(pair::WASM_BINARY);
    let actor = env
        .deploy::<PairProgram>(code, b"late".to_vec())
        .new(
            pair_client::Config {
                gas_for_token_ops: 20_000_000_000,
                gas_for_reply_deposit: 20_000_000_000,
                reply_timeout: 4,
                gas_for_full_tx: 330_000_000_000,
            },
            a.id(),
            b.id(),
            ActorId::zero(),
            ActorId::zero(),
            user,
        )
        .await
        .unwrap();
    let mut pair = actor.pair();
    let lp = actor.vft();
    let amount = U256::from(100_000u64);
    let zero = U256::zero();
    for mut token in [a.vft(), b.vft()] {
        token.mint(user, amount).await.unwrap();
        assert!(token.approve(actor.id(), amount).await.unwrap());
    }
    let deadline = env.system().block_timestamp() + 1_000_000;
    assert_eq!(
        pair.add_liquidity(amount, amount, zero, zero, deadline)
            .await
            .unwrap(),
        Err(PairError::TransferOutcomeUnknown)
    );
    assert!(matches!(pair.lock().await.unwrap(), LockState::Paused(_)));
    assert_eq!(
        pair.recover_paused().await.unwrap(),
        Err(PairError::TransferOutcomeUnknown)
    );
    assert_eq!(pair.get_reserves().await.unwrap(), (zero, zero));
    assert_eq!(lp.total_supply().await.unwrap().unwrap(), zero);
    assert_eq!(a.vft().balance_of(actor.id()).await.unwrap(), amount);
    assert_eq!(
        b.vft().balance_of(actor.id()).await.unwrap(),
        if confirmed { amount } else { zero }
    );
    // Unrelated zero-gas event acknowledgements to the VFT can expire during
    // this interval. Follow the specific Pair request across the timeout.
    let pending = pair.msgs_in_msg_tracker().await.unwrap();
    assert!(matches!(
        pending.as_slice(),
        [(_, MessageStatus::SendingMsgToLockTokenB)]
    ));
    let end = env.system().block_height() + 32;
    env.system().run_to_block(end);
    let delivered = pair.msgs_in_msg_tracker().await.unwrap();
    assert!(
        matches!(delivered.as_slice(), [(id, MessageStatus::TokenBLocked(ok))]
        if *id == pending[0].0 && *ok == confirmed)
    );
    assert!(matches!(pair.lock().await.unwrap(), LockState::Paused(_)));
    pair.recover_paused().await.unwrap().unwrap();
    assert_eq!(
        pair.recover_paused().await.unwrap(),
        Err(PairError::NotPaused)
    );
    let reserve = if confirmed { amount } else { zero };
    for token in [a.vft(), b.vft()] {
        assert_eq!(token.balance_of(user).await.unwrap(), amount - reserve);
        assert_eq!(token.balance_of(actor.id()).await.unwrap(), reserve);
    }
    assert_eq!(pair.get_reserves().await.unwrap(), (reserve, reserve));
    assert_eq!(lp.total_supply().await.unwrap().unwrap(), reserve);
    assert_eq!(
        lp.balance_of(user).await.unwrap().unwrap(),
        if confirmed {
            amount - U256::from(1000)
        } else {
            zero
        }
    );
    assert_eq!(pair.lock().await.unwrap(), LockState::Free);
    assert!(!lp.is_paused().await.unwrap());
}
