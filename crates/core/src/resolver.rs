//! Finds the real addresses of Discord servers.
//!
//! The system resolver is never used: its answers are forged, and once the DNS
//! policy is active it would ask our own responder.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use simple_dns::rdata::RData;
use simple_dns::{CLASS, Name, Packet, PacketFlag, QCLASS, QTYPE, Question, RCODE, TYPE};
use tokio::net::{TcpStream, UdpSocket};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsConnector;
use tracing::debug;

/// DNS over HTTPS servers, addressed by IP so that finding them needs no DNS.
const DOH_SERVERS: [Ipv4Addr; 3] = [
    Ipv4Addr::new(1, 1, 1, 1),
    Ipv4Addr::new(8, 8, 8, 8),
    Ipv4Addr::new(9, 9, 9, 9),
];
/// How long to wait for one DoH server before asking the next one as well.
const DOH_HEAD_START: Duration = Duration::from_millis(800);
const DOH_TIMEOUT: Duration = Duration::from_secs(4);
/// Also below the initial HTTP/2 flow control window, which we never extend.
const MAX_DOH_REPLY: usize = 16 * 1024;

/// Plain DNS on a port the ISP does not intercept. Unauthenticated, so it is
/// only asked when no DoH server answers.
const PLAIN_SERVER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(77, 88, 8, 8)), 1253);
const PLAIN_TIMEOUT: Duration = Duration::from_secs(2);
const PLAIN_TRIES: usize = 2;

/// Where forged DNS answers point.
const BLOCK_PAGE: Ipv4Addr = Ipv4Addr::new(195, 175, 254, 2);

const MIN_TTL: Duration = Duration::from_secs(5);
const MAX_TTL: Duration = Duration::from_secs(3600);
/// How long a failed lookup or a missing name is remembered.
const FAILURE_TTL: Duration = Duration::from_secs(3);
/// How long to go on with an old address before looking it up again. Longer,
/// because finding out that no DNS server answers takes several seconds.
const OLD_ADDRESS_TTL: Duration = Duration::from_secs(60);
const MAX_CACHED_NAMES: usize = 256;

pub(crate) struct Resolver {
    doh_servers: [Ipv4Addr; 3],
    plain_server: SocketAddr,
    tls: TlsConnector,
    /// Index of the DoH server that answered last; it is asked first.
    preferred: AtomicUsize,
    cache: Mutex<HashMap<String, Arc<tokio::sync::Mutex<CacheEntry>>>>,
}

#[derive(Default)]
struct CacheEntry {
    addresses: Vec<Ipv4Addr>,
    expires: Option<Instant>,
}

/// What a DNS server said. No addresses means the name does not exist.
#[derive(Debug)]
struct Answer {
    addresses: Vec<Ipv4Addr>,
    ttl: Duration,
}

impl Resolver {
    pub fn new() -> Self {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut config = ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        Self {
            doh_servers: DOH_SERVERS,
            plain_server: PLAIN_SERVER,
            tls: Arc::new(config).into(),
            preferred: AtomicUsize::new(0),
            cache: Mutex::default(),
        }
    }

    /// Public addresses of `host`; never empty.
    pub async fn resolve(&self, host: &str) -> io::Result<Vec<Ipv4Addr>> {
        let name = host.trim_end_matches('.').to_ascii_lowercase();
        let entry = self.cache_entry(&name);
        // Held during the lookup, so that simultaneous requests share it.
        let mut entry = entry.lock().await;
        if entry.expires.is_none_or(|at| at <= Instant::now()) {
            let ttl = match self.lookup(&name).await {
                Ok(answer) => {
                    entry.addresses = answer.addresses;
                    answer.ttl
                }
                Err(e) => {
                    // An expired address most likely still works, so keep it.
                    debug!("cannot resolve {name}: {e}");
                    if entry.addresses.is_empty() {
                        FAILURE_TTL
                    } else {
                        OLD_ADDRESS_TTL
                    }
                }
            };
            entry.expires = Some(Instant::now() + ttl);
        }
        if entry.addresses.is_empty() {
            return Err(io::Error::other("no address found"));
        }
        Ok(entry.addresses.clone())
    }

