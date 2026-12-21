//! Reading a TLS ClientHello and cutting it up so that inspection cannot
//! recognise the server name.

use std::ops::Range;

use crate::discord_domain_of;
use crate::reader::Reader;

/// Post-quantum hellos are about 2 KB; this leaves plenty of room.
const MAX_HELLO: usize = 32 * 1024;
const MAX_RECORD: usize = 16 * 1024;

const CONTENT_HANDSHAKE: u8 = 22;
/// The one form a TLS 1.3 change_cipher_spec record can take. It carries no
/// meaning, but clients put it in front of a second ClientHello.
const CHANGE_CIPHER_SPEC: &[u8] = &[20, 3, 3, 0, 1, 1];
const HANDSHAKE_CLIENT_HELLO: u8 = 1;
const HANDSHAKE_SERVER_HELLO: u8 = 2;
const EXTENSION_SERVER_NAME: u16 = 0;
const NAME_TYPE_HOST: u8 = 0;

/// Ways to send a ClientHello, in the order they are tried. All of them are
/// valid TLS over TCP; only inspection that does not reassemble the stream loses
/// sight of the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Strategy {
    /// Two TLS records, cut inside the server name, in one write.
    Records,
    /// The same two records as separate TCP segments.
    RecordsApart,
    /// One record, with its first byte in a TCP segment of its own.
    FirstByte,
}

impl Strategy {
    pub const ALL: [Self; 3] = [Self::Records, Self::RecordsApart, Self::FirstByte];
}

#[derive(Debug)]
pub(crate) struct ClientHello {
    /// Version field of the client's TLS records.
    version: [u8; 2],
    /// The handshake message, without record headers.
    message: Vec<u8>,
    host: String,
    /// Where in `message` to cut: inside the registrable domain, so neither side
    /// contains it.
    cut: usize,
    /// Whether a change_cipher_spec record came first.
    after_change_cipher_spec: bool,
    /// Whatever the client sent after the hello (TLS 1.3 early data).
    trailing: Vec<u8>,
}

impl ClientHello {
    /// Parses the start of a TLS connection. `Ok(None)` means more bytes are
    /// needed.
    pub fn parse(data: &[u8]) -> Result<Option<Self>, &'static str> {
        // Too short to tell apart from the start of a change_cipher_spec record.
        if CHANGE_CIPHER_SPEC.starts_with(data) {
            return Ok(None);
        }
        let hello = data.strip_prefix(CHANGE_CIPHER_SPEC);
        let mut reader = Reader(hello.unwrap_or(data));
        let mut message = Vec::new();
        let mut version = [0; 2];
        // The message may be spread over any number of records.
        loop {
            // Judged before the rest of the header, so other protocols fail at once.
            if reader.0.first().is_some_and(|&t| t != CONTENT_HANDSHAKE) {
                return Err("not a TLS handshake");
            }
            let Some(header) = reader.take(5) else {
                return Ok(None);
            };
            let len = usize::from(u16::from_be_bytes([header[3], header[4]]));
            if header[1] != 3 || len == 0 || len > MAX_RECORD {
                return Err("malformed TLS record");
            }
            let Some(fragment) = reader.take(len) else {
                return Ok(None);
            };
            if message.is_empty() {
                version = [header[1], header[2]];
            }
            message.extend(fragment);

            if message[0] != HANDSHAKE_CLIENT_HELLO {
                return Err("not a ClientHello");
            }
            if let Some(&[_, a, b, c]) = message.first_chunk() {
                let expected = 4 + u32::from_be_bytes([0, a, b, c]) as usize;
                if expected > MAX_HELLO {
                    return Err("ClientHello too large");
                }
                if message.len() > expected {
                    return Err("data after the ClientHello in the same record");
                }
                if message.len() == expected {
                    break;
                }
            }
        }

        let name = find_server_name(&message).ok_or("no server name")?;
        let host = std::str::from_utf8(&message[name.clone()])
            .ok()
            .filter(|h| h.len() <= 253 && h.bytes().all(is_hostname_byte))
            .ok_or("invalid server name")?
            .to_owned();
        Ok(Some(Self {
            version,
            cut: name.start + cut_in_name(&host),
            message,
            host,
            after_change_cipher_spec: hello.is_some(),
            trailing: reader.0.to_vec(),
        }))
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// The hello as a list of TCP segments, to be sent one at a time.
    pub fn segments(&self, strategy: Strategy) -> Vec<Vec<u8>> {
        let mut segments = match strategy {
            Strategy::Records => vec![self.records(self.cut).concat()],
            Strategy::RecordsApart => self.records(self.cut),
            Strategy::FirstByte => {
                let mut first = self.records(0).concat();
                let rest = first.split_off(1);
                vec![first, rest]
            }
        };
        if self.after_change_cipher_spec {
            segments[0].splice(..0, CHANGE_CIPHER_SPEC.iter().copied());
        }
        if let Some(last) = segments.last_mut() {
            last.extend(&self.trailing);
        }
        segments
    }

