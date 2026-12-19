//! 从 TLS ClientHello 里取出 SNI，不终止 TLS。

/// ClientHello 的总长上限。后量子密钥交换会让它超过 1.5 KB，但远到不了这个数。
pub const MAX_CLIENT_HELLO: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Peek {
    /// 数据还不够，继续读。
    Incomplete,
    Found(String),
    NoSni,
    NotTls,
}

/// 解析目前已读到的字节。ClientHello 允许被拆进多个 TLS record。
pub fn peek(buf: &[u8]) -> Peek {
    let mut hello = Vec::new();
    let mut rest = buf;
    loop {
        if rest.first().is_some_and(|t| *t != 0x16) || rest.get(1).is_some_and(|v| *v != 0x03) {
            return Peek::NotTls;
        }
        if rest.len() < 5 {
            return Peek::Incomplete;
        }
        let len = u16::from_be_bytes([rest[3], rest[4]]) as usize;
        if len == 0 || hello.len() + len > MAX_CLIENT_HELLO {
            return Peek::NotTls;
        }
        let body = &rest[5..];
        let take = len.min(body.len());
        hello.extend_from_slice(&body[..take]);
        if hello.first().is_some_and(|t| *t != 0x01) {
            return Peek::NotTls;
        }
        if hello.len() >= 4 {
            let want = u32::from_be_bytes([0, hello[1], hello[2], hello[3]]) as usize;
            if want > MAX_CLIENT_HELLO {
                return Peek::NotTls;
            }
            if hello.len() >= 4 + want {
                return match parse(&hello[4..4 + want]) {
                    Some(Some(name)) => Peek::Found(name),
                    Some(None) => Peek::NoSni,
                    None => Peek::NotTls,
                };
            }
        }
        if take < len {
            return Peek::Incomplete;
        }
        rest = &body[len..];
    }
}

/// 外层 `None` 表示格式错误，内层 `None` 表示没有 SNI。
fn parse(body: &[u8]) -> Option<Option<String>> {
    let mut r = Reader(body);
    r.take(2 + 32)?;
    let n = r.u8()? as usize;
    r.take(n)?;
    let n = r.u16()? as usize;
    r.take(n)?;
    let n = r.u8()? as usize;
    r.take(n)?;
    if r.0.is_empty() {
        return Some(None);
    }
    let n = r.u16()? as usize;
    let mut exts = Reader(r.take(n)?);
    while !exts.0.is_empty() {
        let kind = exts.u16()?;
        let n = exts.u16()? as usize;
        let data = exts.take(n)?;
        if kind != 0 {
            continue;
        }
        let mut list = Reader(data);
        let n = list.u16()? as usize;
        let mut names = Reader(list.take(n)?);
        while !names.0.is_empty() {
            let kind = names.u8()?;
            let n = names.u16()? as usize;
            let name = names.take(n)?;
            if kind == 0 {
                let name = std::str::from_utf8(name).ok()?;
                // SNI 不区分大小写，路由表统一用小写。
                return Some(Some(name.trim_end_matches('.').to_ascii_lowercase()));
            }
        }
    }
    Some(None)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(sni: Option<&str>) -> Vec<u8> {
        let mut ext = vec![0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04];
        if let Some(s) = sni {
            let n = s.len() as u16;
            ext.extend([0, 0]);
            ext.extend((n + 5).to_be_bytes());
            ext.extend((n + 3).to_be_bytes());
            ext.push(0);
            ext.extend(n.to_be_bytes());
            ext.extend(s.as_bytes());
        }
        let mut b = vec![0x03, 0x03];
        b.extend([7u8; 32]);
        b.push(0);
        b.extend([0, 2, 0x13, 0x01, 1, 0]);
        b.extend((ext.len() as u16).to_be_bytes());
        b.extend(ext);
        let mut h = vec![0x01];
        h.extend(&(b.len() as u32).to_be_bytes()[1..]);
        h.extend(b);
        h
    }

    fn records(h: &[u8], size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for c in h.chunks(size) {
            out.extend([0x16, 0x03, 0x01]);
            out.extend((c.len() as u16).to_be_bytes());
            out.extend(c);
        }
        out
    }

    #[test]
    fn finds_sni_case_insensitively() {
        let r = records(&hello(Some("CDN.Example.com")), 16000);
        assert_eq!(peek(&r), Peek::Found("cdn.example.com".into()));
    }

    #[test]
    fn works_when_split_across_records() {
        let r = records(&hello(Some("a.example.com")), 11);
        assert_eq!(peek(&r), Peek::Found("a.example.com".into()));
    }

    #[test]
    fn every_prefix_is_incomplete_not_an_error() {
        let r = records(&hello(Some("a.example.com")), 16000);
        for n in 0..r.len() {
            assert_eq!(peek(&r[..n]), Peek::Incomplete, "prefix {n}");
        }
    }

    #[test]
    fn missing_sni_and_plaintext() {
        assert_eq!(peek(&records(&hello(None), 16000)), Peek::NoSni);
        assert_eq!(peek(b"GET / HTTP/1.1\r\n"), Peek::NotTls);
        assert_eq!(peek(b"SSH-2.0"), Peek::NotTls);
    }

    #[test]
    fn corrupted_input_never_panics() {
        let good = records(&hello(Some("a.example.com")), 16000);
        for i in 0..good.len() {
            for v in [0x00, 0x7f, 0xff] {
                let mut b = good.clone();
                b[i] = v;
                let _ = peek(&b);
            }
        }
    }
}