    fn cache_entry(&self, name: &str) -> Arc<tokio::sync::Mutex<CacheEntry>> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        // Discord uses a few dozen names, so starting over is rare and cheap.
        if cache.len() >= MAX_CACHED_NAMES && !cache.contains_key(name) {
            cache.clear();
        }
        cache.entry(name.to_owned()).or_default().clone()
    }

    async fn lookup(&self, name: &str) -> io::Result<Answer> {
        match self.lookup_doh(name).await {
            Ok(answer) => Ok(answer),
            Err(e) => {
                debug!("DNS over HTTPS failed for {name}: {e}; trying plain DNS");
                lookup_plain(self.plain_server, name).await
            }
        }
    }

    /// Asks the DoH servers, bringing in the next one whenever the ones already
    /// asked fail or are slow. The first good answer wins.
    async fn lookup_doh(&self, name: &str) -> io::Result<Answer> {
        // RFC 8484 asks for ID 0, which helps caches on the server side.
        let query = build_query(0, name)?;
        let preferred = self.preferred.load(Ordering::Relaxed);
        let count = self.doh_servers.len();
        let mut waiting = (0..count).map(|i| (preferred + i) % count);
        let mut asked = JoinSet::new();
        let mut last_error = io::Error::other("no server");
        loop {
            let next = waiting.next();
            if let Some(index) = next {
                let server = self.doh_servers[index];
                let (tls, query) = (self.tls.clone(), query.clone());
                asked.spawn(async move {
                    let answer = timeout(DOH_TIMEOUT, ask_doh(&tls, server, query)).await;
                    (index, answer.map_err(io::Error::from).flatten())
                });
            }
            tokio::select! {
                done = asked.join_next() => match done {
                    Some(Ok((index, Ok(answer)))) => {
                        self.preferred.store(index, Ordering::Relaxed);
                        return Ok(answer);
                    }
                    Some(Ok((index, Err(e)))) => {
                        debug!("DoH server {} failed: {e}", self.doh_servers[index]);
                        last_error = e;
                    }
                    Some(Err(e)) => last_error = e.into(),
                    None => return Err(last_error),
                },
                () = sleep(DOH_HEAD_START), if next.is_some() => {}
            }
        }
    }
}

/// rustls marks the ring provider as deprecated because it has no post-quantum key
/// exchange. That protects recorded traffic from future computers, which does not
/// matter for looking up public Discord addresses.
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        // The default order starts with P-384, which costs a round trip because
        // servers ask for something else.
        kx_groups: vec![ring::kx_group::X25519, ring::kx_group::SECP256R1],
        ..ring::default_provider()
    }
}

async fn ask_doh(tls: &TlsConnector, server: Ipv4Addr, query: Vec<u8>) -> io::Result<Answer> {
    let tcp = TcpStream::connect((server, 443)).await?;
    tcp.set_nodelay(true)?;
    let tls = tls
        .connect(ServerName::IpAddress(IpAddr::V4(server).into()), tcp)
        .await?;
    let (client, connection) = h2::client::handshake(tls).await.map_err(io::Error::other)?;
    let connection = async {
        let _ = connection.await;
        // The request sees the end of the connection by itself.
        std::future::pending().await
    };
    let reply = tokio::select! {
        reply = post_query(client, server, query) => reply?,
        reply = connection => reply,
    };
    parse_reply(&reply)
}

async fn post_query(
    mut client: h2::client::SendRequest<bytes::Bytes>,
    server: Ipv4Addr,
    query: Vec<u8>,
) -> io::Result<Vec<u8>> {
    let request = http::Request::post(format!("https://{server}/dns-query"))
        .header("content-type", "application/dns-message")
        .header("accept", "application/dns-message")
        // Cloudflare rejects requests without it.
        .header("content-length", query.len())
        .body(())
        .map_err(io::Error::other)?;
    let (response, mut body) = client
        .send_request(request, false)
        .map_err(io::Error::other)?;
    body.send_data(query.into(), true)
        .map_err(io::Error::other)?;
    let response = response.await.map_err(io::Error::other)?;
    if response.status() != http::StatusCode::OK {
        return Err(io::Error::other(response.status().to_string()));
    }
    let mut body = response.into_body();
    let mut reply = Vec::new();
    while let Some(chunk) = body.data().await {
        reply.extend(chunk.map_err(io::Error::other)?);
        if reply.len() > MAX_DOH_REPLY {
            return Err(io::Error::other("oversized reply"));
        }
    }
    Ok(reply)
}