    /// The message as TLS records with a record boundary at `cut`.
    fn records(&self, cut: usize) -> Vec<Vec<u8>> {
        let (head, tail) = self.message.split_at(cut);
        head.chunks(MAX_RECORD)
            .chain(tail.chunks(MAX_RECORD))
            .map(|fragment| {
                let [major, minor] = self.version;
                let [len_high, len_low] = (fragment.len() as u16).to_be_bytes();
                let mut record = vec![CONTENT_HANDSHAKE, major, minor, len_high, len_low];
                record.extend(fragment);
                record
            })
            .collect()
    }
}

/// Bytes needed to recognise a HelloRetryRequest.
const RETRY_PREFIX: usize = 5 + 4 + 2 + 32;

/// A HelloRetryRequest is a ServerHello with this fixed value for its random
/// field (RFC 8446, section 4.1.3).
pub(crate) const RETRY_RANDOM: [u8; 32] = [
    0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11, 0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65, 0xB8, 0x91,
    0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E, 0x07, 0x9E, 0x09, 0xE2, 0xC8, 0xA8, 0x33, 0x9C,
];

/// Whether the server's first bytes ask the client to send another ClientHello,
/// which happens when it wants a different key exchange. `None` means more bytes
/// are needed.
pub(crate) fn is_retry_request(data: &[u8]) -> Option<bool> {
    let is_handshake = *data.first()? == CONTENT_HANDSHAKE;
    if !is_handshake {
        return Some(false);
    }
    let start = data.get(..RETRY_PREFIX)?;
    Some(start[5] == HANDSHAKE_SERVER_HELLO && start.ends_with(&RETRY_RANDOM))
}

/// Position of the host name inside a complete ClientHello message.
fn find_server_name(message: &[u8]) -> Option<Range<usize>> {
    let mut hello = Reader(message);
    hello.take(4 + 2 + 32)?; // message header, version, random
    hello.block8()?; // session id
    hello.block16()?; // cipher suites
    hello.block8()?; // compression methods
    let mut extensions = Reader(hello.block16()?);
    loop {
        let kind = extensions.u16()?;
        let body = extensions.block16()?;
        if kind != EXTENSION_SERVER_NAME {
            continue;
        }
        let mut names = Reader(Reader(body).block16()?);
        loop {
            let kind = names.u8()?;
            let name = names.block16()?;
            if kind == NAME_TYPE_HOST {
                let start = name.as_ptr() as usize - message.as_ptr() as usize;
                return Some(start..start + name.len());
            }
        }
    }
}

fn is_hostname_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')
}

