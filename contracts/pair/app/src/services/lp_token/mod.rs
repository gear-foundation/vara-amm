use awesome_sails_utils::{
    error::{EmitError, Error},
    math::{Max, NonZero, Zero},
    ok_if,
    pause::{Pausable, PausableRef, Pause},
};
use awesome_sails_vft_metadata::Metadata;
use gstd::msg;
use sails_rs::{cell::RefCell, prelude::*};

use crate::services::lp_token::state::{LpAllowances, LpBalance, LpBalances};

pub mod state;

pub struct LpService<'a> {
    pause: &'a Pause,
    allowances: &'a RefCell<LpAllowances>,
    balances: &'a RefCell<LpBalances>,
    metadata: &'a RefCell<Metadata>,
    admins: &'a RefCell<Vec<ActorId>>,
}

impl<'a> LpService<'a> {
    pub fn new(
        pause: &'a Pause,
        allowances: &'a RefCell<LpAllowances>,
        balances: &'a RefCell<LpBalances>,
        metadata: &'a RefCell<Metadata>,
        admins: &'a RefCell<Vec<ActorId>>,
    ) -> Self {
        Self {
            pause,
            allowances,
            balances,
            metadata,
            admins,
        }
    }

    fn allowances_ref(&self) -> PausableRef<'_, LpAllowances> {
        Pausable::new(self.pause, self.allowances)
    }

    fn balances_ref(&self) -> PausableRef<'_, LpBalances> {
        Pausable::new(self.pause, self.balances)
    }

    pub fn is_admin(&self, account: &ActorId) -> bool {
        let admins = self.admins.borrow();
        admins.contains(account)
    }

    fn ensure_admin(&self) {
        let caller = msg::source();
        if !self.is_admin(&caller) {
            panic!("Not admin")
        }
    }
}

#[event]
#[derive(Encode, Decode, TypeInfo, ReflectHash)]
#[reflect_hash(crate = sails_rs)]
#[codec(crate = sails_rs::scale_codec)]
pub enum Event {
    Approval {
        owner: ActorId,
        spender: ActorId,
        value: U256,
    },
    Transfer {
        from: ActorId,
        to: ActorId,
        value: U256,
    },

    // LP-specific events
    Minted {
        to: ActorId,
        value: U256,
    },
    Burned {
        from: ActorId,
        value: U256,
    },
    Paused,
    Resumed,
    BalancesShardAppended {
        caller: ActorId,
        capacity: u32,
    },
    AllowancesShardAppended {
        caller: ActorId,
        capacity: u32,
    },
    BalancesShardAllocated {
        caller: ActorId,
    },
    AllowancesShardAllocated {
        caller: ActorId,
    },
}

