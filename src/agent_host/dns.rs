//! PRD #2662 M5a: the names an agent in an actor looked up that its network
//! refused, so the deck can show them on the agent's card.
//!
//! Substrate refuses a name its egress policy does not allow by answering
//! `NXDOMAIN`, and records nothing anywhere. So the host runs a small DNS
//! stub on `127.0.0.1:53` (UDP and TCP), points `/etc/resolv.conf` at it, and
//! forwards every query to the nameserver it found there (the sandbox's
//! relay), returning the answer unchanged: blocking stays Substrate's job.
//! An `NXDOMAIN` for a name that matches no pattern of the agent's allow list
//! ([`NetWatch`]) is counted, and the host sends the daemon its table
//! ([`crate::agent_link::frame::Frame::NetBlocked`]).
//!
//! Substrate rewrites `/etc/resolv.conf` on every restore, so the host points
//! it at the stub again on every attach ([`point_resolv_conf`]); a lookup in
//! the moment between a restore and the next attach goes straight to the
//! relay, and only its signal is lost, never the block.
//!
//! The stub runs only as root in an actor ([`stub_wanted`]): the e2e direct
//! host shares the developer's machine, and its tests drive the table
//! through a file instead.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

use crate::agent_link::frame::{BlockedHost, ListStamp, NetAllow, NetBlocked};

/// Where the stub listens.
pub const STUB_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 53);

/// The system's resolver configuration.
pub const RESOLV_CONF: &str = "/etc/resolv.conf";

/// How long one forwarded query may take.
pub const FORWARD_LIMIT: Duration = Duration::from_secs(5);

/// The most names the table keeps; a further name is not counted.
pub const MAX_NAMES: usize = 256;

/// The DNS response code for a name that does not exist.
pub const NXDOMAIN: u8 = 3;

/// The agent's allow list and the refused names counted against it.
#[derive(Default)]
pub struct NetWatch {
    inner: Mutex<Watch>,
    /// Told each change of the table.
    pub changed: Notify,
}

#[derive(Default)]
struct Watch {
    allow: Vec<String>,
    /// Where `allow` stands among the lists the daemon gave.
    stamp: ListStamp,
    table: BTreeMap<String, (u32, u64)>,
}

impl NetWatch {
    fn lock(&self) -> std::sync::MutexGuard<'_, Watch> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The allow list a start or a network change since gave; replaces the
    /// one before. A counted name it covers is no longer counted, and one it
    /// no longer covers is counted again from its next refusal. A list older
    /// than the one here is dropped: a change sent before a restart can
    /// arrive after the restart's start (audit A15-1).
    pub fn set_allow(&self, allow: NetAllow) {
        let mut watch = self.lock();
        if allow.stamp < watch.stamp {
            tracing::debug!(stamp = ?allow.stamp, "agent host: dropped an older allow list");
            return;
        }
        watch.stamp = allow.stamp;
        watch.allow = allow.hosts;
        let allow = watch.allow.clone();
        let before = watch.table.len();
        watch
            .table
            .retain(|name, _| !crate::substrate::egress::allowed_by(&allow, name));
        if watch.table.len() != before {
            drop(watch);
            self.changed.notify_one();
        }
    }

    /// The allow list now.
    pub fn allow_list(&self) -> Vec<String> {
        self.lock().allow.clone()
    }

    /// Count a refused lookup of `name` at `now` (Unix seconds), unless the
    /// allow list covers it (a name the network allows but that does not
    /// exist is not a block). Answers whether it was counted.
    pub fn refused(&self, name: &str, now: u64) -> bool {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            return false;
        }
        let mut watch = self.lock();
        if crate::substrate::egress::allowed_by(&watch.allow, &name) {
            return false;
        }
        if !watch.table.contains_key(&name) && watch.table.len() >= MAX_NAMES {
            return false;
        }
        let entry = watch.table.entry(name).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
        drop(watch);
        self.changed.notify_one();
        true
    }

    /// The table, as the daemon is sent it.
    pub fn snapshot(&self) -> NetBlocked {
        NetBlocked {
            hosts: self
                .lock()
                .table
                .iter()
                .map(|(name, (count, last))| BlockedHost {
                    name: name.clone(),
                    count: *count,
                    last: *last,
                })
                .collect(),
        }
    }
}

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// The question name and response code of a DNS response, `None` when it is
/// not one this can read.
pub fn read_response(message: &[u8]) -> Option<(String, u8)> {
    if message.len() < 12 {
        return None;
    }
    // QR set: a response.
    if message[2] & 0x80 == 0 {
        return None;
    }
    let rcode = message[3] & 0x0f;
    let questions = u16::from_be_bytes([message[4], message[5]]);
    if questions == 0 {
        return None;
    }
    let mut at = 12;
    let mut labels: Vec<String> = Vec::new();
    loop {
        let len = *message.get(at)? as usize;
        at += 1;
        if len == 0 {
            break;
        }
        // A question name is not compressed; anything else is unreadable.
        if len & 0xc0 != 0 {
            return None;
        }
        let label = message.get(at..at + len)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        at += len;
        if at > 255 + 12 {
            return None;
        }
    }
    Some((labels.join("."), rcode))
}

