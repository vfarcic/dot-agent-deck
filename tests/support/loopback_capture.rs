//! PRD #2662 M9b: what a packet capture of the deck pod's loopback holds, for
//! `substrate/kind/042`: the capture file (`tcpdump -w`, classic pcap) read
//! into packets, each TCP connection's two directions reassembled by sequence
//! number, and the checks the test makes on them: whether a stream is TLS
//! records from its first byte, and whether any stream holds a given run of
//! bytes. Also the private scalar of a PKCS#8 EC key, to search for.
//!
//! `substrate/kind/043` checks these against a capture it builds itself.

use std::collections::BTreeMap;

/// One TCP segment as captured.
#[derive(Debug, Clone)]
pub struct Segment {
    /// Its place in the capture, from 0.
    pub index: usize,
    pub source: (Vec<u8>, u16),
    pub destination: (Vec<u8>, u16),
    pub sequence: u32,
    pub syn: bool,
    pub payload: Vec<u8>,
}

/// One direction of a TCP connection, reassembled.
#[derive(Debug, Clone)]
pub struct Stream {
    pub source: (Vec<u8>, u16),
    pub destination: (Vec<u8>, u16),
    /// Whether its SYN was captured, so `bytes` starts at its first byte.
    pub from_start: bool,
    /// Bytes missing between captured segments.
    pub gaps: usize,
    pub bytes: Vec<u8>,
    /// The capture indexes of the segments that carried bytes.
    pub carried: Vec<usize>,
}

/// The TCP segments of a classic pcap file. Panics on a file that is not one,
/// or whose link type it does not read.
pub fn segments(capture: &[u8]) -> Vec<Segment> {
    assert!(capture.len() >= 24, "a pcap file has a 24-byte header");
    let magic = u32::from_le_bytes(capture[..4].try_into().unwrap());
    let little = match magic {
        0xa1b2c3d4 | 0xa1b23c4d => true,
        0xd4c3b2a1 | 0x4d3cb2a1 => false,
        other => panic!("not a classic pcap file (magic {other:#x})"),
    };
    let u32_at = |at: usize| {
        let bytes: [u8; 4] = capture[at..at + 4].try_into().unwrap();
        if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    };
    let link = u32_at(20);
    let mut out = Vec::new();
    let mut at = 24;
    let mut index = 0;
    // A last record tcpdump is still writing is left out.
    while at + 16 <= capture.len() {
        let included = u32_at(at + 8) as usize;
        let start = at + 16;
        if start + included > capture.len() {
            break;
        }
        if let Some(segment) = tcp(link, &capture[start..start + included], index) {
            out.push(segment);
        }
        at = start + included;
        index += 1;
    }
    out
}

fn tcp(link: u32, frame: &[u8], index: usize) -> Option<Segment> {
    let be16 = |b: &[u8], at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
    // The network-layer packet and its protocol.
    let (ethertype, packet) = match link {
        // Ethernet, which Linux gives its loopback.
        1 if frame.len() >= 14 => (be16(frame, 12), &frame[14..]),
        // Linux cooked v1 and v2.
        113 if frame.len() >= 16 => (be16(frame, 14), &frame[16..]),
        276 if frame.len() >= 20 => (be16(frame, 0), &frame[20..]),
        // Raw IP.
        101 | 12 | 228 | 229 => match frame.first()? >> 4 {
            4 => (0x0800, frame),
            6 => (0x86dd, frame),
            _ => return None,
        },
        // BSD loopback.
        0 if frame.len() >= 4 => match u32::from_le_bytes(frame[..4].try_into().ok()?) {
            2 => (0x0800, &frame[4..]),
            24 | 28 | 30 => (0x86dd, &frame[4..]),
            _ => return None,
        },
        1 | 113 | 276 | 0 => return None,
        other => panic!("the capture's link type {other} is not one this reads"),
    };
    let (source, destination, transport) = match ethertype {
        0x0800 if packet.len() >= 20 => {
            let header = usize::from(packet[0] & 0x0f) * 4;
            let total = usize::from(be16(packet, 2)).min(packet.len());
            if packet[9] != 6 || header < 20 || total < header {
                return None;
            }
            (
                packet[12..16].to_vec(),
                packet[16..20].to_vec(),
                &packet[header..total],
            )
        }
        0x86dd if packet.len() >= 40 => {
            // No extension headers on loopback TCP.
            if packet[6] != 6 {
                return None;
            }
            let end = (40 + usize::from(be16(packet, 4))).min(packet.len());
            (
                packet[8..24].to_vec(),
                packet[24..40].to_vec(),
                &packet[40..end],
            )
        }
        _ => return None,
    };
    if transport.len() < 20 {
        return None;
    }
    let offset = usize::from(transport[12] >> 4) * 4;
    if offset < 20 || offset > transport.len() {
        return None;
    }
    Some(Segment {
        index,
        source: (source, be16(transport, 0)),
        destination: (destination, be16(transport, 2)),
        sequence: u32::from_be_bytes(transport[4..8].try_into().unwrap()),
        syn: transport[13] & 0x02 != 0,
        payload: transport[offset..].to_vec(),
    })
}

