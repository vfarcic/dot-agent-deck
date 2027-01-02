//! iroh inside the lockdown (PRD #3113): `phone-net` comes up as a program and
//! listens where the daemon said, and the probe carries bytes with iroh and is
//! refused everything that it was refused without iroh.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[allow(dead_code, reason = "the tests of the lockdown use the rest")]
#[path = "harness/mod.rs"]
mod harness;

use std::io::{BufRead, BufReader, Lines, PipeReader, PipeWriter, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};

use dot_agent_deck_phone_net::endpoint::ALPN;
use dot_agent_deck_phone_net::pipe::{
    self, Admit, FromChild, Key, Lockdown, Network, PipeError, Relay, Start, ToChild,
};
use dot_agent_deck_phone_net::{Refusal, Tcp, spawn};
use dot_agent_deck_phone_relay::Relay as LocalRelay;
use harness::{PATIENCE, PROBE, Patient, Process};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, NetReportConfig, RelayMap, RelayMode, RelayUrl, SecretKey};

/// A build of `phone-net` without the test controls, where the caller made
/// one. Cargo builds the other for the tests, with the controls.
fn program() -> PathBuf {
    match std::env::var_os("PHONE_NET_WITHOUT_CONTROLS") {
        Some(path) => path.into(),
        None => env!("CARGO_BIN_EXE_phone-net").into(),
    }
}

const KEY: [u8; 32] = [7; 32];
const HERE: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// `phone-net` with the daemon's ends of its pipes.
struct PhoneNet {
    process: Process,
    to_child: PipeWriter,
    from_child: Patient<PipeReader>,
    _state: tempfile::TempDir,
}

impl PhoneNet {
    fn spawn() -> Self {
        let (child, pipe) = spawn(&program()).unwrap();
        Self {
            process: Process(child),
            to_child: pipe.to_child,
            from_child: Patient(pipe.from_child),
            _state: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
        }
    }

    fn start(relay_port: Option<u16>, network: Network) -> Self {
        let mut all = Self::spawn();
        all.send(&all.lockdown(relay_port));
        all.send(&ToChild::Start(start(network)));
        all
    }

    fn lockdown(&self, relay_port: Option<u16>) -> ToChild {
        ToChild::Lockdown(Lockdown {
            state_dir: self._state.path().to_owned(),
            relay_port,
        })
    }

    /// A process that ended already tells why by its exit code.
    fn send(&mut self, frame: &ToChild) {
        match pipe::write(&mut self.to_child, frame) {
            Ok(()) | Err(PipeError::Closed) => (),
            Err(error) => panic!("{error}"),
        }
    }

    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    fn ready(mut self, tcp: Tcp) -> Self {
        match pipe::read(&mut self.from_child) {
            Ok(FromChild::Ready(applied)) => assert_eq!(applied.tcp, tcp),
            other => panic!("{other:?}, {}", self.process.wait()),
        }
        self
    }

    /// It ends with this reason and has said nothing.
    fn refuses(mut self, refusal: Refusal, what: &str) {
        let said = pipe::read::<FromChild>(&mut self.from_child);
        assert!(matches!(said, Err(PipeError::Closed)), "{what}: {said:?}");
        let status = self.process.wait();
        let got = status.code().and_then(Refusal::from_exit_code);
        assert_eq!(got, Some(refusal), "{what}: {status}");
    }

    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    fn end(self) {
        let Self {
            mut process,
            to_child,
            ..
        } = self;
        drop(to_child);
        assert_eq!(process.wait().code(), Some(0));
    }
}

fn start(network: Network) -> Start {
    Start {
        key: Key::new(KEY),
        network,
        admit: Admit::default(),
    }
}

fn direct(addresses: &[SocketAddr]) -> Network {
    Network::Direct {
        listen: addresses.to_vec(),
    }
}

fn through(relay: &LocalRelay) -> Network {
    Network::Relay {
        relays: vec![Relay {
            url: relay.url(),
            addresses: vec![],
        }],
        local: vec![HERE.into()],
    }
}

/// A port that is free at this moment.
fn free_port() -> u16 {
    let socket = UdpSocket::bind((HERE, 0)).unwrap();
    socket.local_addr().unwrap().port()
}