/// The first nameserver in a `resolv.conf` text.
pub fn first_nameserver(text: &str) -> Option<IpAddr> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("nameserver"))
            .then(|| words.next()?.parse().ok())
            .flatten()
    })
}

/// `text` with its nameservers replaced by the stub's, every other line
/// kept.
pub fn pointed_at_stub(text: &str) -> String {
    let mut out = format!("nameserver {}\n", STUB_ADDR.ip());
    for line in text.lines() {
        if line.split_whitespace().next() != Some("nameserver") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Point the resolver configuration at `path` to the stub. Answers the
/// nameserver it named before when that was not already the stub (the
/// upstream to forward to), `None` when it already pointed at the stub.
pub fn point_resolv_conf(path: &Path) -> std::io::Result<Option<IpAddr>> {
    let text = std::fs::read_to_string(path)?;
    let upstream = first_nameserver(&text);
    if upstream == Some(STUB_ADDR.ip()) {
        return Ok(None);
    }
    std::fs::write(path, pointed_at_stub(&text))?;
    Ok(upstream)
}

/// Whether this host runs the stub: as root, in an actor (it has a claim
/// file), unless `DOT_AGENT_DECK_HOST_DNS=off`.
pub fn stub_wanted(in_actor: bool) -> bool {
    // SAFETY: `geteuid(2)` has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    in_actor
        && root
        && !std::env::var("DOT_AGENT_DECK_HOST_DNS").is_ok_and(|v| v.eq_ignore_ascii_case("off"))
}

/// Where queries go: the nameserver `resolv.conf` named before the stub.
pub type Upstream = Arc<Mutex<Option<SocketAddr>>>;

/// Count `answer`'s name when it is a refusal.
fn note(watch: &NetWatch, answer: &[u8]) {
    if let Some((name, rcode)) = read_response(answer)
        && rcode == NXDOMAIN
    {
        watch.refused(&name, now());
    }
}

/// Serve the stub on `addr` until the host exits: UDP and TCP, each query
/// forwarded to `upstream` and its answer returned unchanged.
pub async fn serve(
    addr: SocketAddr,
    watch: Arc<NetWatch>,
    upstream: Upstream,
) -> std::io::Result<()> {
    let udp = Arc::new(tokio::net::UdpSocket::bind(addr).await?);
    let tcp = tokio::net::TcpListener::bind(addr).await?;
    let (w, u) = (Arc::clone(&watch), Arc::clone(&upstream));
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, from)) = udp.recv_from(&mut buf).await else {
                continue;
            };
            let query = buf[..n].to_vec();
            let (udp, w, u) = (Arc::clone(&udp), Arc::clone(&w), Arc::clone(&u));
            tokio::spawn(async move {
                if let Some(answer) = forward_udp(&query, &u).await {
                    note(&w, &answer);
                    let _ = udp.send_to(&answer, from).await;
                }
            });
        }
    });
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = tcp.accept().await else {
                continue;
            };
            let (w, u) = (Arc::clone(&watch), Arc::clone(&upstream));
            tokio::spawn(async move {
                let _ = tokio::time::timeout(FORWARD_LIMIT * 4, serve_tcp(stream, &w, &u)).await;
            });
        }
    });
    Ok(())
}

fn upstream_of(upstream: &Upstream) -> Option<SocketAddr> {
    *upstream.lock().unwrap_or_else(|e| e.into_inner())
}

async fn forward_udp(query: &[u8], upstream: &Upstream) -> Option<Vec<u8>> {
    let to = upstream_of(upstream)?;
    let bind: SocketAddr = if to.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = tokio::net::UdpSocket::bind(bind).await.ok()?;
    socket.send_to(query, to).await.ok()?;
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(FORWARD_LIMIT, socket.recv(&mut buf))
        .await
        .ok()?
        .ok()?;
    buf.truncate(n);
    Some(buf)
}

