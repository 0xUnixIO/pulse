//! PROXY protocol v2：中转把客户端真实地址传给落地。
//!
//! 头部没有认证，接收方必须先确认对端是自己的中转节点。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
/// 地址之后允许带 TLV，这里给一个足够用的上限。
const MAX_PAYLOAD: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Incomplete,
    /// 不是 PROXY 头，按普通连接处理。
    Absent,
    Malformed,
    /// `source` 为 `None` 表示对端自己发起的探活（LOCAL）。
    Header {
        source: Option<SocketAddr>,
        len: usize,
    },
}

pub fn encode(source: SocketAddr, dest: SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 36);
    out.extend(SIGNATURE);
    out.push(0x21);
    match (source.ip().to_canonical(), dest.ip().to_canonical()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            out.extend([0x11, 0, 12]);
            out.extend(s.octets());
            out.extend(d.octets());
        }
        (s, d) => {
            out.extend([0x21, 0, 36]);
            out.extend(to_v6(s).octets());
            out.extend(to_v6(d).octets());
        }
    }
    out.extend(source.port().to_be_bytes());
    out.extend(dest.port().to_be_bytes());
    out
}

pub fn parse(buf: &[u8]) -> Parsed {
    let n = buf.len().min(SIGNATURE.len());
    if buf[..n] != SIGNATURE[..n] {
        return Parsed::Absent;
    }
    if buf.len() < 16 {
        return Parsed::Incomplete;
    }
    let payload = u16::from_be_bytes([buf[14], buf[15]]) as usize;
    if buf[12] >> 4 != 2 || payload > MAX_PAYLOAD {
        return Parsed::Malformed;
    }
    let len = 16 + payload;
    if buf.len() < len {
        return Parsed::Incomplete;
    }
    let b = &buf[16..len];
    let source = match (buf[12] & 0x0f, buf[13] >> 4) {
        (0, _) => None,
        (1, 1) if b.len() >= 12 => {
            let ip = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
            Some(SocketAddr::new(ip.into(), u16::from_be_bytes([b[8], b[9]])))
        }
        (1, 2) if b.len() >= 36 => {
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&b[..16]);
            let ip = IpAddr::from(Ipv6Addr::from(ip)).to_canonical();
            Some(SocketAddr::new(ip, u16::from_be_bytes([b[32], b[33]])))
        }
        _ => return Parsed::Malformed,
    };
    Parsed::Header { source, len }
}

fn to_v6(ip: IpAddr) -> Ipv6Addr {
    match ip {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_v4_v6_and_mixed() {
        for (s, d) in [("1.2.3.4:5555", "9.9.9.9:443"), ("[2001:db8::1]:5555", "[2001:db8::2]:443"), ("1.2.3.4:5555", "[2001:db8::2]:443")] {
            let s: SocketAddr = s.parse().unwrap();
            let mut b = encode(s, d.parse().unwrap());
            let len = b.len();
            for n in 0..len {
                assert_eq!(parse(&b[..n]), Parsed::Incomplete);
            }
            b.extend(b"\x16\x03\x01rest");
            assert_eq!(parse(&b), Parsed::Header { source: Some(s), len });
        }
    }

    #[test]
    fn tls_bytes_are_not_a_header() {
        assert_eq!(parse(b"\x16\x03\x01\x02\x00"), Parsed::Absent);
    }

    #[test]
    fn oversized_or_wrong_version_is_malformed() {
        let mut b = encode("1.2.3.4:1".parse().unwrap(), "1.2.3.4:2".parse().unwrap());
        b[12] = 0x11;
        assert_eq!(parse(&b), Parsed::Malformed);
        b[12] = 0x21;
        b[14] = 0xff;
        assert_eq!(parse(&b), Parsed::Malformed);
    }
}