async fn lookup_plain(server: SocketAddr, name: &str) -> io::Result<Answer> {
    // Connected, so the system drops datagrams from anyone else.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(server).await?;
    // The standard library's hash keys are random; borrow them for the ID.
    let id = RandomState::new().hash_one(name) as u16;
    let query = build_query(id, name)?;
    let mut buf = [0; 4096];
    for _ in 0..PLAIN_TRIES {
        socket.send(&query).await?;
        let reply = timeout(PLAIN_TIMEOUT, async {
            loop {
                let len = socket.recv(&mut buf).await?;
                if is_reply_to(&buf[..len], id, name) {
                    return io::Result::Ok(len);
                }
            }
        });
        if let Ok(len) = reply.await {
            return parse_reply(&buf[..len?]);
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn build_query(id: u16, name: &str) -> io::Result<Vec<u8>> {
    let mut packet = Packet::new_query(id);
    packet.set_flags(PacketFlag::RECURSION_DESIRED);
    packet.questions.push(Question::new(
        Name::new(name).map_err(io::Error::other)?,
        QTYPE::TYPE(TYPE::A),
        QCLASS::CLASS(CLASS::IN),
        false,
    ));
    packet.build_bytes_vec().map_err(io::Error::other)
}

fn is_reply_to(reply: &[u8], id: u16, name: &str) -> bool {
    Packet::parse(reply).is_ok_and(|reply| {
        reply.id() == id
            && reply.has_flags(PacketFlag::RESPONSE)
            && reply
                .questions
                .first()
                .is_some_and(|q| q.qname.to_string().eq_ignore_ascii_case(name))
    })
}

fn parse_reply(reply: &[u8]) -> io::Result<Answer> {
    let reply = Packet::parse(reply).map_err(io::Error::other)?;
    if !matches!(reply.rcode(), RCODE::NoError | RCODE::NameError) {
        let code = reply.rcode();
        return Err(io::Error::other(format!("server answered {code:?}")));
    }
    let mut ttl = MAX_TTL;
    let mut addresses = Vec::new();
    for record in &reply.answers {
        ttl = ttl.min(Duration::from_secs(record.ttl.into()));
        if let RData::A(a) = &record.rdata {
            addresses.push(Ipv4Addr::from(a.address));
        }
    }
    if addresses.is_empty() {
        ttl = FAILURE_TTL;
    } else {
        addresses.retain(|&ip| is_public(ip));
        if addresses.is_empty() {
            // Probably forged. An error lets the next server try.
            return Err(io::Error::other("no public address in the answer"));
        }
    }
    Ok(Answer {
        addresses,
        ttl: ttl.max(MIN_TTL),
    })
}

/// Only globally routable unicast addresses pass, so that no DNS answer can
/// point the relay at this machine or the local network.
fn is_public(ip: Ipv4Addr) -> bool {
    let reserved = matches!(
        ip.octets(),
        [0 | 10 | 127 | 224.., ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    );
    !reserved && ip != BLOCK_PAGE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Noise;
    use simple_dns::ResourceRecord;
    use simple_dns::rdata::{A, CNAME};

    const REAL: Ipv4Addr = Ipv4Addr::new(162, 159, 128, 233);

    /// A reply with the given A records behind a CNAME, as CDNs send them.
    fn reply(id: u16, name: &str, code: RCODE, addresses: &[(Ipv4Addr, u32)]) -> Vec<u8> {
        let query = build_query(id, name).unwrap();
        let mut packet = Packet::parse(&query).unwrap().into_reply();
        *packet.rcode_mut() = code;
        let alias = Name::new("alias.example.net").unwrap();
        packet.answers.push(ResourceRecord::new(
            Name::new(name).unwrap(),
            CLASS::IN,
            600,
            RData::CNAME(CNAME(alias.clone())),
        ));
        for &(ip, ttl) in addresses {
            packet.answers.push(ResourceRecord::new(
                alias.clone(),
                CLASS::IN,
                ttl,
                RData::A(A::from(ip)),
            ));
        }
        packet.build_bytes_vec().unwrap()
    }

    #[test]
    fn only_public_addresses_pass() {
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.77.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "195.175.254.2",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "162.159.128.233",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "195.175.254.3",
            "198.17.0.1",
            "223.255.255.255",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn replies_are_filtered() {
        let private = Ipv4Addr::new(192, 168, 1, 1);
        let mixed = [(private, 300), (REAL, 60), (BLOCK_PAGE, 300)];
        let answer = parse_reply(&reply(0, "discord.com", RCODE::NoError, &mixed)).unwrap();
        assert_eq!(answer.addresses, [REAL]);
        assert_eq!(answer.ttl, Duration::from_secs(60));

        for ttl in [(0, MIN_TTL), (u32::MAX, MAX_TTL)] {
            let reply = reply(0, "discord.com", RCODE::NoError, &[(REAL, ttl.0)]);
            // The CNAME's own TTL of 600 s also counts.
            let expected = ttl.1.min(Duration::from_secs(600));
            assert_eq!(parse_reply(&reply).unwrap().ttl, expected);
        }

        let forged = reply(0, "discord.com", RCODE::NoError, &[(BLOCK_PAGE, 300)]);
        assert!(parse_reply(&forged).is_err());
        let refused = reply(0, "discord.com", RCODE::Refused, &[]);
        assert!(parse_reply(&refused).is_err());
        let missing = reply(0, "nope.discord.com", RCODE::NameError, &[]);
        assert!(parse_reply(&missing).unwrap().addresses.is_empty());
    }

    #[test]
    fn hostile_replies_never_panic() {
        let good = reply(7, "discord.com", RCODE::NoError, &[(REAL, 60), (REAL, 60)]);
        let mut noise = Noise(3);
        for _ in 0..50_000 {
            let mut data = good.clone();
            for _ in 0..1 + noise.below(6) {
                let at = noise.below(data.len());
                data[at] = noise.below(256) as u8;
            }
            data.truncate(1 + noise.below(data.len() * 2));
            let _ = parse_reply(&data);
            let _ = is_reply_to(&data, 7, "discord.com");
        }
    }

    /// Answers one query with a list of replies made from the query's ID.
    async fn fake_plain_server(
        replies: impl FnOnce(u16) -> Vec<Vec<u8>> + Send + 'static,
    ) -> SocketAddr {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0; 512];
            let (len, client) = server.recv_from(&mut buf).await.unwrap();
            let id = Packet::parse(&buf[..len]).unwrap().id();
            for reply in replies(id) {
                server.send_to(&reply, client).await.unwrap();
            }
        });
        addr
    }

    #[tokio::test]
    async fn plain_lookup_ignores_replies_to_other_questions() {
        let server = fake_plain_server(|id| {
            let forged = [(Ipv4Addr::new(6, 6, 6, 6), 60)];
            vec![
                b"garbage".to_vec(),
                reply(id ^ 1, "discord.com", RCODE::NoError, &forged),
                reply(id, "other.com", RCODE::NoError, &forged),
                reply(id, "discord.com", RCODE::NoError, &[(REAL, 60)]),
            ]
        });
        let answer = lookup_plain(server.await, "discord.com").await.unwrap();
        assert_eq!(answer.addresses, [REAL]);
    }

    #[tokio::test]
    async fn plain_dns_is_the_last_resort_and_answers_are_cached() {
        let server =
            fake_plain_server(|id| vec![reply(id, "discord.com", RCODE::NoError, &[(REAL, 60)])]);
        let resolver = Resolver {
            // Nothing serves DoH on loopback.
            doh_servers: [Ipv4Addr::new(127, 255, 255, 1); 3],
            plain_server: server.await,
            ..Resolver::new()
        };
        // The fake server answers once, so two of these share or reuse a lookup.
        let (first, second) = tokio::join!(
            resolver.resolve("discord.com"),
            resolver.resolve("Discord.com.")
        );
        assert_eq!(first.unwrap(), [REAL]);
        assert_eq!(second.unwrap(), [REAL]);
        assert_eq!(resolver.resolve("discord.com").await.unwrap(), [REAL]);
    }

    #[tokio::test]
    async fn cache_is_bounded_and_serves_old_addresses_when_lookups_fail() {
        let resolver = Resolver::new();
        for i in 0..3 * MAX_CACHED_NAMES {
            resolver.cache_entry(&format!("{i}.discord.com"));
        }
        assert!(resolver.cache.lock().unwrap().len() <= MAX_CACHED_NAMES);

        // Not a valid DNS name, so every lookup fails without any traffic.
        let name = "x".repeat(64);
        assert!(resolver.resolve(&name).await.is_err());
        *resolver.cache_entry(&name).lock().await = CacheEntry {
            addresses: vec![REAL],
            expires: Some(Instant::now()),
        };
        assert_eq!(resolver.resolve(&name).await.unwrap(), [REAL]);
    }

    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn live_every_server_resolves_discord() {
        let resolver = Resolver::new();
        for server in DOH_SERVERS {
            let started = Instant::now();
            let query = build_query(0, "discord.com").unwrap();
            let answer = ask_doh(&resolver.tls, server, query).await;
            println!("DoH {server}: {answer:?} in {:?}", started.elapsed());
            assert!(!answer.unwrap().addresses.is_empty());
        }
        let answer = lookup_plain(PLAIN_SERVER, "discord.com").await;
        println!("plain {PLAIN_SERVER}: {answer:?}");
        assert!(!answer.unwrap().addresses.is_empty());
    }
}
