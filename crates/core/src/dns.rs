//! DNS responder: sends Discord names to the relay and refuses everything else.
//!
//! Queries are parsed by hand because all we do is echo the question, and that
//! has to work for record types and options a DNS library may not know.

use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::{sleep, timeout};
use tracing::debug;

use crate::is_discord_domain;
use crate::reader::Reader;

/// Short, so names stop pointing at the relay soon after the service stops.
const TTL_SECONDS: u32 = 10;
const TCP_IDLE: Duration = Duration::from_secs(10);

const HEADER_LEN: usize = 12;
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;

const FLAG_RESPONSE: u16 = 0x8000;
const FLAG_RECURSION_DESIRED: u16 = 0x0100;
const FLAG_RECURSION_AVAILABLE: u16 = 0x0080;
const OPCODE_MASK: u16 = 0x7800;

const NOERROR: u16 = 0;
const NOTIMP: u16 = 4;
const REFUSED: u16 = 5;

pub(crate) async fn serve_udp(socket: UdpSocket, relay_ip: Ipv4Addr) {
    let mut buf = [0; 4096];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((len, peer)) => {
                if let Some(reply) = answer(&buf[..len], relay_ip) {
                    let _ = socket.send_to(&reply, peer).await;
                }
            }
            // Windows reports here that an earlier reply found nobody listening.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => {
                debug!("DNS receive failed: {e}");
                sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

pub(crate) async fn serve_tcp(mut stream: TcpStream, relay_ip: Ipv4Addr) {
    // Any error, timeout or malformed query simply ends the connection.
    while let Ok(Ok(query)) = timeout(TCP_IDLE, read_tcp_query(&mut stream)).await {
        let Some(reply) = answer(&query, relay_ip) else {
            return;
        };
        let mut message = (reply.len() as u16).to_be_bytes().to_vec();
        message.extend(reply);
        if stream.write_all(&message).await.is_err() {
            return;
        }
    }
}

async fn read_tcp_query(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut query = vec![0; stream.read_u16().await?.into()];
    stream.read_exact(&mut query).await?;
    Ok(query)
}

/// The reply to `query`, or `None` if it is not a well-formed query.
fn answer(query: &[u8], relay_ip: Ipv4Addr) -> Option<Vec<u8>> {
    let mut reader = Reader(query);
    let id = reader.u16()?;
    let flags = reader.u16()?;
    let question_count = reader.u16()?;
    reader.take(6)?; // the other record counts
    // Answering a response could start an endless exchange with another server.
    if flags & FLAG_RESPONSE != 0 || question_count != 1 {
        return None;
    }
    let name = read_name(&mut reader)?;
    let record_type = reader.u16()?;
    let class = reader.u16()?;
    let question = &query[HEADER_LEN..query.len() - reader.0.len()];

    let code = if flags & OPCODE_MASK != 0 {
        NOTIMP
    } else if !is_discord_domain(&name) {
        REFUSED
    } else {
        NOERROR
    };
    // AAAA, HTTPS and the rest get an empty answer: the name exists, but only
    // over IPv4. That also keeps clients off QUIC and encrypted ClientHello,
    // which the relay cannot carry.
    let has_answer = code == NOERROR && record_type == TYPE_A && class == CLASS_IN;

    let reply_flags = FLAG_RESPONSE
        | (flags & (OPCODE_MASK | FLAG_RECURSION_DESIRED))
        | FLAG_RECURSION_AVAILABLE
        | code;
    let mut reply = Vec::with_capacity(HEADER_LEN + question.len() + 16);
    for field in [id, reply_flags, 1, has_answer.into(), 0, 0] {
        reply.extend(field.to_be_bytes());
    }
    reply.extend(question);
    if has_answer {
        reply.extend([0xC0, HEADER_LEN as u8]); // pointer to the name in the question
        reply.extend(TYPE_A.to_be_bytes());
        reply.extend(CLASS_IN.to_be_bytes());
        reply.extend(TTL_SECONDS.to_be_bytes());
        reply.extend(4u16.to_be_bytes());
        reply.extend(relay_ip.octets());
    }
    Some(reply)
}

fn read_name(reader: &mut Reader) -> Option<String> {
    let mut name = String::new();
    loop {
        let label = reader.block8()?;
        if label.is_empty() {
            return Some(name);
        }
        // Over 63 is a compression pointer, which has nothing to point at here.
        // A dot inside a label would read as a different name.
        if label.len() > 63 || label.contains(&b'.') || name.len() + label.len() > 253 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Noise;
    use simple_dns::rdata::RData;
    use simple_dns::{CLASS, Packet, PacketFlag, QCLASS, QTYPE, Question, RCODE, TYPE};
    use tokio::net::TcpListener;

    const RELAY: Ipv4Addr = crate::LOOPBACK;

    fn query(name: &str, record_type: TYPE) -> Vec<u8> {
        let mut packet = Packet::new_query(0xBEEF);
        packet.set_flags(PacketFlag::RECURSION_DESIRED);
        packet.questions.push(Question::new(
            name.try_into().unwrap(),
            QTYPE::TYPE(record_type),
            QCLASS::CLASS(CLASS::IN),
            false,
        ));
        packet.build_bytes_vec().unwrap()
    }

    #[test]
    fn discord_a_query_gets_the_relay_address() {
        for name in ["discord.com", "gateway.discord.gg", "CDN.DiscordApp.com"] {
            let reply = answer(&query(name, TYPE::A), RELAY).unwrap();
            let reply = Packet::parse(&reply).unwrap();
            assert_eq!(reply.id(), 0xBEEF);
            assert!(reply.has_flags(PacketFlag::RESPONSE | PacketFlag::RECURSION_DESIRED));
            assert_eq!(reply.rcode(), RCODE::NoError);
            assert_eq!(reply.questions[0].qname.to_string(), name);
            assert_eq!(reply.answers.len(), 1);
            assert_eq!(reply.answers[0].name.to_string(), name);
            assert_eq!(reply.answers[0].ttl, TTL_SECONDS);
            let RData::A(a) = &reply.answers[0].rdata else {
                panic!("not an A record");
            };
            assert_eq!(Ipv4Addr::from(a.address), RELAY);
        }
    }

    #[test]
    fn other_types_get_an_empty_answer() {
        for record_type in [TYPE::AAAA, TYPE::HTTPS, TYPE::SVCB, TYPE::TXT, TYPE::MX] {
            let reply = answer(&query("discord.com", record_type), RELAY).unwrap();
            let reply = Packet::parse(&reply).unwrap();
            assert_eq!(reply.rcode(), RCODE::NoError);
            assert!(reply.answers.is_empty());
        }
        // A type no library knows about.
        let mut unknown = query("discord.com", TYPE::A);
        let type_at = unknown.len() - 4;
        unknown[type_at..type_at + 2].copy_from_slice(&0xFEDCu16.to_be_bytes());
        let reply = answer(&unknown, RELAY).unwrap();
        assert_eq!(reply[3] & 0x0F, NOERROR as u8);
        assert_eq!(reply[6..8], [0, 0]);
    }

    #[test]
    fn other_names_are_refused() {
        for name in ["example.com", "notdiscord.com", "discord.com.evil.net", ""] {
            let reply = answer(&query(name, TYPE::A), RELAY).unwrap();
            let reply = Packet::parse(&reply).unwrap();
            assert_eq!(reply.rcode(), RCODE::Refused, "{name}");
            assert!(reply.answers.is_empty());
        }
    }

    #[test]
    fn edns_options_are_accepted() {
        let mut with_edns = query("discord.com", TYPE::A);
        with_edns[11] = 1; // one additional record
        with_edns.extend([0, 0, 41, 16, 0, 0, 0, 0, 0, 0, 0]);
        let reply = answer(&with_edns, RELAY).unwrap();
        assert_eq!(Packet::parse(&reply).unwrap().answers.len(), 1);
    }

    #[test]
    fn malformed_queries_never_panic() {
        let good = query("gateway.discord.gg", TYPE::A);
        for len in 0..good.len() {
            assert!(answer(&good[..len], RELAY).is_none());
        }
        let mut response = good.clone();
        response[2] |= 0x80;
        assert!(answer(&response, RELAY).is_none());
        let mut pointer = good.clone();
        pointer[HEADER_LEN] = 0xC0;
        assert!(answer(&pointer, RELAY).is_none());

        let mut noise = Noise(1);
        for _ in 0..50_000 {
            let mut mangled = good.clone();
            for _ in 0..1 + noise.below(6) {
                let at = noise.below(mangled.len());
                mangled[at] = noise.below(256) as u8;
            }
            let _ = answer(&mangled, RELAY);
        }
    }

    #[tokio::test]
    async fn udp_keeps_serving_after_garbage_and_vanished_clients() {
        async fn bound() -> UdpSocket {
            UdpSocket::bind("127.0.0.1:0").await.unwrap()
        }
        let socket = bound().await;
        let addr = socket.local_addr().unwrap();
        let server = tokio::spawn(serve_udp(socket, RELAY));

        let good = query("discord.com", TYPE::A);
        for _ in 0..5 {
            bound().await.send_to(&good, addr).await.unwrap();
        }
        let client = bound().await;
        client.send_to(b"", addr).await.unwrap();
        client.send_to(&[0xFF; 9000], addr).await.unwrap();
        client.send_to(&good, addr).await.unwrap();
        let mut buf = [0; 512];
        let len = timeout(Duration::from_secs(5), client.recv(&mut buf))
            .await
            .expect("no reply")
            .unwrap();
        assert_eq!(Packet::parse(&buf[..len]).unwrap().answers.len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn tcp_answers_several_queries_on_one_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let server = tokio::spawn(serve_tcp(stream, RELAY));

        for name in ["discord.com", "example.com"] {
            let query = query(name, TYPE::A);
            client.write_u16(query.len() as u16).await.unwrap();
            client.write_all(&query).await.unwrap();
            let reply = read_tcp_query(&mut client).await.unwrap();
            let reply = Packet::parse(&reply).unwrap();
            assert_eq!(reply.answers.len(), usize::from(name == "discord.com"));
        }
        // A malformed query ends the connection instead of the server.
        client.write_all(&[0, 3, 1, 2, 3]).await.unwrap();
        assert_eq!(client.read(&mut [0; 16]).await.unwrap(), 0);
        server.await.unwrap();
    }
}
