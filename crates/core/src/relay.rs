//! TCP relay: reads the client's ClientHello, sends it to the real server in a
//! form that passes inspection, then copies bytes both ways untouched.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional_with_sizes};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tracing::{debug, info, warn};

use crate::hello::{ClientHello, Strategy, is_retry_request};
use crate::is_discord_domain;
use crate::resolver::Resolver;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Addresses tried per strategy before giving up on connecting.
const CONNECT_TRIES: usize = 3;
/// How long a server may stay silent before the next strategy is tried.
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(4);
/// Limit for reaching a server, including name lookup and every retry.
const ESTABLISH_TIMEOUT: Duration = Duration::from_secs(25);
/// Long enough that segments are not merged on the way out.
const SEGMENT_PAUSE: Duration = Duration::from_millis(50);
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const COPY_BUFFER: usize = 32 * 1024;
const WARNING_INTERVAL: Duration = Duration::from_secs(60);

/// Where connections lead.
pub(crate) enum Upstream {
    /// The real servers. The resolver only returns public addresses.
    Discord(Box<Resolver>),
    /// Fake servers, for tests only: this variant does not exist in real builds.
    #[cfg(test)]
    Fixed(Vec<SocketAddr>),
}

impl Upstream {
    pub fn discord() -> Self {
        Self::Discord(Box::new(Resolver::new()))
    }

    async fn addresses(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        match self {
            Self::Discord(resolver) => {
                let addresses = resolver.resolve(host).await?;
                Ok(addresses.into_iter().map(|ip| (ip, port).into()).collect())
            }
            #[cfg(test)]
            Self::Fixed(addresses) => Ok(addresses.clone()),
        }
    }
}

/// A connection on which the server has answered.
struct Established {
    server: TcpStream,
    /// The first bytes from the server, not yet passed to the client.
    greeting: Vec<u8>,
    /// Index of the strategy that got through.
    strategy: usize,
}

pub(crate) struct Relay {
    upstream: Upstream,
    /// Index of the strategy that worked last; it is tried first.
    strategy: AtomicUsize,
    last_warning: Mutex<Option<Instant>>,
}

impl Relay {
    pub fn new(upstream: Upstream) -> Self {
        Self {
            upstream,
            strategy: AtomicUsize::new(0),
            last_warning: Mutex::new(None),
        }
    }

    /// Serves one client. `port` is the port to reach on the real server.
    pub async fn serve(self: Arc<Self>, mut client: TcpStream, port: u16) {
        let _ = client.set_nodelay(true);
        let hello = match timeout(HELLO_TIMEOUT, read_hello(&mut client)).await {
            Ok(Ok(hello)) => hello,
            Ok(Err(e)) => return debug!("connection refused: {e}"),
            Err(_) => return debug!("connection refused: no ClientHello in time"),
        };
        let host = hello.host();
        // Without this check any local program could use us as an open proxy.
        if !is_discord_domain(host) {
            return debug!("connection refused: {host} is not a Discord name");
        }

        let established = timeout(ESTABLISH_TIMEOUT, self.establish(&hello, port)).await;
        let established = match established.map_err(io::Error::from).flatten() {
            Ok(established) => established,
            Err(e) => return self.report_failure(host, &e),
        };
        match self.carry(client, established).await {
            Ok((sent, received)) => debug!("{host}: closed, {sent} B out, {received} B in"),
            Err(e) => debug!("{host}: closed, {e}"),
        }
    }

    /// Reaches `hello`'s server, trying one strategy after the other.
    ///
    /// Blocking happens before the server's first byte. Until then the client has
    /// seen nothing, so a failed attempt can be repeated without it noticing.
    async fn establish(&self, hello: &ClientHello, port: u16) -> io::Result<Established> {
        let host = hello.host();
        let addresses = self.upstream.addresses(host, port).await?;
        let first = self.strategy.load(Ordering::Relaxed);
        let mut last_error = io::Error::other("no strategy");
        for attempt in 0..Strategy::ALL.len() {
            let strategy = (first + attempt) % Strategy::ALL.len();
            let name = Strategy::ALL[strategy];
            // Each attempt starts with a different address, in case one is bad.
            let mut server = connect(&addresses, attempt).await?;
            match greet(&mut server, hello, name).await {
                Ok(greeting) => {
                    debug!("{host}: connected with {name:?}");
                    if self.strategy.swap(strategy, Ordering::Relaxed) != strategy {
                        info!("now using strategy {name:?}");
                    }
                    return Ok(Established {
                        server,
                        greeting,
                        strategy,
                    });
                }
                Err(e) => {
                    debug!("{host}: {name:?} failed: {e}");
                    last_error = e;
                }
            }
        }
        Err(last_error)
    }

