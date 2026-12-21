//! Discord-only DPI bypass engine.
//!
//! Two loopback listeners, no driver, no admin rights:
//! * a DNS responder that answers Discord names with the relay's address;
//! * a TCP relay that forwards Discord TLS with a fragmented ClientHello.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

mod dns;
mod hello;
mod reader;
mod relay;
mod resolver;
#[cfg(test)]
mod tests;

/// Private loopback address, so we never collide with software on 127.0.0.1.
pub const LOOPBACK: Ipv4Addr = Ipv4Addr::new(127, 77, 0, 1);

/// TLS ports Discord uses (443, plus Cloudflare's alternates for voice signalling).
pub const RELAY_PORTS: [u16; 6] = [443, 2053, 2083, 2087, 2096, 8443];

/// Every domain the program touches. Each entry also covers its subdomains.
pub const DISCORD_DOMAINS: &[&str] = &[
    "discord.com",
    "discord.gg",
    "discord.media",
    "discordapp.com",
    "discordapp.net",
    "discordcdn.com",
    "discord.gift",
    "discord.new",
    "discord.dev",
    "discord.co",
    "dis.gd",
    "discordsays.com",
    "discordstatus.com",
];

/// Far more than Discord and a browser open together; stops a runaway client
/// from exhausting sockets.
const MAX_RELAY_CONNECTIONS: usize = 1024;
const MAX_DNS_CONNECTIONS: usize = 64;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Loopback address of the DNS responder (UDP and TCP).
    pub dns_addr: SocketAddr,
    /// Loopback address of the relay, and the answer given for Discord names.
    pub relay_ip: Ipv4Addr,
    /// A connection is forwarded to the same port it arrived on. The first port
    /// is required; the others are skipped with a warning if they are taken.
    pub relay_ports: Vec<u16>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            dns_addr: SocketAddr::from((LOOPBACK, 53)),
            relay_ip: LOOPBACK,
            relay_ports: RELAY_PORTS.to_vec(),
        }
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum EngineError {
    /// Listening anywhere else would offer the relay to the whole network.
    NotLoopback(IpAddr),
    NoRelayPorts,
    Bind {
        protocol: &'static str,
        addr: SocketAddr,
        source: io::Error,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLoopback(ip) => write!(f, "{ip} is not a loopback address"),
            Self::NoRelayPorts => write!(f, "no relay port configured"),
            Self::Bind {
                protocol,
                addr,
                source,
            } => write!(f, "cannot listen on {addr} ({protocol}): {source}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// A running engine. Dropping it stops it as well, but only [`Engine::shutdown`]
/// waits until the ports are free again.
#[derive(Debug)]
pub struct Engine {
    listeners: JoinSet<()>,
}

impl Engine {
    /// Binds every listener, then serves in the background on the current tokio
    /// runtime.
    pub async fn start(config: EngineConfig) -> Result<Self, EngineError> {
        let EngineConfig {
            dns_addr,
            relay_ip,
            relay_ports,
        } = config;
        for ip in [dns_addr.ip(), relay_ip.into()] {
            if !ip.is_loopback() {
                return Err(EngineError::NotLoopback(ip));
            }
        }
        let Some((&first_port, alternate_ports)) = relay_ports.split_first() else {
            return Err(EngineError::NoRelayPorts);
        };

        let dns_udp = UdpSocket::bind(dns_addr)
            .await
            .map_err(|source| EngineError::Bind {
                protocol: "UDP",
                addr: dns_addr,
                source,
            })?;
        let dns_tcp = bind_tcp(dns_addr).await?;
        let mut relays = vec![(first_port, bind_tcp((relay_ip, first_port).into()).await?)];
        for &port in alternate_ports {
            match bind_tcp((relay_ip, port).into()).await {
                Ok(listener) => relays.push((port, listener)),
                Err(e) => warn!("{e}; continuing without this port"),
            }
        }
        let ports: Vec<u16> = relays.iter().map(|(port, _)| *port).collect();

        let mut listeners = JoinSet::new();
        listeners.spawn(dns::serve_udp(dns_udp, relay_ip));
        let dns_limit = Arc::new(Semaphore::new(MAX_DNS_CONNECTIONS));
        listeners.spawn(accept_loop(dns_tcp, dns_limit, move |stream| {
            dns::serve_tcp(stream, relay_ip)
        }));

        let relay = Arc::new(relay::Relay::new(relay::Upstream::discord()));
        let relay_limit = Arc::new(Semaphore::new(MAX_RELAY_CONNECTIONS));
        for (port, listener) in relays {
            let relay = relay.clone();
            listeners.spawn(accept_loop(listener, relay_limit.clone(), move |stream| {
                relay.clone().serve(stream, port)
            }));
        }
        info!("engine running: DNS on {dns_addr}, relay on {relay_ip} ports {ports:?}");
        Ok(Self { listeners })
    }

    /// Closes the listeners and every open connection.
    pub async fn shutdown(mut self) {
        self.listeners.shutdown().await;
        info!("engine stopped");
    }
}

/// True for the names in [`DISCORD_DOMAINS`] and their subdomains.
pub fn is_discord_domain(name: &str) -> bool {
    discord_domain_of(name).is_some()
}

/// The entry of [`DISCORD_DOMAINS`] that `name` falls under.
fn discord_domain_of(name: &str) -> Option<&'static str> {
    let name = name.strip_suffix('.').unwrap_or(name).as_bytes();
    DISCORD_DOMAINS.iter().copied().find(|domain| {
        let Some(prefix_len) = name.len().checked_sub(domain.len()) else {
            return false;
        };
        let (prefix, suffix) = name.split_at(prefix_len);
        suffix.eq_ignore_ascii_case(domain.as_bytes())
            && (prefix.is_empty() || (prefix.len() > 1 && prefix.ends_with(b".")))
    })
}

async fn bind_tcp(addr: SocketAddr) -> Result<TcpListener, EngineError> {
    TcpListener::bind(addr)
        .await
        .map_err(|source| EngineError::Bind {
            protocol: "TCP",
            addr,
            source,
        })
}

/// Accepts forever, running `handle` for each connection. The connections belong
/// to this future: when it is dropped, they close.
async fn accept_loop<F, Fut>(listener: TcpListener, limit: Arc<Semaphore>, handle: F)
where
    F: Fn(TcpStream) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    // At the limit, further connections wait in the listen queue.
                    let permit = limit.clone().acquire_owned().await;
                    let work = handle(stream);
                    connections.spawn(async move {
                        let _permit = permit;
                        work.await;
                    });
                }
                Err(e) => {
                    debug!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            // Forget finished connections.
            Some(_) = connections.join_next() => {}
        }
    }
}