/// Where to cut `host`: `gateway.discord.gg` becomes `gateway.di` + `scord.gg`.
///
/// Two letters into the registrable domain splits the word "discord" in every one
/// of them. One letter would not be enough: the length byte of the next record
/// could happen to be that same letter and complete the name again.
fn cut_in_name(host: &str) -> usize {
    let name = host.strip_suffix('.').unwrap_or(host);
    let domain = discord_domain_of(name).unwrap_or(name);
    (name.len() - domain.len() + 2).min(name.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DISCORD_DOMAINS;
    use crate::tests::{Noise, client_hello, server_name_seen_by_rustls};

    fn parse(data: &[u8]) -> ClientHello {
        ClientHello::parse(data).unwrap().expect("incomplete")
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
    }

    /// The payloads of the TLS records in a byte stream.
    fn payloads(stream: &[u8]) -> Vec<&[u8]> {
        let mut reader = Reader(stream);
        let mut payloads = Vec::new();
        while !reader.0.is_empty() {
            assert_eq!(reader.take(3).unwrap()[..2], [22, 3]);
            payloads.push(reader.block16().unwrap());
        }
        payloads
    }

    #[test]
    fn fragments_reassemble_to_the_original_and_hide_the_name() {
        for domain in DISCORD_DOMAINS {
            for host in [domain.to_string(), format!("gateway-1.{domain}")] {
                for size in [0, 1800, 20_000] {
                    let original = client_hello(&host, size);
                    let hello = parse(&original);
                    assert_eq!(hello.host(), host);
                    let message = payloads(&original).concat();

                    for strategy in Strategy::ALL {
                        let segments = hello.segments(strategy);
                        let stream = segments.concat();
                        let records = payloads(&stream);
                        assert_eq!(records.concat(), message, "{strategy:?}");
                        // An independent TLS implementation agrees.
                        assert_eq!(server_name_seen_by_rustls(&stream), host);
                        if strategy == Strategy::FirstByte {
                            assert_eq!(segments[0], [22]);
                            continue;
                        }
                        // Neither a record nor the raw bytes give the name away.
                        for bytes in records.into_iter().chain([&stream[..]]) {
                            assert!(!contains(bytes, domain), "{strategy:?} {host}");
                            assert!(!contains(bytes, "discord"), "{strategy:?} {host}");
                        }
                    }
                    assert_eq!(hello.segments(Strategy::Records).len(), 1);
                    assert!(hello.segments(Strategy::RecordsApart).len() >= 2);
                }
            }
        }
    }

    #[test]
    fn record_lengths_cannot_complete_the_name() {
        // The length after the cut depends on the size of the hello, so go through
        // every value its low byte can have.
        for host in DISCORD_DOMAINS {
            for size in 0..256 {
                let mut hello = parse(&client_hello(host, 0));
                hello.message.resize(hello.message.len() + size, 0);
                let stream = hello.segments(Strategy::Records).concat();
                assert!(!contains(&stream, host), "{size}");
            }
        }
    }

    #[test]
    fn a_hello_already_spread_over_records_is_understood() {
        let hello = parse(&client_hello("discord.com", 1800));
        let mut tiny_records = Vec::new();
        for fragment in hello.message.chunks(7) {
            tiny_records.extend([22, 3, 1, 0, fragment.len() as u8]);
            tiny_records.extend(fragment);
        }
        let again = parse(&tiny_records);
        assert_eq!(again.host(), "discord.com");
        assert_eq!(again.message, hello.message);
    }

    #[test]
    fn every_prefix_asks_for_more() {
        let data = client_hello("discord.com", 1800);
        for len in 0..data.len() {
            assert!(matches!(ClientHello::parse(&data[..len]), Ok(None)));
        }
    }

    #[test]
    fn early_data_is_kept_at_the_end() {
        let early = [23, 3, 3, 0, 2, 0xAA, 0xBB];
        let mut data = client_hello("discord.com", 0);
        data.extend(early);
        let hello = parse(&data);
        for strategy in Strategy::ALL {
            assert!(hello.segments(strategy).concat().ends_with(&early));
        }
    }

    #[test]
    fn a_second_hello_keeps_its_change_cipher_spec() {
        let first = client_hello("discord.com", 0);
        let second = [CHANGE_CIPHER_SPEC, &first].concat();
        for len in 0..second.len() {
            assert!(matches!(ClientHello::parse(&second[..len]), Ok(None)));
        }
        let hello = parse(&second);
        assert_eq!(hello.host(), "discord.com");
        for strategy in Strategy::ALL {
            let stream = hello.segments(strategy).concat();
            let rest = stream.strip_prefix(CHANGE_CIPHER_SPEC).unwrap();
            assert_eq!(server_name_seen_by_rustls(rest), "discord.com");
        }
    }

    #[test]
    fn retry_requests_are_recognised() {
        let mut retry = vec![22, 3, 3, 0, 88, 2, 0, 0, 84, 3, 3];
        retry.extend(RETRY_RANDOM);
        for len in 0..retry.len() {
            assert_eq!(is_retry_request(&retry[..len]), None);
        }
        assert_eq!(is_retry_request(&retry), Some(true));
        retry.extend([0; 50]);
        assert_eq!(is_retry_request(&retry), Some(true));
        retry[20] ^= 1;
        assert_eq!(is_retry_request(&retry), Some(false));
        // An alert is shorter, and must not leave us waiting for more.
        assert_eq!(is_retry_request(&[21, 3, 3, 0, 2, 2, 40]), Some(false));
    }

    #[test]
    fn other_input_is_rejected() {
        let rejected: [&[u8]; 6] = [
            b"GET / HTTP/1.1\r\n",
            &[22, 3, 1, 0, 0],                // empty record
            &[22, 3, 1, 0xFF, 0xFF],          // oversized record
            &[22, 3, 1, 0, 1, 2],             // ServerHello
            &[22, 3, 1, 0, 4, 1, 0xFF, 0, 0], // oversized message
            // rustls leaves the name out when connecting to a bare address.
            &client_hello("162.159.128.233", 0),
        ];
        for data in rejected {
            assert!(ClientHello::parse(data).is_err());
        }
    }

    #[test]
    fn hostile_input_never_panics() {
        let mut noise = Noise(2);
        for size in [0, 1800] {
            let good = client_hello("gateway.discord.gg", size);
            for _ in 0..20_000 {
                let mut data = good.clone();
                for _ in 0..1 + noise.below(4) {
                    let at = noise.below(data.len());
                    data[at] = noise.below(256) as u8;
                }
                data.truncate(1 + noise.below(data.len() * 2));
                if let Ok(Some(hello)) = ClientHello::parse(&data) {
                    for strategy in Strategy::ALL {
                        hello.segments(strategy);
                    }
                }
            }
        }
    }
}
