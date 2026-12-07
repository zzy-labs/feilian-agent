//! Answer DNS for the command with synthetic addresses for every approved name.
//!
//! The responder never forwards a query: forwarding would resolve a name in a place
//! the policy does not see, and the client would then connect to an address whose
//! name is lost. Instead every A/AAAA query gets an address from the synthetic range,
//! and the stack recovers the name from that address when the flow is dialed.
//!
//! Ported from `codex-rs/linux-sandbox/src/managed_tcp_dns.rs` (Apache-2.0,
//! https://github.com/openai/codex).

use std::io;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use hickory_proto::op::{Header, Message, MessageType, OpCode, Query, ResponseCode};
use hickory_proto::rr::{DNSClass, RData, Record, RecordType};
use hickory_proto::serialize::binary::{BinDecodable, BinDecoder, BinEncodable};

use crate::names::Names;

/// A DNS message over UDP is capped at 512 bytes without EDNS; a longer one is not
/// something this responder will parse.
const MAX_QUERY: usize = 4096;
/// DNS-over-TCP connections answer at most this many pipelined queries.
const TCP_QUERIES_PER_CONNECTION: usize = 32;
const TCP_WORKERS: usize = 4;
const TCP_TIMEOUT: Duration = Duration::from_secs(2);

impl Names {
    /// Build the reply for one query, or `None` for anything not understood.
    pub(crate) fn answer(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        if packet.len() > MAX_QUERY {
            return None;
        }
        // Decode one question only. EDNS and other trailing bytes never go to a
        // resolver or into the reply, and untrusted section counts never size an
        // allocation.
        let mut decoder = BinDecoder::new(packet);
        let header = Header::read(&mut decoder).ok()?;
        if header.message_type != MessageType::Query
            || header.op_code != OpCode::Query
            || header.counts.queries != 1
            || header.counts.answers != 0
            || header.counts.authorities != 0
        {
            return None;
        }
        let start = decoder.index();
        let query = Query::read(&mut decoder).ok()?;
        // The first question has no earlier name to reference. Reject compression
        // and labels that would require escapes when converted to a SOCKS hostname.
        if query.to_bytes().ok()? != decoder.slice_from(start).ok()?
            || !query
                .name
                .iter()
                .flatten()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }

        let mut reply = Message::response(header.id, OpCode::Query);
        reply.metadata.recursion_desired = header.recursion_desired;
        reply.metadata.recursion_available = true;
        if query.query_class == DNSClass::IN
            && matches!(query.query_type, RecordType::A | RecordType::AAAA)
            && !query.name.is_root()
        {
            let host = query
                .name
                .to_ascii()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            match self.address(&host, query.query_type == RecordType::AAAA) {
                Some(ip) => {
                    reply.add_answer(Record::from_rdata(query.name.clone(), 60, RData::from(ip)));
                }
                None => reply.metadata.response_code = ResponseCode::ServFail,
            }
        }
        reply.add_query(query);
        reply.to_vec().ok()
    }
}

/// Serve UDP and TCP DNS until the process exits.
pub(crate) fn serve(names: Arc<Mutex<Names>>, udp: UdpSocket, tcp: TcpListener) -> io::Result<()> {
    let udp_names = Arc::clone(&names);
    thread::Builder::new().spawn(move || {
        let mut buf = [0; MAX_QUERY];
        while let Ok((n, peer)) = udp.recv_from(&mut buf) {
            let reply = udp_names
                .lock()
                .ok()
                .and_then(|mut table| table.answer(&buf[..n]));
            if let Some(reply) = reply {
                let _ = udp.send_to(&reply, peer);
            }
        }
    })?;
    // Fixed workers bound concurrent DNS-over-TCP exchanges. Some resolvers
    // pipeline A and AAAA queries on the same connection.
    for _ in 0..TCP_WORKERS {
        let listener = tcp.try_clone()?;
        let names = Arc::clone(&names);
        thread::Builder::new().spawn(move || {
            while let Ok(stream) = crate::relay::accept_with_backoff(&listener) {
                let _ = answer_tcp(stream, &names);
            }
        })?;
    }
    Ok(())
}

fn answer_tcp(mut stream: TcpStream, names: &Mutex<Names>) -> io::Result<()> {
    let timeout = Some(TCP_TIMEOUT);
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let mut buf = [0; MAX_QUERY];
    for _ in 0..TCP_QUERIES_PER_CONNECTION {
        let mut size = [0; 2];
        stream.read_exact(&mut size)?;
        let query = buf
            .get_mut(..usize::from(u16::from_be_bytes(size)))
            .ok_or_else(|| io::Error::other("oversized DNS query"))?;
        stream.read_exact(query)?;
        let reply = names
            .lock()
            .map_err(|_| io::Error::other("DNS name table is unavailable"))?
            .answer(query)
            .ok_or_else(|| io::Error::other("invalid DNS query"))?;
        stream.write_all(&(reply.len() as u16).to_be_bytes())?;
        stream.write_all(&reply)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::op::Message as DnsMessage;
    use hickory_proto::rr::{Name, RData};
    fn query(name: &str, query_type: RecordType) -> Vec<u8> {
        let mut message = DnsMessage::new(0, MessageType::Query, OpCode::Query);
        message.metadata.recursion_desired = true;
        message.add_query(Query::query(
            Name::from_ascii(name).expect("valid name"),
            query_type,
        ));
        message.to_vec().expect("encode query")
    }

    fn answer(table: &mut Names, name: &str, query_type: RecordType) -> DnsMessage {
        let request = query(name, query_type);
        let bytes = table.answer(&request).expect("an answer");
        DnsMessage::from_vec(&bytes).expect("decode answer")
    }

    #[test]
    fn an_a_query_gets_a_stable_synthetic_address() {
        let mut table = Names::default();
        let first = answer(&mut table, "example.com.", RecordType::A);
        let second = answer(&mut table, "example.com.", RecordType::A);
        let address_of = |message: &DnsMessage| match &message.answers[0].data {
            RData::A(a) => a.0,
            other => panic!("expected an A record, got {other:?}"),
        };
        assert!(matches!(first.answers[0].data, RData::A(_)));
        assert_eq!(address_of(&first), address_of(&second));
        let v4 = address_of(&first);
        assert_eq!(
            u32::from(v4) & 0xfffe_0000,
            crate::names::V4_BASE,
            "the answer must come from the synthetic range"
        );
    }

    #[test]
    fn an_aaaa_query_gets_the_same_index_in_v6() {
        let mut table = Names::default();
        let a = answer(&mut table, "example.com.", RecordType::A);
        let aaaa = answer(&mut table, "example.com.", RecordType::AAAA);
        let v4 = match &a.answers[0].data {
            RData::A(a) => u32::from(a.0),
            other => panic!("expected A, got {other:?}"),
        };
        let v6 = match &aaaa.answers[0].data {
            RData::AAAA(aaaa) => u128::from(aaaa.0),
            other => panic!("expected AAAA, got {other:?}"),
        };
        assert_eq!(
            v6 - crate::names::V6_BASE,
            u128::from(v4 - crate::names::V4_BASE)
        );
    }

    #[test]
    fn an_unparseable_or_unsupported_query_gets_no_reply() {
        let mut table = Names::default();
        assert!(table.answer(&[0, 1, 2]).is_none());
        // A response, not a query, must never be answered.
        let message = DnsMessage::new(0, MessageType::Response, OpCode::Query);
        assert!(table.answer(&message.to_vec().expect("encode")).is_none());
    }
}