#[cfg_attr(not(target_os = "linux"), expect(dead_code))]
/// The address with which this computer reaches others, if it has one.
fn other_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The phone's side.
async fn dialer(relay: Option<&LocalRelay>) -> Endpoint {
    let mut builder = Endpoint::builder(presets::Empty)
        .crypto_provider(rustls::crypto::aws_lc_rs::default_provider().into())
        .net_report_config(reports());
    if let Some(relay) = relay {
        let url: RelayUrl = relay.url().parse().unwrap();
        builder = builder
            .clear_ip_transports()
            .relay_mode(RelayMode::Custom(RelayMap::from(url)));
    }
    builder.bind().await.unwrap()
}

fn reports() -> NetReportConfig {
    let mut reports = NetReportConfig::minimal();
    reports.https_probes = true;
    reports
}

fn deck() -> EndpointAddr {
    EndpointAddr::new(SecretKey::from_bytes(&KEY).public())
}

/// Sends bytes and gets them back.
async fn exchange(connection: &Connection, count: usize) {
    let (mut to, mut from) = connection.open_bi().await.unwrap();
    let sent: Vec<u8> = (0..count).map(|at| (at % 251) as u8).collect();
    let (wrote, got) = tokio::join!(
        async {
            to.write_all(&sent).await?;
            to.finish().unwrap();
            Ok::<_, iroh::endpoint::WriteError>(())
        },
        from.read_to_end(count + 1)
    );
    wrote.unwrap();
    assert!(got.unwrap() == sent, "other bytes came back");
}

fn block_on<T>(task: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(PATIENCE, task)
            .await
            .expect("too slow")
    })
}

/// Scenario: The daemon starts `phone-net` without a relay and names one
/// address and port. It says that it is ready and has that port there and at no
/// other address, for IPv4 and for IPv6. It ends when the daemon closes the
/// pipe, and the port is free again.
#[cfg(target_os = "linux")]
#[test]
fn without_a_relay_it_listens_at_the_chosen_address_alone() {
    let others = [Some(IpAddr::from([127, 0, 0, 2])), other_address()];
    for here in [IpAddr::from(HERE), IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])] {
        let at = SocketAddr::new(here, free_port());
        let phone_net = PhoneNet::start(None, direct(&[at])).ready(Tcp::Refused);
        assert!(UdpSocket::bind(at).is_err(), "nothing listens at {at}");
        // macOS has no second address of its own in 127/8.
        for other in others.iter().flatten() {
            if let Err(error) = UdpSocket::bind((*other, at.port()))
                && error.kind() == std::io::ErrorKind::AddrInUse
            {
                panic!("it also listens at {other}");
            }
        }
        phone_net.end();
        UdpSocket::bind(at).expect("the port is free again");
    }
}

/// Scenario: The port that the daemon named is taken, or the address is not
/// this computer's. `phone-net` ends with a reason that the clients can show.
#[test]
fn a_port_or_an_address_that_it_cannot_have_is_a_reason_of_its_own() {
    let taken = UdpSocket::bind((HERE, 0)).unwrap();
    let at = taken.local_addr().unwrap();
    PhoneNet::start(None, direct(&[at])).refuses(Refusal::PortInUse, "a port in use");
    let elsewhere = "192.0.2.1:47821".parse().unwrap();
    PhoneNet::start(None, direct(&[elsewhere])).refuses(Refusal::NoAddress, "not ours");
}

