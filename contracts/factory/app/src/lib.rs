#![no_std]
#![allow(static_mut_refs)]

use gstd::prog::ProgramGenerator;
use sails_rs::{collections::HashMap, gstd::msg, prelude::*};
pub const ONE_VARA: u128 = 1_000_000_000_000;

struct FactoryService(());

#[derive(Debug, Default)]
struct State {
    pair_id: CodeId,
    creating: HashMap<(ActorId, ActorId), ()>,
    pairs: HashMap<(ActorId, ActorId), ActorId>,
    fee_to: ActorId,
    admin: ActorId,
    config: Config,
    treasury_id: ActorId,
}

/// Config that will be used to send messages to the other programs or create programs.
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
    gas_for_pair_creation: u64,
    gas_to_change_fee_to: u64,
}
static mut STATE: Option<State> = None;

#[event]
#[derive(Debug, Decode, Encode, TypeInfo, ReflectHash)]
#[reflect_hash(crate = sails_rs)]
pub enum FactoryEvent {
    PairCreationFailed {
        token0: ActorId,
        token1: ActorId,
    },
    PairCreated {
        token0: ActorId,
        token1: ActorId,
        pair_address: ActorId,
    },
    PairAdded {
        caller: ActorId,
        token0: ActorId,
        token1: ActorId,
        pair_address: ActorId,
    },
    FeeToChanged {
        previous: ActorId,
        current: ActorId,
    },
    TreasuryIdChanged {
        previous: ActorId,
        current: ActorId,
    },
    AdminChanged {
        previous: ActorId,
        current: ActorId,
    },
}

impl FactoryService {
    pub fn init(
        pair_id: CodeId,
        admin: ActorId,
        fee_to: ActorId,
        config: Config,
        treasury_id: ActorId,
    ) -> Self {
        unsafe {
            STATE = Some(State {
                pair_id,
                admin,
                fee_to,
                config,
                treasury_id,
                ..Default::default()
            })
        }
        Self(())
    }
    fn get_mut(&mut self) -> &'static mut State {
        unsafe { STATE.as_mut().expect("State is not initialized") }
    }
    fn get(&self) -> &'static State {
        unsafe { STATE.as_ref().expect("State is not initialized") }
    }
}

impl FactoryService {
    pub fn new() -> Self {
        Self(())
    }
}
#[sails_rs::service(events = FactoryEvent)]
impl FactoryService {
    #[export]
    pub async fn create_pair(&mut self, token0: ActorId, token1: ActorId) -> Option<ActorId> {
        let state = self.get();
        let (token0, token1) = sort_tokens(token0, token1);

        if state.creating.contains_key(&(token0, token1))
            || state.pairs.contains_key(&(token0, token1))
        {
            panic!("Pair exists")
        }
        if msg::value() != ONE_VARA {
            panic!("Must attach 1 Vara to create pair contract");
        }
        let pair_config = pair_client::Config {
            gas_for_token_ops: state.config.gas_for_token_ops,
            gas_for_reply_deposit: state.config.gas_for_reply_deposit,
            reply_timeout: state.config.reply_timeout,
            gas_for_full_tx: state.config.gas_for_full_tx,
        };

        let payload = pair_client::io::New::encode_call(
            0,
            pair_config,
            token0,
            token1,
            state.fee_to,
            state.treasury_id,
            state.admin,
        );

        let create_program_future = ProgramGenerator::create_program_bytes_with_gas_for_reply(
            state.pair_id,
            payload,
            state.config.gas_for_pair_creation,
            0,
            0,
        )
        .unwrap_or_else(|e| panic!("{:?}", e));

        self.get_mut().creating.insert((token0, token1), ());
        let result = create_program_future.await;
        let state = self.get_mut();
        state.creating.remove(&(token0, token1));
        // Return normally so the reservation removal survives a failed init.
        let Ok((pair_address, _)) = result else {
            self.emit_event(FactoryEvent::PairCreationFailed { token0, token1 })
                .expect("creation failure event");
            return None;
        };
        assert!(!state.pairs.contains_key(&(token0, token1)), "Pair exists");
        state.pairs.insert((token0, token1), pair_address);

        self.emit_event(FactoryEvent::PairCreated {
            token0,
            token1,
            pair_address,
        })
        .expect("Error during event emission");
        Some(pair_address)
    }

