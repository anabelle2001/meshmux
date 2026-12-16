//! Minimal DNS message handling: read a query, write an answer.
//!
//! Only what the resolver needs: one question, A/AAAA answers, NODATA and
//! NXDOMAIN. Other well-formed queries are forwarded upstream untouched.

use std::net::IpAddr;

pub const TYPE_A: u16 = 1;
pub const TYPE_AAAA: u16 = 28;
const CLASS_IN: u16 = 1;
const RCODE_FORMERR: u8 = 1;
const RCODE_NXDOMAIN: u16 = 3;
const RCODE_NOTIMP: u8 = 4;
const HEADER: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub id: u16,
    /// Lower-case, without the trailing dot.
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
    question_end: usize,
    recursion_desired: bool,
}

/// What to say about a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The name exists. Addresses that don't match the query type are left
    /// out; an empty answer is NODATA.
    Addrs(Vec<IpAddr>),
    NxDomain,
}

/// Parses a standard query with exactly one question.
pub fn parse_query(msg: &[u8]) -> Option<Query> {
    if msg.len() < HEADER {
        return None;
    }
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    let is_response = flags & 0x8000 != 0;
    let opcode = (flags >> 11) & 0x0f;
    let qdcount = u16::from_be_bytes([msg[4], msg[5]]);
    if is_response || opcode != 0 || qdcount != 1 {
        return None;
    }
    let mut labels = Vec::new();
    let mut i = HEADER;
    loop {
        let len = usize::from(*msg.get(i)?);
        i += 1;
        if len == 0 {
            break;
        }
        if len > 63 {
            return None; // compression pointers don't appear in a lone question
        }
        let label = msg.get(i..i + len)?;
        labels.push(String::from_utf8_lossy(label).to_ascii_lowercase());
        i += len;
    }
    let qtype = u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]);
    let qclass = u16::from_be_bytes([*msg.get(i + 2)?, *msg.get(i + 3)?]);
    Some(Query {
        id: u16::from_be_bytes([msg[0], msg[1]]),
        name: labels.join("."),
        qtype,
        qclass,
        question_end: i + 4,
        recursion_desired: flags & 0x0100 != 0,
    })
}

/// The reply to a message [`parse_query`] doesn't understand, or `None` if it
/// deserves none. Never forward such a message: it may ask for one of our names.
pub fn refuse(msg: &[u8]) -> Option<Vec<u8>> {
    if msg.len() < HEADER || msg[2] & 0x80 != 0 {
        return None; // too short to answer, or itself an answer
    }
    let opcode = msg[2] & 0x78;
    let rcode = if opcode == 0 { RCODE_FORMERR } else { RCODE_NOTIMP };
    let mut out = vec![0; HEADER];
    out[..2].copy_from_slice(&msg[..2]);
    out[2] = 0x80 | opcode | (msg[2] & 0x01); // response, recursion desired as asked
    out[3] = rcode;
    Some(out)
}