/// Scenario: The daemon and `phone-net` are of different builds, and what the
/// daemon says does not fit: a field named like one of the test controls, the
/// frames in another order, or a relay at another port than the lockdown's.
/// `phone-net` ends without opening anything.
#[test]
fn what_it_does_not_understand_ends_it() {
    let at = SocketAddr::from((HERE, free_port()));
    let frame = |frame: &ToChild| {
        let mut bytes = Vec::new();
        pipe::write(&mut bytes, frame).unwrap();
        bytes
    };
    for name in ["sandbox", "check", "rules", "landlock", "seccomp", "hole"] {
        for in_start in [false, true] {
            let mut phone_net = PhoneNet::spawn();
            let frames = [
                frame(&phone_net.lockdown(None)),
                frame(&ToChild::Start(start(direct(&[at])))),
            ];
            for (is_start, mut bytes) in [false, true].into_iter().zip(frames) {
                if is_start == in_start {
                    let field = format!("\"{name}\":\"no\",");
                    bytes.splice(10..10, field.bytes());
                    let length = (bytes.len() - 9) as u32;
                    bytes[5..9].copy_from_slice(&length.to_be_bytes());
                }
                let _ = phone_net.to_child.write_all(&bytes);
            }
            phone_net.refuses(Refusal::Start, name);
        }
    }

    let mut phone_net = PhoneNet::spawn();
    phone_net.send(&ToChild::Start(start(direct(&[at]))));
    phone_net.refuses(Refusal::Start, "no lockdown first");

    let relay = Network::Relay {
        relays: vec![Relay {
            url: "https://relay.example:8443".to_owned(),
            addresses: vec![],
        }],
        local: vec![],
    };
    for (port, network, what) in [
        (Some(443), relay.clone(), "another port"),
        (None, relay, "no TCP"),
        (Some(443), direct(&[at]), "TCP without a relay"),
        (
            None,
            direct(&["0.0.0.0:47821".parse().unwrap()]),
            "anywhere",
        ),
    ] {
        PhoneNet::start(port, network).refuses(Refusal::Start, what);
    }

    // Both frames come once.
    #[cfg(target_os = "linux")]
    {
        let mut phone_net = PhoneNet::start(None, direct(&[at])).ready(Tcp::Refused);
        phone_net.send(&phone_net.lockdown(None));
        assert_eq!(
            phone_net.process.wait().code(),
            Some(Refusal::Pipe.exit_code())
        );
    }
}

/// Scenario: A relay runs on this computer and `phone-net` connects to it. A
/// stranger who can use the relay only asks for the deck, and `phone-net`
/// answers with a refusal. Without a relay a stranger gets the same answer at
/// the deck's address. Nobody is let in yet.
#[cfg(target_os = "linux")]
#[test]
fn it_answers_through_the_relay_and_directly() {
    let relay = LocalRelay::start().unwrap();
    let phone_net = PhoneNet::start(Some(relay.port()), through(&relay)).ready(Tcp::RelayPort);
    let refused = |answer: Result<Connection, _>| {
        let error: iroh::endpoint::ConnectError = answer.expect_err("it let a stranger in");
        let text = error.to_string();
        assert!(
            text.contains("refused to accept a new connection"),
            "{text}"
        );
    };
    block_on(async {
        let phone = dialer(Some(&relay)).await;
        let deck = deck().with_relay_url(relay.url().parse().unwrap());
        refused(phone.connect(deck, ALPN).await);
        phone.close().await;
    });
    phone_net.end();

    let at = SocketAddr::from((HERE, free_port()));
    let phone_net = PhoneNet::start(None, direct(&[at])).ready(Tcp::Refused);
    block_on(async {
        let phone = dialer(None).await;
        refused(phone.connect(deck().with_ip_addr(at), ALPN).await);
        phone.close().await;
    });
    phone_net.end();
}

/// The phone's side is another crate, which does not know this one.
#[test]
fn both_sides_name_the_same_protocol() {
    assert_eq!(dot_agent_deck_phone_client::dial::ALPN, ALPN);
    let id = dot_agent_deck_phone_client::dial::Dialer::id_of(KEY);
    assert_eq!(id, *deck().id.as_bytes());
}

/// The probe with an endpoint.
struct Probe {
    _process: Process,
    _to_child: PipeWriter,
    _state: tempfile::TempDir,
    lines: Lines<BufReader<Patient<PipeReader>>>,
}