    /// Copies both ways until both sides are done.
    async fn carry(&self, mut client: TcpStream, start: Established) -> io::Result<(u64, u64)> {
        let Established {
            mut server,
            mut greeting,
            strategy,
        } = start;
        if is_retry_request(&greeting) == Some(true) {
            // The client now repeats its hello, name included, and inspection is
            // still watching.
            client.write_all(&greeting).await?;
            let hello = timeout(HELLO_TIMEOUT, read_hello(&mut client)).await??;
            let reply = greet(&mut server, &hello, Strategy::ALL[strategy]).await;
            greeting = reply.inspect_err(|_| {
                // Too late to retry here, but the client's next attempt can differ.
                let next = (strategy + 1) % Strategy::ALL.len();
                let order = Ordering::Relaxed;
                let _ = self.strategy.compare_exchange(strategy, next, order, order);
            })?;
        }
        client.write_all(&greeting).await?;
        // No idle timeout: gateway connections stay open for days.
        copy_bidirectional_with_sizes(&mut client, &mut server, COPY_BUFFER, COPY_BUFFER).await
    }

    /// Clients retry often, so only one failure a minute reaches the normal log.
    fn report_failure(&self, host: &str, error: &io::Error) {
        let mut last = self
            .last_warning
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.is_none_or(|at| at.elapsed() >= WARNING_INTERVAL) {
            *last = Some(Instant::now());
            warn!("cannot reach {host}: {error}");
        } else {
            debug!("cannot reach {host}: {error}");
        }
    }
}

async fn read_hello(client: &mut TcpStream) -> io::Result<ClientHello> {
    let mut data = Vec::with_capacity(4096);
    // The parser bounds how much it asks for.
    loop {
        if client.read_buf(&mut data).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(hello) = ClientHello::parse(&data).map_err(io::Error::other)? {
            return Ok(hello);
        }
    }
}

async fn connect(addresses: &[SocketAddr], skip: usize) -> io::Result<TcpStream> {
    let mut last_error = io::Error::other("no address");
    let tries = addresses.len().min(CONNECT_TRIES);
    for address in addresses.iter().cycle().skip(skip).take(tries) {
        let connected = timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await;
        match connected.map_err(io::Error::from).flatten() {
            Ok(server) => {
                // Without this the system may merge the segments we send.
                server.set_nodelay(true)?;
                let keepalive = TcpKeepalive::new()
                    .with_time(KEEPALIVE_IDLE)
                    .with_interval(KEEPALIVE_INTERVAL);
                SockRef::from(&server).set_tcp_keepalive(&keepalive)?;
                return Ok(server);
            }
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

/// Sends the hello and waits for the server's first bytes.
async fn greet(
    server: &mut TcpStream,
    hello: &ClientHello,
    strategy: Strategy,
) -> io::Result<Vec<u8>> {
    for (i, segment) in hello.segments(strategy).iter().enumerate() {
        if i > 0 {
            sleep(SEGMENT_PAUSE).await;
        }
        server.write_all(segment).await?;
    }
    let mut greeting = Vec::with_capacity(COPY_BUFFER);
    let received = async {
        while is_retry_request(&greeting).is_none() {
            if server.read_buf(&mut greeting).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        io::Result::Ok(())
    };
    timeout(FIRST_BYTE_TIMEOUT, received).await??;
    Ok(greeting)
}

#[cfg(test)]
impl Relay {
    pub fn current_strategy(&self) -> Strategy {
        Strategy::ALL[self.strategy.load(Ordering::Relaxed)]
    }

    pub fn set_strategy(&self, index: usize) {
        self.strategy.store(index, Ordering::Relaxed);
    }
}