/// Every direction of every TCP connection in `segments`, reassembled by
/// sequence number: a retransmitted or overlapping byte counts once.
pub fn streams(segments: &[Segment]) -> Vec<Stream> {
    type Key = ((Vec<u8>, u16), (Vec<u8>, u16));
    let mut by: BTreeMap<Key, Vec<&Segment>> = BTreeMap::new();
    for segment in segments {
        by.entry((segment.source.clone(), segment.destination.clone()))
            .or_default()
            .push(segment);
    }
    by.into_iter()
        .map(|((source, destination), list)| {
            let syn = list.iter().find(|s| s.syn).map(|s| s.sequence);
            let base = match syn {
                Some(isn) => isn.wrapping_add(1),
                None => list
                    .iter()
                    .filter(|s| !s.payload.is_empty())
                    .map(|s| s.sequence)
                    .min()
                    .unwrap_or(0),
            };
            // Offsets from the stream's first byte; a port reused by a later
            // connection would start over, which loopback in one capture does
            // not do within the test's run.
            let mut pieces: Vec<(u64, &Segment)> = list
                .iter()
                .filter(|s| !s.payload.is_empty())
                .map(|s| (u64::from(s.sequence.wrapping_sub(base)), *s))
                .collect();
            pieces.sort_by_key(|(offset, s)| (*offset, s.index));
            let mut bytes = Vec::new();
            let mut gaps = 0;
            let mut carried = Vec::new();
            for (offset, segment) in pieces {
                let offset = offset as usize;
                let end = offset + segment.payload.len();
                if end <= bytes.len() {
                    continue;
                }
                if offset > bytes.len() {
                    gaps += offset - bytes.len();
                    bytes.resize(offset, 0);
                }
                let skip = bytes.len() - offset;
                bytes.extend_from_slice(&segment.payload[skip..]);
                carried.push(segment.index);
            }
            Stream {
                source,
                destination,
                from_start: syn.is_some(),
                gaps,
                bytes,
                carried,
            }
        })
        .collect()
}

/// Whether `stream` is TLS records from its first byte to its last: each a
/// known content type, a TLS version and a length within the limit. A record
/// the capture holds only the start of may end it. Answers how many
/// application-data records it holds, or why it is not.
pub fn tls_records(stream: &[u8]) -> Result<usize, String> {
    let mut at = 0;
    let mut application = 0;
    while at < stream.len() {
        if at + 5 > stream.len() {
            return Ok(application);
        }
        let kind = stream[at];
        let version = u16::from_be_bytes([stream[at + 1], stream[at + 2]]);
        let length = usize::from(u16::from_be_bytes([stream[at + 3], stream[at + 4]]));
        if !(20..=23).contains(&kind) {
            return Err(format!("byte {at} starts no TLS record (type {kind})"));
        }
        if !(0x0301..=0x0303).contains(&version) {
            return Err(format!(
                "the record at byte {at} has version {version:#06x}"
            ));
        }
        if length > (1 << 14) + 256 {
            return Err(format!("the record at byte {at} is {length} bytes long"));
        }
        if kind == 23 {
            application += 1;
        }
        at += 5 + length;
    }
    Ok(application)
}

/// Whether `haystack` holds `needle`.
pub fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The private scalar of a PKCS#8 `PrivateKeyInfo` holding an EC key: the
/// OCTET STRING in its `ECPrivateKey`.
pub fn ec_private_scalar(der: &[u8]) -> Vec<u8> {
    // One TLV at `at`: its tag, and its content's range.
    fn tlv(der: &[u8], at: usize) -> (u8, usize, usize) {
        let tag = der[at];
        let first = der[at + 1];
        let (length, start) = if first < 0x80 {
            (usize::from(first), at + 2)
        } else {
            let count = usize::from(first & 0x7f);
            let length = der[at + 2..at + 2 + count]
                .iter()
                .fold(0usize, |n, b| (n << 8) | usize::from(*b));
            (length, at + 2 + count)
        };
        (tag, start, start + length)
    }
    let (tag, info, _) = tlv(der, 0);
    assert_eq!(tag, 0x30, "a PrivateKeyInfo is a SEQUENCE");
    let (tag, _, version_end) = tlv(der, info);
    assert_eq!(tag, 0x02, "its version");
    let (tag, _, algorithm_end) = tlv(der, version_end);
    assert_eq!(tag, 0x30, "its algorithm");
    let (tag, key, _) = tlv(der, algorithm_end);
    assert_eq!(tag, 0x04, "its privateKey OCTET STRING");
    let (tag, ec, _) = tlv(der, key);
    assert_eq!(tag, 0x30, "an ECPrivateKey is a SEQUENCE");
    let (tag, _, ec_version_end) = tlv(der, ec);
    assert_eq!(tag, 0x02, "its version");
    let (tag, start, end) = tlv(der, ec_version_end);
    assert_eq!(tag, 0x04, "its privateKey OCTET STRING");
    der[start..end].to_vec()
}

/// A classic pcap file of Ethernet frames, for the reader's own test: each
/// `(source port, destination port, sequence, syn, payload)` an IPv4 TCP
/// segment on 127.0.0.1.
pub fn synthetic_capture(packets: &[(u16, u16, u32, bool, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0xa1b2c3d4u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&65535u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    for (source, destination, sequence, syn, payload) in packets {
        let mut frame = vec![0u8; 12];
        frame.extend_from_slice(&0x0800u16.to_be_bytes());
        let total = 20 + 20 + payload.len();
        let mut ip = vec![0x45, 0];
        ip.extend_from_slice(&(total as u16).to_be_bytes());
        ip.extend_from_slice(&[0, 0, 0x40, 0, 64, 6, 0, 0, 127, 0, 0, 1, 127, 0, 0, 1]);
        frame.extend_from_slice(&ip);
        let mut tcp = Vec::new();
        tcp.extend_from_slice(&source.to_be_bytes());
        tcp.extend_from_slice(&destination.to_be_bytes());
        tcp.extend_from_slice(&sequence.to_be_bytes());
        tcp.extend_from_slice(&[0, 0, 0, 0, 0x50, if *syn { 0x02 } else { 0x18 }]);
        tcp.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0]);
        frame.extend_from_slice(&tcp);
        frame.extend_from_slice(payload);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        out.extend_from_slice(&frame);
    }
    out
}