    #[export]
    pub fn change_fee_to(&mut self, fee_to: ActorId) {
        let state = self.get_mut();
        if msg::source() != state.admin {
            panic!("Not admin")
        }

        let previous = core::mem::replace(&mut state.fee_to, fee_to);
        for &pair_id in state.pairs.values() {
            let payload = pair_client::pair::io::ChangeFeeTo::encode_call(
                pair_client::PairProgram::ROUTE_ID_PAIR,
                fee_to,
            );
            msg::send_bytes_with_gas(pair_id, payload, state.config.gas_to_change_fee_to, 0)
                .expect("Error during sending message");
        }

        self.emit_event(FactoryEvent::FeeToChanged {
            previous,
            current: fee_to,
        })
        .expect("Error during event emission");
    }

    #[export]
    pub fn add_pair(&mut self, token0: ActorId, token1: ActorId, pair_address: ActorId) {
        let state = self.get_mut();
        let caller = msg::source();
        assert_eq!(caller, state.admin, "Not admin");
        let (token0, token1) = sort_tokens(token0, token1);
        assert!(
            !state.creating.contains_key(&(token0, token1)),
            "Creation pending"
        );
        assert!(!pair_address.is_zero(), "Pair address must be nonzero");
        assert!(!state.pairs.contains_key(&(token0, token1)), "Pair exists");
        state.pairs.insert((token0, token1), pair_address);

        self.emit_event(FactoryEvent::PairAdded {
            caller,
            token0,
            token1,
            pair_address,
        })
        .expect("Error during event emission");
    }

    #[export]
    pub fn change_treasury_id(&mut self, new_treasury_id: ActorId) {
        let state = self.get_mut();
        assert_eq!(msg::source(), state.admin, "Not admin");
        let previous = core::mem::replace(&mut state.treasury_id, new_treasury_id);

        self.emit_event(FactoryEvent::TreasuryIdChanged {
            previous,
            current: new_treasury_id,
        })
        .expect("Error during event emission");
    }

    #[export]
    pub fn change_admin(&mut self, new_admin: ActorId) {
        let state = self.get_mut();
        assert_eq!(msg::source(), state.admin, "Not admin");
        assert!(!new_admin.is_zero(), "Admin must be nonzero");
        let previous = core::mem::replace(&mut state.admin, new_admin);

        self.emit_event(FactoryEvent::AdminChanged {
            previous,
            current: new_admin,
        })
        .expect("Error during event emission");
    }

    #[export]
    pub fn admin(&self) -> ActorId {
        self.get().admin
    }

    #[export]
    pub fn admins(&self) -> Vec<ActorId> {
        vec![self.get().admin]
    }

    #[export]
    pub fn config(&self) -> Config {
        self.get().config.clone()
    }

    #[export]
    pub fn fee_to(&self) -> ActorId {
        self.get().fee_to
    }

    #[export]
    pub fn treasury_id(&self) -> ActorId {
        self.get().treasury_id
    }

    #[export]
    pub fn pairs(&self) -> Vec<((ActorId, ActorId), ActorId)> {
        self.get().pairs.iter().map(|(k, v)| (*k, *v)).collect()
    }

    #[export]
    pub fn get_pair(&self, token0: ActorId, token1: ActorId) -> ActorId {
        let (token0, token1) = sort_tokens(token0, token1);
        *(self
            .get()
            .pairs
            .get(&(token0, token1))
            .unwrap_or(&ActorId::zero()))
    }
}

fn sort_tokens(token_a: ActorId, token_b: ActorId) -> (ActorId, ActorId) {
    if token_a == token_b {
        panic!("Identical addresses")
    }

    let (token0, token1) = if token_a < token_b {
        (token_a, token_b)
    } else {
        (token_b, token_a)
    };

    (token0, token1)
}
pub struct FactoryProgram(());

#[sails_rs::program]
impl FactoryProgram {
    // Program's constructor
    pub fn new(
        pair_id: CodeId,
        admin: ActorId,
        fee_to: ActorId,
        config: Config,
        treasury_id: ActorId,
    ) -> Self {
        assert!(!admin.is_zero(), "Admin must be nonzero");
        let budget = config
            .gas_for_token_ops
            .checked_add(config.gas_for_reply_deposit)
            .and_then(|cost| cost.checked_mul(7))
            .expect("Invalid gas budget");
        assert!(
            config.gas_for_token_ops > 0
                && config.gas_for_reply_deposit > 0
                && (1..=1000).contains(&config.reply_timeout)
                && config.gas_for_full_tx > budget
                && config.gas_for_full_tx < 750_000_000_000
                && (1..750_000_000_000).contains(&config.gas_for_pair_creation)
                && (1..750_000_000_000).contains(&config.gas_to_change_fee_to),
            "Invalid factory config"
        );
        FactoryService::init(pair_id, admin, fee_to, config, treasury_id);
        Self(())
    }

    // Exposed service
    pub fn factory(&self) -> FactoryService {
        FactoryService::new()
    }
}
