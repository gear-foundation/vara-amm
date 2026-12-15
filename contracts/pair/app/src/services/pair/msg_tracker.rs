use crate::services::pair::PairService;
use crate::services::pair::token_operations;
use sails_rs::{collections::HashMap, gstd::msg, prelude::*};

/// State machine which tracks state of each message that was submitted into
/// `request_bridging` method.
#[derive(Default, Debug)]
pub struct MessageTracker {
    /// Message states.
    pub message_info: HashMap<MessageId, MessageStatus>,
    //// reply_to -> root_msg_id
    pub reply_to_root: HashMap<MessageId, (MessageId, MessageStatus)>,
    pub unresolved: Option<MessageId>,
    pub terminal: Option<(MessageId, MessageId)>,
}

/// State in which message processing can be.
#[derive(Debug, Clone, PartialEq, Encode, Decode, TypeInfo, ReflectHash)]
#[reflect_hash(crate = sails_rs)]
pub enum MessageStatus {
    // during add liquiduty
    SendingMsgToLockTokenA,
    /// Reply is received for a token deposit message.
    TokenALocked(bool),

    // during add liquiduty
    SendingMsgToLockTokenB,
    /// Reply is received for a token deposit message.
    TokenBLocked(bool),
    /// Message to refund tokens is sent.
    SendingMessageToReturnTokensA,
    /// Reply is received for a token refund message.
    TokensAReturnComplete(bool),

    SendingMsgToTransferTokenIn,
    TokenInTransfered(bool),
    SendingMsgToTransferTokenOut,
    TokenOutTransfered(bool),
    SendingMessageToReturnTokenIn,
    TokenInReturnComplete(bool),
    SendingMsgToUnlockTokenA,
    /// Reply is received for a token deposit message.
    TokenAUnlocked(bool),
    SendingTreasuryTokenA,
    SendingTreasuryTokenB,
    TreasuryTokenASent(bool),
    TreasuryTokenBSent(bool),

    // during add liquiduty
    SendingMsgToUnlockTokenB,
    /// Reply is received for a token deposit message.
    TokenBUnlocked(bool),
}

impl MessageTracker {
    /// Start tracking state of the message.
    pub fn insert_msg_status(&mut self, msg_id: MessageId, status: MessageStatus) {
        self.message_info.insert(msg_id, status);
    }

    /// Drive state machine further for a given `msg_id`.
    pub fn update_msg_status(&mut self, msg_id: MessageId, new_status: MessageStatus) {
        if let Some(status) = self.message_info.get_mut(&msg_id) {
            *status = new_status;
        }
    }

    /// Get current state of the tracked message. Will return `None` if message isn't found.
    pub fn get_msg_status(&self, msg_id: &MessageId) -> Option<&MessageStatus> {
        self.message_info.get(msg_id)
    }

    /// Stop tracking message state. It will return current state of the target message.
    pub fn remove_msg_status(&mut self, msg_id: &MessageId) -> Option<MessageStatus> {
        self.message_info.remove(msg_id)
    }

    pub fn bind_reply(&mut self, reply_to: MessageId, root: MessageId) {
        let stage = self.message_info[&root].clone();
        self.reply_to_root.insert(reply_to, (root, stage));
    }
    pub fn take_root(&mut self, reply_to: &MessageId) -> Option<MessageId> {
        let (root, stage) = self.reply_to_root.remove(reply_to)?;
        (self.message_info.get(&root) == Some(&stage)).then_some(root)
    }

