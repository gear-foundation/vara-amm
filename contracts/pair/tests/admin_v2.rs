use pair_client::{
    pair::{Config, LockCtx, LockState, Pair as PairService},
    vft::Vft,
    Pair, PairCtors, PairProgram,
};
use sails_rs::{client::*, gtest::*, prelude::*};

const ADMIN: u64 = 10;
const USER: u64 = 11;

fn config() -> Config {
    Config {
        gas_for_token_ops: 5_000_000_000,
        gas_for_reply_deposit: 5_000_000_000,
        reply_timeout: 50,
        gas_for_full_tx: 100_000_000_000,
    }
}

async fn deploy() -> (GtestEnv, Actor<PairProgram, GtestEnv>) {
    let system = System::new();
    for account in [ADMIN, USER] {
        system.mint_to(account, 100_000_000_000_000);
    }
    let env = GtestEnv::new(system, ADMIN.into());
    let code_id = env.system().submit_code(pair::WASM_BINARY);
    let program = env
        .deploy::<PairProgram>(code_id, b"admin-v2".to_vec())
        .new(
            {
                let c = config();
                pair_client::Config {
                    gas_for_token_ops: c.gas_for_token_ops,
                    gas_for_reply_deposit: c.gas_for_reply_deposit,
                    reply_timeout: c.reply_timeout,
                    gas_for_full_tx: c.gas_for_full_tx,
                }
            },
            30u64.into(),
            31u64.into(),
            ActorId::zero(),
            ActorId::zero(),
            ADMIN.into(),
        )
        .await
        .unwrap();
    (env, program)
}

#[tokio::test]
async fn exposes_admins_and_checks_config_before_updating() {
    let (_env, program) = deploy().await;
    let mut pair = program.pair();
    assert_eq!(pair.admins().await.unwrap(), vec![ActorId::from(ADMIN)]);
    assert_eq!(pair.config().await.unwrap().reply_timeout, 50);

    assert_eq!(pair.fee_to().await.unwrap(), ActorId::zero());
    pair.change_fee_to(USER.into()).await.unwrap().unwrap();
    assert_eq!(pair.fee_to().await.unwrap(), ActorId::from(USER));

    let invalid_configs = [
        Config {
            reply_timeout: 0,
            ..config()
        },
        Config {
            reply_timeout: 1_001,
            ..config()
        },
        Config {
            gas_for_reply_deposit: u64::MAX,
            ..config()
        },
        Config {
            gas_for_full_tx: 750_000_000_000,
            ..config()
        },
    ];
    for invalid in invalid_configs {
        assert!(pair.update_config(invalid).await.unwrap().is_err());
    }
    let next = Config {
        reply_timeout: 100,
        ..config()
    };
    assert!(pair
        .update_config(next.clone())
        .with_params(|p| p.with_actor_id(USER.into()))
        .await
        .unwrap()
        .is_err());
    assert_eq!(pair.config().await.unwrap().reply_timeout, 50);
    pair.update_config(next).await.unwrap().unwrap();
    assert_eq!(pair.config().await.unwrap().reply_timeout, 100);

    pair.set_admin(USER.into()).await.unwrap().unwrap();
    assert_eq!(
        pair.admins().await.unwrap(),
        vec![ActorId::from(ADMIN), ActorId::from(USER)]
    );
    pair.remove_admin(USER.into()).await.unwrap().unwrap();
    assert!(pair.remove_admin(ADMIN.into()).await.unwrap().is_err());
    assert_eq!(pair.admins().await.unwrap(), vec![ActorId::from(ADMIN)]);
}

#[tokio::test]
async fn administrative_pause_does_not_pause_lp_transfers() {
    let (_env, program) = deploy().await;
    let mut pair = program.pair();
    let mut vft = program.vft();
    assert_eq!(pair.lock().await.unwrap(), LockState::Free);
    assert!(!vft.is_paused().await.unwrap());

    let admin_pause = LockState::Paused(LockCtx::AdminPause);
    assert!(pair
        .set_lock(admin_pause.clone())
        .with_params(|p| p.with_actor_id(USER.into()))
        .await
        .unwrap()
        .is_err());
    assert!(pair
        .set_lock(LockState::Busy(LockCtx::AdminPause))
        .await
        .unwrap()
        .is_err());
    pair.set_lock(admin_pause.clone()).await.unwrap().unwrap();
    assert_eq!(pair.lock().await.unwrap(), admin_pause);
    assert!(!vft.is_paused().await.unwrap());
    let allowance = U256::from(1u64);
    assert!(vft.approve(USER.into(), allowance).await.unwrap().unwrap());
    assert_eq!(
        vft.allowance(ADMIN.into(), USER.into())
            .await
            .unwrap()
            .unwrap(),
        allowance
    );

    pair.recover_paused().await.unwrap().unwrap();
    assert_eq!(pair.lock().await.unwrap(), LockState::Free);
    pair.set_lock(admin_pause).await.unwrap().unwrap();
    pair.set_lock(LockState::Free).await.unwrap().unwrap();
    assert_eq!(pair.lock().await.unwrap(), LockState::Free);
}

#[tokio::test]
async fn rejects_unsafe_destinations_and_underfunded_config() {
    use pair_client::pair::PairError;
    let (_env, program) = deploy().await;
    let mut pair = program.pair();
    for target in [ActorId::zero(), program.id()] {
        assert_eq!(
            pair.migrate_all_liquidity(target).await.unwrap(),
            Err(PairError::InvalidMigrationTarget)
        );
        assert_eq!(pair.lock().await.unwrap(), LockState::Free);
    }
    let low = Config {
        gas_for_full_tx: 40_000_000_000,
        ..config()
    };
    assert_eq!(
        pair.update_config(low).await.unwrap(),
        Err(PairError::InvalidConfig)
    );
    assert_eq!(
        pair.config().await.unwrap().gas_for_full_tx,
        config().gas_for_full_tx
    );
}
