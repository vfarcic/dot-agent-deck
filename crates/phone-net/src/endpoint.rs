//! The iroh endpoint of the locked-down process.
//!
//! It is built from an empty preset: it looks up no address, publishes none,
//! and knows the relays that the daemon named and no others. iroh would also
//! read the system's interfaces, routes and name servers. The lockdown refuses
//! that, so the daemon sends what is needed of it ([`Network`]).

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use iroh::dns::{BoxIter, DnsError, DnsResolver, Resolver, TxtRecordData};
use iroh::endpoint::{BindOpts, presets};
use iroh::{NetReportConfig, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey};
use url::Url;

use crate::pipe::{Moved, Network, Relay, Start};
use crate::{Confined, Refusal};

/// What both sides of a connection between a phone and a deck name. The
/// session inside it has a name of its own.
pub const ALPN: &[u8] = b"dot-deck-phone-net/1";

/// One for the life of the process.
#[derive(Debug)]
pub struct Endpoint {
    iroh: iroh::Endpoint,
    names: Names,
}

impl Endpoint {
    /// Opens the network sockets, which is why it asks for a [`Confined`].
    pub async fn open(confined: &Confined, start: &Start) -> Result<Self, Refusal> {
        let names = Names::default();
        let mut reports = NetReportConfig::minimal();
        // How it chooses a relay where nothing but TCP gets through.
        reports.https_probes = true;
        let mut builder = iroh::Endpoint::builder(presets::Empty)
            // Named, because a build can have more than one.
            .crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .secret_key(SecretKey::from_bytes(start.key.bytes()))
            .alpns(vec![ALPN.to_vec()])
            .dns_resolver(DnsResolver::custom(names.clone()))
            .net_report_config(reports);
        match &start.network {
            Network::Relay { relays, .. } => {
                let port = confined.relay_port().ok_or(Refusal::Start)?;
                let map = RelayMap::empty();
                for relay in relays {
                    let config = relay_config(relay, port).ok_or(Refusal::Start)?;
                    map.insert(config.url.clone(), Arc::new(config));
                }
                names.replace(relays);
                builder = builder.relay_mode(RelayMode::Custom(map));
            }
            Network::Direct { listen } => {
                if confined.relay_port().is_some() {
                    return Err(Refusal::Start);
                }
                // Without this it would listen at every address.
                builder = builder.clear_ip_transports();
                for (at, address) in listen.iter().enumerate() {
                    if address.ip().is_unspecified() || address.port() == 0 {
                        return Err(Refusal::Start);
                    }
                    // For this address alone, and the first of a family also
                    // for whatever no other one is for.
                    let first = !listen[..at]
                        .iter()
                        .any(|other| other.is_ipv4() == address.is_ipv4());
                    let only_this = if address.is_ipv4() { 32 } else { 128 };
                    let options = BindOpts::default()
                        .set_prefix_len(only_this)
                        .set_is_default_route(first);
                    builder = builder
                        .bind_addr_with_opts(*address, options)
                        .map_err(|_| Refusal::Start)?;
                }
            }
        }
        let iroh = builder.bind().await.map_err(|error| why(&error))?;
        if let Network::Relay { local, .. } = &start.network {
            for bound in iroh.bound_sockets() {
                for ip in local.iter().filter(|ip| ip.is_ipv4() == bound.is_ipv4()) {
                    iroh.add_external_addr(SocketAddr::new(*ip, bound.port()))
                        .await;
                }
            }
        }
        Ok(Self { iroh, names })
    }

    /// This computer's network changed. Not here yet: telling iroh its new
    /// addresses, and connecting to the relay at once. Until then it connects
    /// again when its ping to the relay (every 15 s) has no answer.
    pub async fn moved(&self, moved: &Moved) {
        self.names.replace(&moved.relays);
    }

    pub(crate) fn iroh(&self) -> &iroh::Endpoint {
        &self.iroh
    }

    /// For the attempts of the tests.
    #[cfg(feature = "test-controls")]
    pub fn for_tests(&self) -> &iroh::Endpoint {
        &self.iroh
    }
}

/// The relay, if it is at the port that the lockdown allows.
fn relay_config(relay: &Relay, port: u16) -> Option<RelayConfig> {
    let url: Url = relay.url.parse().ok()?;
    let quic = match url.scheme() {
        // For finding out its own public address, over UDP.
        "https" => Some(Default::default()),
        "http" => None,
        _ => return None,
    };
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path() == "/"
        && url.host_str().is_some();
    let fits = plain && url.port_or_known_default() == Some(port);
    fits.then(|| RelayConfig::new(RelayUrl::from(url), quic))
}