    /// Clear all tracked messages
    pub fn clear_all(&mut self) {
        self.message_info.clear();
        self.reply_to_root.clear();
        self.unresolved = None;
        self.terminal = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyCodec {
    Transfer,
    TransferFrom,
    None,
}

impl MessageStatus {
    pub fn reply_codec(&self) -> ReplyCodec {
        use MessageStatus::*;
        match self {
            SendingMsgToLockTokenA | SendingMsgToLockTokenB | SendingMsgToTransferTokenIn => {
                ReplyCodec::TransferFrom
            }

            SendingMessageToReturnTokensA
            | SendingMsgToTransferTokenOut
            | SendingMessageToReturnTokenIn
            | SendingMsgToUnlockTokenA
            | SendingMsgToUnlockTokenB
            | SendingTreasuryTokenA
            | SendingTreasuryTokenB => ReplyCodec::Transfer,

            _ => ReplyCodec::None,
        }
    }
}

impl MessageStatus {
    pub fn confirmed(&self, ok: bool) -> Self {
        use MessageStatus::*;
        match self {
            SendingMsgToLockTokenA => TokenALocked(ok),
            SendingMsgToLockTokenB => TokenBLocked(ok),
            SendingMessageToReturnTokensA => TokensAReturnComplete(ok),
            SendingMsgToTransferTokenIn => TokenInTransfered(ok),
            SendingMsgToTransferTokenOut => TokenOutTransfered(ok),
            SendingMessageToReturnTokenIn => TokenInReturnComplete(ok),
            SendingMsgToUnlockTokenA => TokenAUnlocked(ok),
            SendingMsgToUnlockTokenB => TokenBUnlocked(ok),
            SendingTreasuryTokenA => TreasuryTokenASent(ok),
            SendingTreasuryTokenB => TreasuryTokenBSent(ok),
            other => other.clone(),
        }
    }
}

impl<'a> PairService<'a> {
    pub fn on_reply(&self) {
        let reply_to_id = msg::reply_to().expect("reply_to only in reply context");
        let Some((root, stage)) =
            self.with_tracker(|tr| tr.reply_to_root.get(&reply_to_id).cloned())
        else {
            return;
        };
        if !self
            .with_tracker(|tr| tr.get_msg_status(&root) == Some(&stage) && tr.terminal.is_none())
        {
            return;
        }
        let bytes = msg::load_bytes().unwrap_or_default();
        let result = match stage.reply_codec() {
            ReplyCodec::TransferFrom => token_operations::decode_transfer_from_reply(&bytes),
            ReplyCodec::Transfer => token_operations::decode_transfer_reply(&bytes),
            ReplyCodec::None => return,
        };
        // Only a well-formed VFT acknowledgement establishes the transfer outcome.
        self.with_tracker_mut(|tr| {
            if let Some(ok) =
                result.filter(|_| msg::reply_code().is_ok_and(|code| code.is_success()))
            {
                if tr.take_root(&reply_to_id) == Some(root) {
                    tr.update_msg_status(root, stage.confirmed(ok));
                }
            } else {
                tr.terminal = Some((root, reply_to_id));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_binding_is_consumed_once_for_its_recorded_stage() {
        let root = MessageId::from([1; 32]);
        let request = MessageId::from([2; 32]);
        let mut tracker = MessageTracker::default();
        tracker.insert_msg_status(root, MessageStatus::SendingMsgToLockTokenA);
        tracker.bind_reply(request, root);

        assert_eq!(tracker.take_root(&request), Some(root));
        assert_eq!(tracker.take_root(&request), None);
    }

    #[test]
    fn reply_for_an_earlier_stage_cannot_update_the_current_stage() {
        let root = MessageId::from([1; 32]);
        let first = MessageId::from([2; 32]);
        let second = MessageId::from([3; 32]);
        let mut tracker = MessageTracker::default();
        tracker.insert_msg_status(root, MessageStatus::SendingMsgToLockTokenA);
        tracker.bind_reply(first, root);
        tracker.update_msg_status(root, MessageStatus::SendingMsgToLockTokenB);
        tracker.bind_reply(second, root);
        tracker.unresolved = Some(root);

        assert_eq!(tracker.take_root(&first), None);
        assert_eq!(tracker.unresolved, Some(root));
        assert_eq!(tracker.take_root(&second), Some(root));
    }
}
