//! Discord-only DPI bypass engine.
//!
//! Two loopback listeners, no driver, no admin rights:
//! * a DNS responder that answers Discord names with the relay's address;
//! * a TCP relay that forwards Discord TLS with a fragmented ClientHello.

use std::net::{Ipv4Addr, SocketAddr};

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

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub dns_addr: SocketAddr,
    pub relay_ip: Ipv4Addr,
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