/// Why it could not listen. The daemon chose the addresses and the port, so
/// the two that a person can do something about are told apart.
fn why(error: &(dyn std::error::Error + 'static)) -> Refusal {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(error) = error.downcast_ref::<io::Error>() {
            match error.kind() {
                ErrorKind::AddrInUse => return Refusal::PortInUse,
                ErrorKind::AddrNotAvailable => return Refusal::NoAddress,
                _ => (),
            }
        }
        next = error.source();
    }
    Refusal::Endpoint
}

/// The addresses of the relays' names, from the daemon. Every other name is
/// unknown, and no name server is asked.
#[derive(Clone, Debug, Default)]
struct Names(Arc<RwLock<HashMap<String, Vec<IpAddr>>>>);

impl Names {
    fn replace(&self, relays: &[Relay]) {
        let named = relays.iter().filter_map(|relay| {
            let url: Url = relay.url.parse().ok()?;
            Some((url.host_str()?.to_owned(), relay.addresses.clone()))
        });
        *self.0.write().expect("nobody panics with it") = named.collect();
    }

    fn of<A: Send + 'static>(
        &self,
        host: &str,
        family: impl Fn(&IpAddr) -> Option<A>,
    ) -> Result<BoxIter<A>, DnsError> {
        let host = host.trim_end_matches('.');
        let names = self.0.read().expect("nobody panics with it");
        let found: Vec<A> = names
            .get(host)
            .into_iter()
            .flatten()
            .filter_map(family)
            .collect();
        Ok(Box::new(found.into_iter()))
    }
}

type Answer<A> = std::pin::Pin<Box<dyn Future<Output = Result<BoxIter<A>, DnsError>> + Send>>;

impl Resolver for Names {
    fn lookup_ipv4(&self, host: String) -> Answer<Ipv4Addr> {
        let found = self.of(&host, |ip| match ip {
            IpAddr::V4(ip) => Some(*ip),
            IpAddr::V6(_) => None,
        });
        Box::pin(std::future::ready(found))
    }

    fn lookup_ipv6(&self, host: String) -> Answer<Ipv6Addr> {
        let found = self.of(&host, |ip| match ip {
            IpAddr::V6(ip) => Some(*ip),
            IpAddr::V4(_) => None,
        });
        Box::pin(std::future::ready(found))
    }

    fn lookup_txt(&self, _: String) -> Answer<TxtRecordData> {
        Box::pin(std::future::ready(Ok(Box::new(std::iter::empty()) as _)))
    }

    fn clear_cache(&self) {}

    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_is_only_at_the_port_of_the_lockdown() {
        let fits = |url: &str, port| {
            let relay = Relay {
                url: url.to_owned(),
                addresses: vec![],
            };
            relay_config(&relay, port).is_some()
        };
        assert!(fits("https://relay.example", 443));
        assert!(fits("https://relay.example:8443/", 8443));
        assert!(fits("http://127.0.0.1:3340", 3340));
        for (url, port) in [
            ("https://relay.example", 8443),
            ("https://relay.example:8443", 443),
            ("http://relay.example", 443),
            ("wss://relay.example", 443),
            ("https://me@relay.example", 443),
            ("https://relay.example/path", 443),
            ("https://relay.example/?a", 443),
            ("relay.example", 443),
            ("", 443),
        ] {
            assert!(!fits(url, port), "{url}");
        }
    }

    #[test]
    fn only_the_relays_names_are_known() {
        let names = Names::default();
        names.replace(&[Relay {
            url: "https://Relay.example".to_owned(),
            addresses: vec!["192.0.2.1".parse().unwrap(), "2001:db8::1".parse().unwrap()],
        }]);
        let v4 = |host: &str| {
            let all = names.of(host, |ip| ip.is_ipv4().then_some(*ip)).unwrap();
            all.map(|ip| ip.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(v4("relay.example"), ["192.0.2.1"]);
        assert_eq!(v4("relay.example."), ["192.0.2.1"]);
        assert_eq!(v4("other.example"), [""; 0]);
        assert_eq!(v4("localhost"), [""; 0]);
    }
}
