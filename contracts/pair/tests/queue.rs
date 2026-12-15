use gtest::{Program, System};
use sails_rs::prelude::*;
use std::process::Command;

#[test]
fn gear_delivers_correlated_reply_after_timeout() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/queue");
    let target = std::path::Path::new(env!("OUT_DIR")).join("queue");
    assert!(Command::new(env!("CARGO"))
        .current_dir(dir)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "-C link-arg=--import-memory")
        .args([
            "build",
            "--locked",
            "--release",
            "--target",
            "wasm32v1-none",
            "--target-dir"
        ])
        .arg(&target)
        .status()
        .unwrap()
        .success());
    let file = target.join("wasm32v1-none/release/queue_probe.wasm");
    let system = System::new();
    let user = 42u64;
    system.mint_to(user, 1_000_000_000_000_000);
    let observer = Program::from_file(&system, &file);
    let peer = Program::from_file(&system, &file);
    for program in [&observer, &peer] {
        let id = program.send_bytes(user, []);
        assert!(system.run_next_block().succeed.contains(&id));
    }
    let id = observer.send(user, peer.id());
    let mut timeout = None;
    for _ in 0..12 {
        let block = system.run_next_block();
        assert!(block.failed.is_empty(), "{block:?}");
        for entry in block.log().iter().filter(|l| l.reply_to() == Some(id)) {
            let times = <(u32, u32, u32, u32)>::decode(&mut entry.payload()).unwrap();
            assert_eq!(times.1, times.0 + 2);
            assert_eq!((times.2, times.3), (0, 0));
            timeout = Some((times.0, times.1));
        }
    }
    let query = observer.send_bytes(user, b"times");
    let block = system.run_next_block();
    let reply = block
        .log()
        .iter()
        .find(|l| l.reply_to() == Some(query))
        .unwrap();
    let (sent, expired, received, count) =
        <(u32, u32, u32, u32)>::decode(&mut reply.payload()).unwrap();
    assert_eq!(timeout, Some((sent, expired)));
    assert!(received >= sent + 6 && received > expired);
    assert_eq!(count, 1);
    println!("Gear ping sent={sent} expired={expired} pong={received} count={count}");
}