async fn serve_tcp(
    mut stream: tokio::net::TcpStream,
    watch: &NetWatch,
    upstream: &Upstream,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let to = upstream_of(upstream).ok_or_else(|| std::io::Error::other("no upstream"))?;
    let mut up = tokio::time::timeout(FORWARD_LIMIT, tokio::net::TcpStream::connect(to))
        .await
        .map_err(|_| std::io::Error::other("upstream timed out"))??;
    loop {
        let mut len = [0u8; 2];
        if stream.read_exact(&mut len).await.is_err() {
            return Ok(());
        }
        let mut query = vec![0u8; u16::from_be_bytes(len) as usize];
        stream.read_exact(&mut query).await?;
        up.write_all(&len).await?;
        up.write_all(&query).await?;
        let mut alen = [0u8; 2];
        tokio::time::timeout(FORWARD_LIMIT, up.read_exact(&mut alen))
            .await
            .map_err(|_| std::io::Error::other("upstream timed out"))??;
        let mut answer = vec![0u8; u16::from_be_bytes(alen) as usize];
        up.read_exact(&mut answer).await?;
        note(watch, &answer);
        stream.write_all(&alen).await?;
        stream.write_all(&answer).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// A DNS message for `name`: a query, or with `rcode` a response.
    fn message(name: &str, rcode: Option<u8>) -> Vec<u8> {
        let mut m = vec![0x12, 0x34];
        match rcode {
            Some(rc) => m.extend_from_slice(&[0x81, 0x80 | rc]),
            None => m.extend_from_slice(&[0x01, 0x00]),
        }
        m.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.') {
            m.push(label.len() as u8);
            m.extend_from_slice(label.as_bytes());
        }
        m.extend_from_slice(&[0, 0, 1, 0, 1]);
        m
    }

    /// Scenario: Ask the host's DNS stub over TCP, as a resolver does for a long answer, against a stand-in upstream that answers one name and refuses another (PRD #2662 M5a, review R11-7). Two queries on one connection each come back length-framed and unchanged, and the refused name is counted as blocked, as over UDP.
    #[spec("substrate/net/002")]
    #[tokio::test]
    async fn net_002_the_stub_forwards_tcp_framed_and_counts_its_refusals() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let upstream_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_tcp.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut conn, _) = upstream_tcp.accept().await.unwrap();
            loop {
                let mut len = [0u8; 2];
                if conn.read_exact(&mut len).await.is_err() {
                    return;
                }
                let mut answer = vec![0u8; u16::from_be_bytes(len) as usize];
                conn.read_exact(&mut answer).await.unwrap();
                answer[2] |= 0x80;
                if String::from_utf8_lossy(&answer).contains("blocked") {
                    answer[3] = (answer[3] & 0xf0) | NXDOMAIN;
                }
                conn.write_all(&len).await.unwrap();
                conn.write_all(&answer).await.unwrap();
            }
        });
        let watch = Arc::new(NetWatch::default());
        let upstream: Upstream = Arc::new(Mutex::new(Some(upstream_addr)));
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stub = probe.local_addr().unwrap();
        drop(probe);
        serve(stub, Arc::clone(&watch), upstream).await.unwrap();

        let mut client = tokio::net::TcpStream::connect(stub).await.unwrap();
        for name in ["ok.example.test", "pypi.blocked.test"] {
            let query = message(name, None);
            client
                .write_all(&(query.len() as u16).to_be_bytes())
                .await
                .unwrap();
            client.write_all(&query).await.unwrap();
            let mut len = [0u8; 2];
            tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut len))
                .await
                .expect("answered")
                .unwrap();
            let mut answer = vec![0u8; u16::from_be_bytes(len) as usize];
            client.read_exact(&mut answer).await.unwrap();
            assert_eq!(&answer[4..], &query[4..], "{name} returned unchanged");
            let rcode = read_response(&answer).map(|(_, rc)| rc);
            assert_eq!(
                rcode,
                Some(if name.contains("blocked") {
                    NXDOMAIN
                } else {
                    0
                })
            );
        }
        let table = watch.snapshot();
        assert_eq!(table.hosts.len(), 1, "{table:?}");
        assert_eq!(table.hosts[0].name, "pypi.blocked.test");
    }

    /// Scenario: Run the host's DNS stub against a stand-in upstream that answers one name and refuses another, with an allow list that names one of the refused names. Every answer comes back to the asker unchanged, a refusal is counted only for a name outside the allow list, allowing a host clears it from the table, and pointing a resolver file at the stub keeps its other lines and finds the upstream again after a restore rewrote it.
    #[spec("substrate/net/002")]
    #[tokio::test]
    async fn net_002_the_stub_forwards_unchanged_and_counts_refusals() {
        // The stand-in upstream: NXDOMAIN for anything under "blocked", a
        // plain answer otherwise.
        let upstream_socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 512];
            loop {
                let (n, from) = upstream_socket.recv_from(&mut buf).await.unwrap();
                let mut answer = buf[..n].to_vec();
                answer[2] |= 0x80;
                let text = String::from_utf8_lossy(&answer);
                if text.contains("blocked") {
                    answer[3] = (answer[3] & 0xf0) | NXDOMAIN;
                }
                upstream_socket.send_to(&answer, from).await.unwrap();
            }
        });
        let watch = Arc::new(NetWatch::default());
        watch.set_allow(NetAllow {
            hosts: vec!["*.allowed-blocked.test".to_string(), "pypi.org".to_string()],
            ..NetAllow::default()
        });
        let upstream: Upstream = Arc::new(Mutex::new(Some(upstream_addr)));
        // An unused port on loopback for the stub.
        let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let stub = probe.local_addr().unwrap();
        drop(probe);
        serve(stub, Arc::clone(&watch), upstream).await.unwrap();

        let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ask = |name: &'static str| {
            let client = &client;
            async move {
                let query = message(name, None);
                client.send_to(&query, stub).await.unwrap();
                let mut buf = vec![0u8; 512];
                let n = tokio::time::timeout(Duration::from_secs(5), client.recv(&mut buf))
                    .await
                    .expect("answered")
                    .unwrap();
                buf.truncate(n);
                (query, buf)
            }
        };
        let (query, answer) = ask("ok.example.test").await;
        assert_eq!(
            read_response(&answer),
            Some(("ok.example.test".to_string(), 0))
        );
        assert_eq!(&answer[4..], &query[4..], "returned unchanged");
        let (_, answer) = ask("pypi.blocked.test").await;
        assert_eq!(
            read_response(&answer).map(|(_, rc)| rc),
            Some(NXDOMAIN),
            "the refusal reaches the agent"
        );
        ask("pypi.blocked.test").await;
        ask("api.allowed-blocked.test").await;
        let table = watch.snapshot();
        assert_eq!(table.hosts.len(), 1, "{table:?}");
        assert_eq!(table.hosts[0].name, "pypi.blocked.test");
        assert_eq!(table.hosts[0].count, 2);
        assert!(table.hosts[0].last > 0);

        // Reading responses: a query is not one; a refusal names its name.
        assert_eq!(read_response(&message("x.test", None)), None);
        assert_eq!(
            read_response(&message("A.Test", Some(3))),
            Some(("A.Test".to_string(), 3))
        );
        assert_eq!(read_response(&[0; 5]), None);

        // Counting rules, and allowing clears.
        assert!(watch.refused("Files.Example.ORG.", 7));
        assert!(
            !watch.refused("pypi.org", 7),
            "an allowed name is not a block"
        );
        let mut list = watch.allow_list();
        list.push("files.example.org".to_string());
        watch.set_allow(NetAllow {
            hosts: list,
            ..NetAllow::default()
        });
        assert!(
            watch
                .snapshot()
                .hosts
                .iter()
                .all(|h| h.name != "files.example.org")
        );
        assert!(
            watch
                .allow_list()
                .contains(&"files.example.org".to_string())
        );
        assert!(!watch.refused("files.example.org", 8));

        // The resolver file: other lines kept, the upstream found again
        // after a restore rewrote it.
        let dir = crate::test_temp::tempdir().unwrap();
        let conf = dir.path().join("resolv.conf");
        std::fs::write(
            &conf,
            "search ns.svc\nnameserver 169.254.17.1\noptions ndots:5\n",
        )
        .unwrap();
        assert_eq!(
            point_resolv_conf(&conf).unwrap(),
            Some("169.254.17.1".parse().unwrap())
        );
        let text = std::fs::read_to_string(&conf).unwrap();
        assert_eq!(
            text,
            "nameserver 127.0.0.1\nsearch ns.svc\noptions ndots:5\n"
        );
        assert_eq!(
            point_resolv_conf(&conf).unwrap(),
            None,
            "already the stub's"
        );
        std::fs::write(&conf, "nameserver 169.254.17.1\n").unwrap();
        assert_eq!(
            point_resolv_conf(&conf).unwrap(),
            Some("169.254.17.1".parse().unwrap())
        );
    }
}
