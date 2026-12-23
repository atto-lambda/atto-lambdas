//! Two independently compiled `actor-node` processes over TCP:
//! a receiver admitting through the #477 contract and a sender
//! speaking the versioned binary envelope.

use std::io::Read;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn free_addr() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

fn spawn_receiver(addr: &str, extra: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_actor-node"));
    cmd.env("ATTO_NODE_MODE", "receiver")
        .env("ATTO_NODE_ADDR", addr)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra {
        cmd.env(k, v);
    }
    cmd.spawn().unwrap()
}

fn run_sender(peer: &str, extra: &[(&str, &str)]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_actor-node"));
    cmd.env("ATTO_NODE_MODE", "sender")
        .env("ATTO_NODE_PEER", peer);
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "sender failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn kill_and_wait(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn two_processes_admit_then_fence_on_epoch_rotation() {
    let addr = free_addr();
    let mut receiver = spawn_receiver(&addr, &[]);
    std::thread::sleep(Duration::from_millis(200));

    let reply = run_sender(&addr, &[]);
    assert!(reply.starts_with("ADMITTED"), "got {reply:?}");

    // Epoch rotation on the receiver fences the old epoch.
    kill_and_wait(receiver);
    let mut receiver = spawn_receiver(&addr, &[("ATTO_NODE_EPOCH", "8")]);
    std::thread::sleep(Duration::from_millis(200));
    let reply = run_sender(&addr, &[]);
    assert!(reply.contains("REJECTED Fenced"), "got {reply:?}");
    kill_and_wait(receiver);
}

#[test]
fn signed_frames_admit_and_wrong_secret_is_rejected() {
    let addr = free_addr();
    let mut receiver = spawn_receiver(&addr, &[("ATTO_NODE_SECRET", "s3cret")]);
    std::thread::sleep(Duration::from_millis(200));
    let reply = run_sender(&addr, &[("ATTO_NODE_SECRET", "s3cret")]);
    assert!(reply.starts_with("ADMITTED"), "got {reply:?}");
    let reply = run_sender(&addr, &[("ATTO_NODE_SECRET", "wrong")]);
    assert!(reply.contains("REJECTED Auth"), "got {reply:?}");
    kill_and_wait(receiver);
}

#[test]
fn sender_fails_closed_when_receiver_is_down() {
    let addr = free_addr();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_actor-node"));
    cmd.env("ATTO_NODE_MODE", "sender")
        .env("ATTO_NODE_PEER", &addr);
    let out = cmd.output().unwrap();
    assert!(!out.status.success());
}
