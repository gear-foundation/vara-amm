#![no_std]
use gstd::{exec, msg, ActorId, MessageId};

static mut EXPECTED: Option<MessageId> = None;
static mut TIMES: (u32, u32, u32, u32) = (0, 0, 0, 0);

#[no_mangle]
extern "C" fn init() {}

#[gstd::async_main(handle_reply = observe)]
async fn main() {
    let payload = msg::load_bytes().unwrap();
    match payload.as_slice() {
        b"ping" => {
            exec::sleep_for(6).await;
            msg::reply_bytes(b"pong", 0).unwrap();
        }
        b"times" => msg::reply(unsafe { TIMES }, 0).map(|_| ()).unwrap(),
        _ => {
            let peer: ActorId = msg::load().unwrap();
            let pending = msg::send_bytes_with_gas_for_reply(
                peer,
                b"ping",
                20_000_000_000,
                0,
                10_000_000_000,
            )
            .unwrap();
            unsafe {
                EXPECTED = Some(pending.waiting_reply_to);
                TIMES.0 = exec::block_height();
            }
            let result = pending.up_to(Some(2)).unwrap().await;
            assert!(result.is_err());
            unsafe {
                TIMES.1 = exec::block_height();
            }
            msg::reply(unsafe { TIMES }, 0).unwrap();
        }
    }
}

fn observe() {
    if msg::reply_to().ok() == unsafe { EXPECTED }
        && msg::reply_code().is_ok_and(|c| c.is_success())
        && msg::load_bytes().unwrap() == b"pong"
    {
        unsafe {
            TIMES.2 = exec::block_height();
            TIMES.3 += 1;
        }
    }
}
