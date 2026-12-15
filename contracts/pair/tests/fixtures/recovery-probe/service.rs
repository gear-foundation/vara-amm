use crate::PairService;
use crate::services::pair::msg_tracker::MessageStatus;
use sails_rs::prelude::*;

pub struct RecoveryProbe<'a>(PairService<'a>);

impl<'a> RecoveryProbe<'a> {
    pub fn new(pair: PairService<'a>) -> Self {
        Self(pair)
    }
}

#[sails_rs::service]
impl RecoveryProbe<'_> {
    #[export]
    pub fn prepare(&mut self, user: ActorId, amount: U256) {
        let root = MessageId::from([1; 32]);
        let request = MessageId::from([2; 32]);

        self.0.prepare_recovery_fixture(user, amount);
        self.0.with_tracker_mut(|tracker| {
            tracker.insert_msg_status(root, MessageStatus::SendingMsgToLockTokenB);
            tracker.bind_reply(request, root);
            tracker.unresolved = Some(root);
        });
    }

    #[export]
    pub fn observe(&mut self, successful: bool) -> bool {
        let request = MessageId::from([2; 32]);
        self.0.with_tracker_mut(|tracker| {
            let Some(root) = tracker.take_root(&request) else {
                return false;
            };
            let next = tracker.get_msg_status(&root).unwrap().confirmed(successful);
            tracker.update_msg_status(root, next);
            true
        })
    }
}
