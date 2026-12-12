use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::common;
use dot_agent_deck::agent_host::{E2E_DROP_LINK_FILE, E2E_STATUS_FILE};
use dot_agent_deck::daemon_client::AttachConnection;
use serde_json::Value;

pub const LIMIT: Duration = Duration::from_secs(20);

pub fn status(dir: &Path) -> Value {
    std::fs::read(dir.join(E2E_STATUS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

pub fn wait_status(dir: &Path, description: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    assert!(
        common::wait_until(LIMIT, || predicate(&status(dir))),
        "{description}; status: {}; host log: {}",
        status(dir),
        std::fs::read_to_string(dir.join("host.log")).unwrap_or_default()
    );
    status(dir)
}

/// Prints a direct host's log and status when the test holding it panics,
/// before the daemon's scratch directory, which holds them, is removed: a
/// refused hook peer, a dropped connection or a failed relay is logged
/// there and nowhere else.
pub struct HostLogOnPanic(pub PathBuf);

impl Drop for HostLogOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "--- agent host status ({}) ---\n{}\n--- agent host log ---\n{}--- end of agent host log ---",
                self.0.display(),
                status(&self.0),
                std::fs::read_to_string(self.0.join("host.log"))
                    .unwrap_or_else(|e| format!("(unreadable: {e})\n"))
            );
        }
    }
}

pub fn host_dir(home: &Path, pane: &str) -> PathBuf {
    let pointer = home
        .parent()
        .unwrap()
        .join("state/sd")
        .join(format!("{pane}.current"));
    assert!(
        common::wait_for_path(&pointer, LIMIT),
        "host pointer: {}",
        pointer.display()
    );
    PathBuf::from(std::fs::read_to_string(pointer).unwrap())
}

pub fn cut(dir: &Path) -> Value {
    wait_status(dir, "the link is attached before cutting it", |s| {
        s["attached"] == true && s["state"] == "running"
    });
    std::fs::write(dir.join(E2E_DROP_LINK_FILE), "cut").unwrap();
    wait_status(dir, "the live link must detach", |s| s["attached"] == false)
}

pub fn restore(dir: &Path) -> Value {
    std::fs::remove_file(dir.join(E2E_DROP_LINK_FILE)).unwrap();
    wait_status(dir, "the daemon must attach again", |s| {
        s["attached"] == true && s["attaches"] == 2
    })
}

pub async fn output_until(connection: &mut AttachConnection, seen: &mut String, marker: &str) {
    tokio::time::timeout(LIMIT, async {
        while !seen.contains(marker) {
            let bytes = connection
                .next_output()
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("pane ended before {marker:?}: {seen:?}"));
            seen.push_str(&String::from_utf8_lossy(&bytes));
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {marker:?} in attached client output: {seen:?}"));
}

pub async fn output_to_end(connection: &mut AttachConnection, seen: &mut String) {
    tokio::time::timeout(LIMIT, async {
        while let Some(bytes) = connection.next_output().await.unwrap() {
            seen.push_str(&String::from_utf8_lossy(&bytes));
        }
    })
    .await
    .unwrap_or_else(|_| panic!("stopped pane did not end its stream: {seen:?}"));
}

pub fn assert_once_in_order(text: &str, expected: &[&str]) {
    let lines: Vec<_> = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let actual: Vec<_> = lines
        .into_iter()
        .filter(|line| expected.contains(line))
        .collect();
    assert_eq!(
        actual, expected,
        "sentinel lines must arrive exactly once, in order:\n{text}"
    );
}

pub struct HostProcess {
    child: Child,
    pub dir: PathBuf,
}

impl HostProcess {
    pub fn spawn(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let log = std::fs::File::create(dir.join("host.log")).unwrap();
        let child = Command::new(common::contained_deck_binary())
            .args(["agent-host", "--listen", "tcp:127.0.0.1:0", "--state"])
            .arg(dir)
            .arg("--hook-socket")
            .arg(dir.join("h.sock"))
            .arg("--home")
            .arg(dir.join("home"))
            .arg("--work")
            .arg(dir.join("work"))
            .arg("--exe")
            .arg(common::contained_deck_binary())
            .arg("--exit-with-parent")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("OTEL_SDK_DISABLED", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let host = Self {
            child,
            dir: dir.into(),
        };
        assert!(common::wait_for_path(&dir.join("listen-addr"), LIMIT));
        wait_status(dir, "a host boots empty without an attach", |s| {
            s["state"] == "empty"
        });
        host
    }

    pub fn address(&self) -> std::net::SocketAddr {
        std::fs::read_to_string(self.dir.join("listen-addr"))
            .unwrap()
            .strip_prefix("tcp:")
            .unwrap()
            .parse()
            .unwrap()
    }

    pub fn assert_ready(&self) {
        let mut connection = std::net::TcpStream::connect(self.address()).unwrap();
        connection.set_read_timeout(Some(LIMIT)).unwrap();
        connection
            .write_all(b"GET /readyz HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut reply = String::new();
        connection.read_to_string(&mut reply).unwrap();
        assert!(
            reply.starts_with("HTTP/1.1 200") && reply.ends_with("ok"),
            "{reply}"
        );
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        // The unreaped child owns this pid, including during panic cleanup.
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        let child = std::cell::RefCell::new(&mut self.child);
        if !common::wait_until(Duration::from_secs(3), || {
            child.borrow_mut().try_wait().ok().flatten().is_some()
        }) {
            let _ = child.borrow_mut().kill();
        }
        let _ = child.borrow_mut().wait();
    }
}