#[service(events = Event)]
impl LpService<'_> {
    pub fn mint_internal(&mut self, to: ActorId, value: U256) -> Result<(), Error> {
        ok_if!(value.is_zero());

        self.balances_ref()
            .write()?
            .mint(to.try_into()?, LpBalance::try_from(value)?.try_into()?)?;

        self.emit_event(Event::Minted { to, value })
            .map_err(|_| EmitError)?;
        Ok(())
    }

    pub fn burn_internal(&mut self, from: ActorId, value: U256) -> Result<(), Error> {
        self.balances_ref()
            .write()?
            .burn(from.try_into()?, LpBalance::try_from(value)?.try_into()?)?;

        self.emit_event(Event::Burned { from, value })
            .map_err(|_| EmitError)?;
        Ok(())
    }

    #[export]
    pub fn name(&self) -> String {
        self.metadata.borrow().name().into()
    }

    #[export]
    pub fn symbol(&self) -> String {
        self.metadata.borrow().symbol().into()
    }

    #[export]
    pub fn decimals(&self) -> u8 {
        self.metadata.borrow().decimals()
    }

    #[export(unwrap_result)]
    pub fn approve(&mut self, spender: ActorId, value: U256) -> Result<bool, Error> {
        let owner = Syscall::message_source();
        ok_if!(owner == spender, false);

        let mut a = self.allowances_ref();

        let approval = LpBalance::try_from(value).unwrap_or(LpBalance::MAX);
        let value = if approval.is_max() { U256::MAX } else { value };

        let previous = a.write()?.set(
            owner.try_into()?,
            spender.try_into()?,
            approval,
            Syscall::block_height(),
        )?;

        let changed = previous.map(NonZero::cast).unwrap_or(U256::ZERO) != value;

        if changed {
            self.emit_event(Event::Approval {
                owner,
                spender,
                value,
            })
            .map_err(|_| EmitError)?;
        }

        Ok(changed)
    }

    #[export(unwrap_result)]
    pub fn transfer(&mut self, to: ActorId, value: U256) -> Result<bool, Error> {
        let from = Syscall::message_source();
        ok_if!(from == to || value.is_zero(), false);

        let mut b = self.balances_ref();

        b.write()?.transfer(
            from.try_into()?,
            to,
            LpBalance::try_from(value)?.try_into()?,
        )?;

        self.emit_event(Event::Transfer { from, to, value })
            .map_err(|_| EmitError)?;

        Ok(true)
    }

    #[export(unwrap_result)]
    pub fn transfer_from(
        &mut self,
        from: ActorId,
        to: ActorId,
        value: U256,
    ) -> Result<bool, Error> {
        let spender = Syscall::message_source();

        if spender == from {
            return self.transfer(to, value);
        }

        ok_if!(from == to || value.is_zero(), false);

        let mut a = self.allowances_ref();
        let mut b = self.balances_ref();

        let _from = from.try_into()?;
        let _spender = spender.try_into()?;
        let _value: NonZero<_> = LpBalance::try_from(value)?.try_into()?;

        // allowance-type == LpBalance, so this cast is consistent
        a.write()?.decrease(
            _from,
            _spender,
            _value.non_zero_cast(),
            Syscall::block_height(),
        )?;

        b.write()?.transfer(_from, to, _value)?;

        self.emit_event(Event::Transfer { from, to, value })
            .map_err(|_| EmitError)?;

        Ok(true)
    }

    #[export(unwrap_result)]
    pub fn allowance(&self, owner: ActorId, spender: ActorId) -> Result<U256, Error> {
        let a = self.allowances_ref();
        let allowance = a.read()?.get(owner.try_into()?, spender.try_into()?);

        Ok(if allowance.is_max() {
            U256::MAX
        } else {
            allowance.into()
        })
    }

    #[export(unwrap_result)]
    pub fn balance_of(&self, account: ActorId) -> Result<U256, Error> {
        let b = self.balances_ref();
        Ok(b.read()?.get(account.try_into()?).into())
    }

    #[export(unwrap_result)]
    pub fn total_supply(&self) -> Result<U256, Error> {
        let b = self.balances_ref();
        Ok(b.read()?.total_supply())
    }

    #[export]
    pub fn is_paused(&self) -> bool {
        self.pause.is_paused()
    }

    #[export(unwrap_result)]
    pub fn append_balances_shard(&mut self, capacity: u32) -> Result<(), Error> {
        self.ensure_admin();
        self.balances
            .borrow_mut()
            .try_append_shard(capacity as usize)?;
        self.emit_event(Event::BalancesShardAppended {
            caller: msg::source(),
            capacity,
        })
        .map_err(|_| EmitError)?;
        Ok(())
    }

    #[export(unwrap_result)]
    pub fn append_allowances_shard(&mut self, capacity: u32) -> Result<(), Error> {
        self.ensure_admin();
        self.allowances
            .borrow_mut()
            .try_append_shard(capacity as usize)?;
        self.emit_event(Event::AllowancesShardAppended {
            caller: msg::source(),
            capacity,
        })
        .map_err(|_| EmitError)?;
        Ok(())
    }

    #[export]
    pub fn alloc_next_balances_shard(&mut self) -> bool {
        self.ensure_admin();
        let allocated = self.balances.borrow_mut().allocate_next_shard();
        if allocated {
            self.emit_event(Event::BalancesShardAllocated {
                caller: msg::source(),
            })
            .expect("Error during event emission");
        }
        allocated
    }

    #[export]
    pub fn alloc_next_allowances_shard(&mut self) -> bool {
        self.ensure_admin();
        let allocated = self.allowances.borrow_mut().allocate_next_shard();
        if allocated {
            self.emit_event(Event::AllowancesShardAllocated {
                caller: msg::source(),
            })
            .expect("Error during event emission");
        }
        allocated
    }
}