/// Builds the reply to `query`, which was parsed from `msg`.
pub fn build_response(msg: &[u8], query: &Query, answer: &Answer, ttl: u32) -> Vec<u8> {
    let (rcode, addrs): (u16, Vec<IpAddr>) = match answer {
        Answer::NxDomain => (RCODE_NXDOMAIN, Vec::new()),
        Answer::Addrs(addrs) => (
            0,
            addrs
                .iter()
                .copied()
                .filter(|_| query.qclass == CLASS_IN)
                .filter(|a| match a {
                    IpAddr::V4(_) => query.qtype == TYPE_A,
                    IpAddr::V6(_) => query.qtype == TYPE_AAAA,
                })
                .collect(),
        ),
    };
    let mut flags = 0x8000 | 0x0400 | 0x0080 | rcode; // response, authoritative, recursion available
    if query.recursion_desired {
        flags |= 0x0100;
    }
    let mut out = Vec::with_capacity(query.question_end + addrs.len() * 28);
    out.extend_from_slice(&query.id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(addrs.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]); // no authority or additional records
    out.extend_from_slice(&msg[HEADER..query.question_end]);
    for addr in addrs {
        out.extend_from_slice(&[0xc0, 0x0c]); // pointer to the question name
        let (rtype, data): (u16, Vec<u8>) = match addr {
            IpAddr::V4(a) => (TYPE_A, a.octets().to_vec()),
            IpAddr::V6(a) => (TYPE_AAAA, a.octets().to_vec()),
        };
        out.extend_from_slice(&rtype.to_be_bytes());
        out.extend_from_slice(&CLASS_IN.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(&data);
    }
    out
}

/// Builds a query. Used by tests and by hosts that want to probe the resolver.
pub fn build_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // recursion desired
    out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.split('.').filter(|l| !l.is_empty()) {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    out
}

/// Reads the rcode and the A/AAAA answers of a response made by
/// [`build_response`] (it expects one question and compressed names).
pub fn parse_answers(msg: &[u8]) -> Option<(u16, Vec<IpAddr>)> {
    if msg.len() < HEADER {
        return None;
    }
    let rcode = u16::from_be_bytes([msg[2], msg[3]]) & 0x0f;
    let ancount = usize::from(u16::from_be_bytes([msg[6], msg[7]]));
    let q = parse_question_end(msg)?;
    let mut i = q;
    let mut addrs = Vec::new();
    for _ in 0..ancount {
        i += 2; // name pointer
        let rtype = u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]);
        let rdlen = usize::from(u16::from_be_bytes([*msg.get(i + 8)?, *msg.get(i + 9)?]));
        let data = msg.get(i + 10..i + 10 + rdlen)?;
        match (rtype, rdlen) {
            (TYPE_A, 4) => addrs.push(IpAddr::from(<[u8; 4]>::try_from(data).ok()?)),
            (TYPE_AAAA, 16) => addrs.push(IpAddr::from(<[u8; 16]>::try_from(data).ok()?)),
            _ => {}
        }
        i += 10 + rdlen;
    }
    Some((rcode, addrs))
}

fn parse_question_end(msg: &[u8]) -> Option<usize> {
    let mut i = HEADER;
    loop {
        let len = usize::from(*msg.get(i)?);
        i += 1 + len;
        if len == 0 {
            return Some(i + 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_query() {
        let q = parse_query(&build_query(7, "Laptop.Work.NetBird6", TYPE_AAAA)).unwrap();
        assert_eq!(q.id, 7);
        assert_eq!(q.name, "laptop.work.netbird6");
        assert_eq!(q.qtype, TYPE_AAAA);
    }

    #[test]
    fn answers_only_matching_type() {
        let msg = build_query(9, "a.b", TYPE_AAAA);
        let q = parse_query(&msg).unwrap();
        let addrs = vec!["100.64.0.1".parse().unwrap(), "fd00::1".parse().unwrap()];
        let resp = build_response(&msg, &q, &Answer::Addrs(addrs), 60);
        assert_eq!(parse_answers(&resp), Some((0, vec!["fd00::1".parse().unwrap()])));
    }

    #[test]
    fn nxdomain_and_nodata() {
        let msg = build_query(1, "x.y", TYPE_A);
        let q = parse_query(&msg).unwrap();
        assert_eq!(parse_answers(&build_response(&msg, &q, &Answer::NxDomain, 60)), Some((3, vec![])));
        assert_eq!(parse_answers(&build_response(&msg, &q, &Answer::Addrs(vec![]), 60)), Some((0, vec![])));
    }

    #[test]
    fn rejects_responses_and_garbage() {
        let mut msg = build_query(1, "x", TYPE_A);
        msg[2] |= 0x80;
        assert!(parse_query(&msg).is_none());
        assert!(parse_query(&[0; 5]).is_none());
        assert!(refuse(&msg).is_none());
        assert!(refuse(&[0; 5]).is_none());
        assert!(parse_answers(&[0; 5]).is_none());
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let mut two = build_query(0x1234, "a.b", TYPE_A);
        two[5] = 2;
        assert!(parse_query(&two).is_none());
        let r = refuse(&two).unwrap();
        assert_eq!((r.len(), &r[..2], r[2] & 0x80, r[3]), (HEADER, &[0x12, 0x34][..], 0x80, RCODE_FORMERR));
        let mut notify = build_query(1, "a.b", TYPE_A);
        notify[2] = 4 << 3;
        assert_eq!(refuse(&notify).unwrap()[3], RCODE_NOTIMP);
    }
}
