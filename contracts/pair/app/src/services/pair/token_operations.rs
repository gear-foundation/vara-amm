use crate::PairService;
use crate::services::pair::{Config, PairError, msg_tracker::MessageStatus};
// Existing VFT contracts use Sails string routes and SCALE arguments.
fn legacy_reply<T: Decode>(method: &str, mut input: &[u8]) -> Option<T> {
    let service = String::decode(&mut input).ok()?;
    let route = String::decode(&mut input).ok()?;
    if service != "Vft" || route != method {
        return None;
    }
    let value = T::decode(&mut input).ok()?;
    input.is_empty().then_some(value)
}
use sails_rs::{U256, prelude::*};

impl<'a> PairService<'a> {
    pub async fn transfer_from(
        &self,
        token_id: ActorId,
        sender: ActorId,
        receiver: ActorId,
        amount: U256,
        config: &Config,
        msg_id: MessageId,
    ) -> Result<(), PairError> {
        let bytes: Vec<u8> = ("Vft", "TransferFrom", sender, receiver, amount).encode();
        self.send_message_with_gas_for_reply(
            token_id,
            bytes,
            config.gas_for_token_ops,
            config.gas_for_reply_deposit,
            config.reply_timeout,
            msg_id,
        )
        .await
    }

    pub async fn transfer(
        &self,
        token_id: ActorId,
        receiver: ActorId,
        amount: U256,
        config: &Config,
        msg_id: MessageId,
    ) -> Result<(), PairError> {
        let bytes: Vec<u8> = ("Vft", "Transfer", receiver, amount).encode();

        self.send_message_with_gas_for_reply(
            token_id,
            bytes,
            config.gas_for_token_ops,
            config.gas_for_reply_deposit,
            config.reply_timeout,
            msg_id,
        )
        .await
    }

    async fn send_message_with_gas_for_reply(
        &self,
        destination: ActorId,
        message: Vec<u8>,
        gas_to_send: u64,
        gas_deposit: u64,
        reply_timeout: u32,
        root_msg_id: MessageId,
    ) -> Result<(), PairError> {
        use sails_rs::gstd::{exec, msg};

        // Dispatch and deposit are separate syscalls. Keep the request ID even
        // if the runtime rejects the deposit after accepting the transfer.
        match msg::send_bytes_with_gas_for_reply(destination, message, gas_to_send, 0, 0) {
            Ok(future) => {
                let request = future.waiting_reply_to;
                self.with_tracker_mut(|tr| tr.bind_reply(request, root_msg_id));
                if exec::reply_deposit(request, gas_deposit).is_ok()
                    && let Ok(future) = future.up_to(Some(reply_timeout))
                {
                    let _ = future.await;
                }
            }
            Err(_) => {
                self.with_tracker_mut(|tr| {
                    let stage = tr.message_info[&root_msg_id].confirmed(false);
                    tr.update_msg_status(root_msg_id, stage);
                });
            }
        }
        let status = self.with_tracker(|tr| tr.message_info[&root_msg_id].clone());
        if status.reply_codec() != super::msg_tracker::ReplyCodec::None {
            self.with_tracker_mut(|tr| tr.unresolved = Some(root_msg_id));
            self.with_state_mut(|st| st.lock.pause_keep_ctx());
            return Err(PairError::TransferOutcomeUnknown);
        }
        use MessageStatus::*;
        match status {
            TokenALocked(false)
            | TokenInTransfered(false)
            | TokensAReturnComplete(true)
            | TokenInReturnComplete(true) => {
                self.with_state_mut(|st| {
                    st.lock.set_free();
                    st.settlement = None;
                });
                let _ = self.lp.pause.resume();
                self.with_tracker_mut(|tracker| tracker.clear_all());
                return if matches!(status, TokenALocked(false) | TokenInTransfered(false)) {
                    Err(PairError::TokenTransferFailed)
                } else {
                    Ok(())
                };
            }
            TokenAUnlocked(true) | TreasuryTokenASent(true) => {
                self.with_state_mut(|st| st.lock.advance_after_token0_ok())
            }
            TokensAReturnComplete(false)
            | TokenInReturnComplete(false)
            | TokenAUnlocked(false)
            | TokenBUnlocked(false)
            | TreasuryTokenASent(false)
            | TreasuryTokenBSent(false) => self.with_state_mut(|st| st.lock.pause_keep_ctx()),
            _ => {}
        }
        self.fetch_transfer_result(&root_msg_id)
    }

    /// Fetch result of the message sent to transfer tokens into this program.
    ///
    /// It will look for the specified [MessageId] in the [MessageTracker] and return result
    /// based on this message state. The state should be present in the [MessageTracker] according
    /// to the [handle_reply_hook] logic.
    fn fetch_transfer_result(&self, msg_id: &MessageId) -> Result<(), PairError> {
        self.with_tracker(|tr| {
            let status = tr
                .message_info
                .get(msg_id)
                .ok_or(PairError::MessageNotFound)?;

            let success = match status {
                MessageStatus::TokenALocked(s)
                | MessageStatus::TokenBLocked(s)
                | MessageStatus::TokensAReturnComplete(s)
                | MessageStatus::TokenInTransfered(s)
                | MessageStatus::TokenOutTransfered(s)
                | MessageStatus::TokenInReturnComplete(s)
                | MessageStatus::TokenAUnlocked(s)
                | MessageStatus::TreasuryTokenASent(s)
                | MessageStatus::TreasuryTokenBSent(s)
                | MessageStatus::TokenBUnlocked(s) => *s,
                _ => return Err(PairError::InvalidMessageStatus),
            };

            if success {
                Ok(())
            } else {
                Err(PairError::TokenTransferFailed)
            }
        })
    }
}

pub async fn balance_of(
    token_id: ActorId,
    account_id: ActorId,
    config: &Config,
) -> Result<U256, PairError> {
    read_amount(
        token_id,
        ("Vft", "BalanceOf", account_id).encode(),
        "BalanceOf",
        config,
    )
    .await
}

pub async fn check_funds(
    token: ActorId,
    owner: ActorId,
    spender: ActorId,
    amount: U256,
    config: &Config,
) -> Result<(), PairError> {
    if balance_of(token, owner, config).await? < amount {
        return Err(PairError::InsufficientBalance);
    }
    let allowance = read_amount(
        token,
        ("Vft", "Allowance", owner, spender).encode(),
        "Allowance",
        config,
    )
    .await?;
    if allowance < amount {
        return Err(PairError::InsufficientAllowance);
    }
    Ok(())
}

async fn read_amount(
    token_id: ActorId,
    bytes: Vec<u8>,
    method: &str,
    config: &Config,
) -> Result<U256, PairError> {
    let reply_bytes = sails_rs::gstd::msg::send_bytes_with_gas_for_reply(
        token_id,
        bytes,
        config.gas_for_token_ops,
        0,
        config.gas_for_reply_deposit,
    )
    .map_err(|_| PairError::SendFailure)?
    .up_to(Some(config.reply_timeout))
    .map_err(|_| PairError::ReplyTimeout)?
    .await
    .map_err(|_| PairError::ReplyFailure)?;

    legacy_reply(method, &reply_bytes).ok_or(PairError::UnableToDecode)
}

/// Decode reply received from the TransferFrom method.
pub fn decode_transfer_from_reply(bytes: &[u8]) -> Option<bool> {
    legacy_reply("TransferFrom", bytes)
}
/// Decode reply received from the TransferFrom method.
pub fn decode_transfer_reply(bytes: &[u8]) -> Option<bool> {
    legacy_reply("Transfer", bytes)
}