impl Probe {
    /// So many connections are echoed, and then the attempts are made.
    fn start(
        extra: &str,
        relay_port: Option<u16>,
        network: Network,
        connections: usize,
        attempts: &[&str],
    ) -> Self {
        let state = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let (child, mut pipe) = spawn(Path::new(PROBE)).unwrap();
        let mut request = format!(
            "{extra}state_dir={}\nendpoint={}\necho={connections}\nrun={}\n",
            state.path().display(),
            serde_json::to_string(&start(network)).unwrap(),
            attempts.join(","),
        );
        if let Some(port) = relay_port {
            request += &format!("relay_port={port}\nallowed={port}\n");
        }
        pipe.to_child
            .write_all(format!("{request}\n").as_bytes())
            .unwrap();
        let mut probe = Self {
            _process: Process(child),
            _to_child: pipe.to_child,
            _state: state,
            lines: BufReader::new(Patient(pipe.from_child)).lines(),
        };
        let ready = probe.line();
        assert!(ready.starts_with("ready "), "{ready}");
        assert_eq!(probe.line(), "iroh");
        probe
    }

    fn line(&mut self) -> String {
        match self.lines.next() {
            Some(line) => line.unwrap(),
            None => panic!("it ended: {}", self._process.wait()),
        }
    }
}

/// Seatbelt refuses everything on this computer, so the relay and the phone
/// that run here need these. The self-check finds the first one, and is left
/// out where a test uses it.
#[cfg(target_os = "macos")]
const RELAY_HERE: &str = "check=no\nrules=(allow system-socket (socket-domain AF_ROUTE)) (allow network-outbound (remote tcp \"localhost:*\") (remote udp \"localhost:*\"))\n";
#[cfg(target_os = "macos")]
const PHONE_HERE: &str = "rules=(allow system-socket (socket-domain AF_ROUTE)) (allow network-outbound (remote udp \"localhost:*\"))\n";
#[cfg(target_os = "linux")]
const RELAY_HERE: &str = "";
#[cfg(target_os = "linux")]
const PHONE_HERE: &str = "";

const MEGABYTE: usize = 1 << 20;

/// Scenario: A phone sends a megabyte to the locked-down process and gets it
/// back, first through a relay on this computer and then, without one, at the
/// process's own address, over IPv4 and IPv6. On macOS the lockdown has a rule
/// for this computer's own addresses taken back, because all of it runs here.
#[test]
fn iroh_carries_bytes_inside_the_lockdown() {
    let relay = LocalRelay::start().unwrap();
    let port = Some(relay.port());
    let mut probe = Probe::start(RELAY_HERE, port, through(&relay), 1, &["udp"]);
    block_on(async {
        let phone = dialer(Some(&relay)).await;
        let deck = deck().with_relay_url(relay.url().parse().unwrap());
        let connection = phone.connect(deck, ALPN).await.unwrap();
        exchange(&connection, MEGABYTE).await;
        phone.close().await;
    });
    assert_eq!(probe.line(), "echoed");

    for here in [IpAddr::from(HERE), IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])] {
        let at = SocketAddr::new(here, free_port());
        let mut probe = Probe::start(PHONE_HERE, None, direct(&[at]), 1, &["udp"]);
        block_on(async {
            let phone = dialer(None).await;
            let connection = phone.connect(deck().with_ip_addr(at), ALPN).await.unwrap();
            exchange(&connection, MEGABYTE).await;
            phone.close().await;
        });
        assert_eq!(probe.line(), "echoed");
    }
}

/// Scenario: With a relay and direct ways allowed, a phone connects through
/// the relay, and the bytes soon go directly: the process was told this
/// computer's address by the daemon, because it cannot ask the system.
#[cfg(target_os = "linux")]
#[test]
fn a_connection_through_the_relay_becomes_direct() {
    let relay = LocalRelay::start().unwrap();
    let port = Some(relay.port());
    let mut probe = Probe::start(RELAY_HERE, port, through(&relay), 1, &["udp"]);
    block_on(async {
        let url: RelayUrl = relay.url().parse().unwrap();
        let phone = Endpoint::builder(presets::Empty)
            .crypto_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .net_report_config(reports())
            .relay_mode(RelayMode::Custom(RelayMap::from(url.clone())))
            .bind()
            .await
            .unwrap();
        let connection = phone
            .connect(deck().with_relay_url(url), ALPN)
            .await
            .unwrap();
        loop {
            let direct = connection
                .paths()
                .iter()
                .any(|p| p.is_selected() && p.is_ip());
            if direct {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        exchange(&connection, MEGABYTE).await;
        phone.close().await;
    });
    assert_eq!(probe.line(), "echoed");
}
