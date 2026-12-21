//! Shared test helpers, and tests of the relay and engine against fake servers
//! on this machine. The ignored tests need a network that blocks Discord.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, HandshakeKind, RootCertStore};
use socket2::SockRef;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::hello::{ClientHello, RETRY_RANDOM, Strategy};
use crate::relay::{Relay, Upstream};
use crate::resolver::{Resolver, crypto_provider};
use crate::{DISCORD_DOMAINS, Engine, EngineConfig, EngineError, accept_loop, is_discord_domain};

/// Small repeatable random generator (xorshift) for mangling input.
pub(crate) struct Noise(pub u64);

impl Noise {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn tls_config() -> ClientConfig {
    tls_config_with(crypto_provider())
}

fn tls_config_with(provider: CryptoProvider) -> ClientConfig {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// A real ClientHello of at least `size` bytes. rustls shuffles the extensions,
/// so the server name turns up in different places.
pub(crate) fn client_hello(host: &str, size: usize) -> Vec<u8> {
    let mut config = tls_config();
    config.alpn_protocols = vec![vec![b'x'; 200]; size.div_ceil(200)];
    let name = ServerName::try_from(host.to_owned()).unwrap();
    let mut client = ClientConnection::new(Arc::new(config), name).unwrap();
    let mut hello = Vec::new();
    while client.wants_write() {
        client.write_tls(&mut hello).unwrap();
    }
    assert!(hello.len() >= size);
    hello
}

pub(crate) fn server_name_seen_by_rustls(mut stream: &[u8]) -> String {
    let mut acceptor = rustls::server::Acceptor::default();
    loop {
        assert_ne!(acceptor.read_tls(&mut stream).unwrap(), 0, "incomplete");
        if let Some(accepted) = acceptor.accept().map_err(|(e, _)| e).unwrap() {
            return accepted.client_hello().server_name().unwrap().to_owned();
        }
    }
}

#[test]
fn domain_matching() {
    for name in DISCORD_DOMAINS {
        assert!(is_discord_domain(name));
        assert!(is_discord_domain(&format!("a.b.{name}")));
    }
    for name in ["Discord.COM", "discord.com.", "CDN.discordapp.com."] {
        assert!(is_discord_domain(name), "{name}");
    }
    for name in [
        "",
        ".",
        "com",
        ".discord.com",
        "discord.com..",
        "notdiscord.com",
        "discord.com.evil.net",
        "discord.community",
        "éscord.com",
        "édiscord.com",
    ] {
        assert!(!is_discord_domain(name), "{name}");
    }
}

// --- Relay against fake servers ---

const GREETING: &[u8] = b"\x15\x03\x03\x00\x05hello";
const FAREWELL: &[u8] = b"end of stream";

#[derive(Clone, Copy)]
enum Refusal {
    Reset,
    Close,
    Silence,
}

struct FakeServer {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
    /// The ClientHello message of the connection that was not refused.
    hello: JoinHandle<Vec<u8>>,
}

/// Refuses as many connections as `refusals` has entries. On the next one it
/// reads a ClientHello, greets, echoes until the client finishes sending, then
/// says farewell.
async fn fake_server(refusals: Vec<Refusal>) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = connections.clone();
    let hello = tokio::spawn(async move {
        let mut silent = Vec::new();
        for refusal in refusals {
            let (mut stream, _) = listener.accept().await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
            stream.read_u8().await.unwrap();
            match refusal {
                Refusal::Reset => SockRef::from(&stream)
                    .set_linger(Some(Duration::ZERO))
                    .unwrap(),
                // Unread data would turn the close into a reset.
                Refusal::Close => {
                    stream.shutdown().await.unwrap();
                    let _ = stream.read_to_end(&mut Vec::new()).await;
                }
                Refusal::Silence => silent.push(stream),
            }
        }
        let (mut stream, _) = listener.accept().await.unwrap();
        counter.fetch_add(1, Ordering::SeqCst);
        let mut data = Vec::new();
        let hello = loop {
            assert_ne!(stream.read_buf(&mut data).await.unwrap(), 0);
            if let Some(hello) = ClientHello::parse(&data).unwrap() {
                break hello.segments(Strategy::FirstByte).concat();
            }
        };
        stream.write_all(GREETING).await.unwrap();
        let (mut read, mut write) = stream.split();
        tokio::io::copy(&mut read, &mut write).await.unwrap();
        write.write_all(FAREWELL).await.unwrap();
        write.shutdown().await.unwrap();
        hello
    });
    FakeServer {
        addr,
        connections,
        hello,
    }
}

async fn start_relay(upstream: Upstream, port: u16) -> (Arc<Relay>, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = Arc::new(Relay::new(upstream));
    let handler = relay.clone();
    tokio::spawn(accept_loop(
        listener,
        Arc::new(Semaphore::new(16)),
        move |stream| handler.clone().serve(stream, port),
    ));
    (relay, addr)
}

/// Sends a hello and expects the fake server's greeting back.
async fn greeted(relay: SocketAddr, hello: &[u8]) -> TcpStream {
    let mut client = TcpStream::connect(relay).await.unwrap();
    client.write_all(hello).await.unwrap();
    let mut greeting = [0; GREETING.len()];
    timeout(Duration::from_secs(20), client.read_exact(&mut greeting))
        .await
        .expect("no greeting")
        .unwrap();
    assert_eq!(greeting, GREETING);
    client
}

async fn expect_closed(client: &mut TcpStream) {
    let read = timeout(Duration::from_secs(5), client.read(&mut [0; 16])).await;
    assert!(
        matches!(read.expect("still open"), Ok(0) | Err(_)),
        "got data instead of a close"
    );
}

#[tokio::test]
async fn relays_bytes_exactly_and_passes_on_half_close() {
    let server = fake_server(vec![]).await;
    let (_, relay) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    let mut client = greeted(relay, &client_hello("discord.com", 0)).await;

    let mut noise = Noise(4);
    let data: Vec<u8> = (0..3_000_000).map(|_| noise.below(256) as u8).collect();
    let (mut read, mut write) = client.split();
    let send = async {
        write.write_all(&data).await.unwrap();
        write.shutdown().await.unwrap();
    };
    let mut received = Vec::new();
    let receive = async { read.read_to_end(&mut received).await.unwrap() };
    tokio::join!(send, receive);
    // The farewell only arrives if the half-close reached the server and the
    // other direction stayed open.
    assert!(received == [&data, FAREWELL].concat());
}

#[tokio::test]
async fn large_hello_in_many_reads_arrives_whole() {
    let server = fake_server(vec![]).await;
    let (_, relay) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    let hello = client_hello("gateway.discord.gg", 6000);
    let mut client = TcpStream::connect(relay).await.unwrap();
    client.set_nodelay(true).unwrap();
    for piece in hello.chunks(400) {
        client.write_all(piece).await.unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    client.shutdown().await.unwrap();
    let mut received = Vec::new();
    client.read_to_end(&mut received).await.unwrap();
    assert_eq!(received, [GREETING, FAREWELL].concat());
    assert_eq!(server.hello.await.unwrap(), hello);
}

#[tokio::test]
async fn refuses_everything_but_discord() {
    let server = fake_server(vec![]).await;
    let (_, relay) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    for hello in [
        client_hello("example.com", 0),
        client_hello("notdiscord.com", 0),
        client_hello("discord.com.evil.net", 1800),
        client_hello("162.159.128.233", 0), // no server name
        b"GET / HTTP/1.1\r\nHost: discord.com\r\n\r\n".to_vec(),
        b"CONNECT discord.com:443 HTTP/1.1\r\n\r\n".to_vec(),
    ] {
        let mut client = TcpStream::connect(relay).await.unwrap();
        client.write_all(&hello).await.unwrap();
        expect_closed(&mut client).await;
    }
    assert_eq!(server.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn falls_back_when_the_server_resets_and_remembers_what_worked() {
    let server = fake_server(vec![Refusal::Reset, Refusal::Reset]).await;
    let (relay, addr) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    let hello = client_hello("discord.com", 1800);
    greeted(addr, &hello).await;
    assert_eq!(server.connections.load(Ordering::SeqCst), 3);
    assert_eq!(relay.current_strategy(), Strategy::FirstByte);
    assert_eq!(server.hello.await.unwrap(), hello);
}

#[tokio::test]
async fn falls_back_when_the_server_closes_or_stays_silent() {
    let server = fake_server(vec![Refusal::Close, Refusal::Silence]).await;
    let (relay, addr) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    greeted(addr, &client_hello("discord.com", 0)).await;
    assert_eq!(server.connections.load(Ordering::SeqCst), 3);
    assert_eq!(relay.current_strategy(), Strategy::FirstByte);
}

#[tokio::test]
async fn gives_up_when_every_strategy_fails() {
    let server = fake_server(vec![Refusal::Reset; 3]).await;
    let (_, addr) = start_relay(Upstream::Fixed(vec![server.addr]), 443).await;
    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(&client_hello("discord.com", 0))
        .await
        .unwrap();
    expect_closed(&mut client).await;
    assert_eq!(server.connections.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn skips_an_address_that_refuses_connections() {
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let server = fake_server(vec![]).await;
    let (relay, addr) = start_relay(Upstream::Fixed(vec![dead_addr, server.addr]), 443).await;
    greeted(addr, &client_hello("discord.com", 0)).await;
    assert_eq!(relay.current_strategy(), Strategy::Records);
}

#[tokio::test]
async fn a_repeated_hello_is_fragmented_too() {
    let mut retry = vec![22, 3, 3, 0, 88, 2, 0, 0, 84, 3, 3];
    retry.extend(RETRY_RANDOM);
    retry.extend([0; 50]);
    let first = client_hello("discord.com", 0);
    let second = [&[20, 3, 3, 0, 1, 1][..], &client_hello("discord.com", 1800)].concat();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = Upstream::Fixed(vec![listener.local_addr().unwrap()]);
    let (_, relay) = start_relay(upstream, 443).await;
    let mut client = TcpStream::connect(relay).await.unwrap();
    client.write_all(&first).await.unwrap();
    let (mut server, _) = listener.accept().await.unwrap();

    // One extra record header is the only thing fragmentation adds.
    let mut received = vec![0; first.len() + 5];
    server.read_exact(&mut received).await.unwrap();
    server.write_all(&retry).await.unwrap();
    let mut seen = vec![0; retry.len()];
    client.read_exact(&mut seen).await.unwrap();
    assert_eq!(seen, retry);

    client.write_all(&second).await.unwrap();
    let mut received = vec![0; second.len() + 5];
    server.read_exact(&mut received).await.unwrap();
    assert!(!received.windows(11).any(|w| w == b"discord.com"));
    assert_eq!(server_name_seen_by_rustls(&received[6..]), "discord.com");

    server.write_all(GREETING).await.unwrap();
    let mut seen = [0; GREETING.len()];
    client.read_exact(&mut seen).await.unwrap();
    assert_eq!(seen, GREETING);
}

#[tokio::test]
async fn a_server_lost_mid_transfer_ends_the_client_connection() {
    let data = vec![7; 500_000];
    let hello = client_hello("discord.com", 0);
    for reset in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream = Upstream::Fixed(vec![listener.local_addr().unwrap()]);
        let (_, relay) = start_relay(upstream, 443).await;
        let connecting = greeted(relay, &hello);
        let serving = async {
            let (mut server, _) = listener.accept().await.unwrap();
            server
                .read_buf(&mut Vec::with_capacity(4096))
                .await
                .unwrap();
            server.write_all(GREETING).await.unwrap();
            server
        };
        let (mut client, mut server) = tokio::join!(connecting, serving);

        let sending = server.write_all(&data);
        let mut received = vec![0; data.len()];
        let (sent, _) = tokio::join!(sending, client.read_exact(&mut received));
        sent.unwrap();
        assert!(received == data);
        if reset {
            SockRef::from(&server)
                .set_linger(Some(Duration::ZERO))
                .unwrap();
        }
        drop(server);
        expect_closed(&mut client).await;
    }
}

#[tokio::test]
async fn at_the_limit_connections_wait_their_turn() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let limit = Arc::new(Semaphore::new(1));
    tokio::spawn(accept_loop(listener, limit, |mut stream| async move {
        stream.write_all(b"hi").await.unwrap();
        let _ = stream.read(&mut [0; 1]).await; // until the client leaves
    }));

    let mut first = TcpStream::connect(addr).await.unwrap();
    first.read_exact(&mut [0; 2]).await.unwrap();
    let mut second = TcpStream::connect(addr).await.unwrap();
    let mut greeting = [0; 2];
    let early = timeout(Duration::from_millis(200), second.read(&mut greeting)).await;
    assert!(early.is_err(), "served beyond the limit");

    drop(first);
    let served = timeout(Duration::from_secs(5), second.read_exact(&mut greeting)).await;
    served.expect("never served").unwrap();
    assert_eq!(&greeting, b"hi");
}

// --- Engine ---

fn local_config(relay_ports: Vec<u16>) -> EngineConfig {
    EngineConfig {
        dns_addr: "127.0.0.1:0".parse().unwrap(),
        relay_ip: Ipv4Addr::LOCALHOST,
        relay_ports,
    }
}

#[tokio::test]
async fn engine_refuses_bad_configurations() {
    let everywhere = EngineConfig {
        dns_addr: "0.0.0.0:0".parse().unwrap(),
        ..local_config(vec![0])
    };
    let error = Engine::start(everywhere).await.unwrap_err();
    assert!(matches!(error, EngineError::NotLoopback(_)));

    let on_the_network = EngineConfig {
        relay_ip: Ipv4Addr::new(192, 168, 1, 10),
        ..local_config(vec![0])
    };
    let error = Engine::start(on_the_network).await.unwrap_err();
    assert!(error.to_string().contains("192.168.1.10"));

    let error = Engine::start(local_config(vec![])).await.unwrap_err();
    assert!(matches!(error, EngineError::NoRelayPorts));
}

#[tokio::test]
async fn only_the_first_relay_port_is_required() {
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken_addr = taken.local_addr().unwrap();

    let error = Engine::start(local_config(vec![taken_addr.port(), 0]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains(&taken_addr.to_string()));

    let engine = Engine::start(local_config(vec![0, taken_addr.port()]))
        .await
        .unwrap();
    engine.shutdown().await;

    let dns = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dns_addr = dns.local_addr().unwrap();
    let config = EngineConfig {
        dns_addr,
        ..local_config(vec![0])
    };
    let error = Engine::start(config).await.unwrap_err();
    assert!(error.to_string().contains(&dns_addr.to_string()));
}

#[tokio::test]
async fn shutdown_closes_connections_and_frees_the_port() {
    let port = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    for _ in 0..3 {
        let engine = Engine::start(local_config(vec![port])).await.unwrap();
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        client.write_all(&[22, 3, 1]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let started = Instant::now();
        engine.shutdown().await;
        expect_closed(&mut client).await;
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

// --- Live, on a network that blocks Discord ---

pub(crate) fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("dodpi_core=debug")
        .try_init();
}

/// Completes a TLS handshake, certificate check included.
async fn handshake(
    addr: SocketAddr,
    host: &str,
    config: ClientConfig,
) -> io::Result<HandshakeKind> {
    let tcp = TcpStream::connect(addr).await?;
    tcp.set_nodelay(true)?;
    let name = ServerName::try_from(host.to_owned()).unwrap();
    let connecting = TlsConnector::from(Arc::new(config)).connect(name, tcp);
    let stream = timeout(Duration::from_secs(30), connecting).await??;
    Ok(stream.get_ref().1.handshake_kind().unwrap())
}

#[tokio::test]
#[ignore = "needs a network that blocks Discord"]
async fn live_each_strategy_reaches_discord() {
    log_to_stdout();
    let resolver = Resolver::new();
    let real = resolver.resolve("discord.com").await.unwrap()[0];
    let direct = handshake((real, 443).into(), "discord.com", tls_config()).await;
    println!("control, direct to {real}: {direct:?}");
    assert!(direct.is_err(), "Discord is not blocked here");

    // Cloudflare does not accept P-384, so offering it first makes the server ask
    // for a second hello.
    let mut unusual = crypto_provider();
    unusual.kx_groups.insert(0, ring::kx_group::SECP384R1);
    let cases = [
        (crypto_provider(), 0, HandshakeKind::Full),
        (crypto_provider(), 1800, HandshakeKind::Full),
        (unusual, 1800, HandshakeKind::FullWithHelloRetryRequest),
    ];
    for (index, strategy) in Strategy::ALL.into_iter().enumerate() {
        for host in ["discord.com", "gateway.discord.gg", "cdn.discordapp.com"] {
            for (provider, size, expected) in &cases {
                let (relay, addr) = start_relay(Upstream::discord(), 443).await;
                relay.set_strategy(index);
                let mut config = tls_config_with(provider.clone());
                config.alpn_protocols = vec![vec![b'x'; 200]; size / 200];
                config.alpn_protocols.push(b"http/1.1".to_vec());
                let started = Instant::now();
                let result = handshake(addr, host, config).await;
                let elapsed = started.elapsed();
                println!("{strategy:?} {host} hello>={size}: {result:?} in {elapsed:?}");
                assert_eq!(result.unwrap(), *expected);
                assert_eq!(relay.current_strategy(), strategy, "needed a fallback");
            }
        }
    }
}
