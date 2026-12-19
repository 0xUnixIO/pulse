//! 备份包的 zip 格式（每张表一个 CSV），与 Go 面板 `archive/zip` 写出的相同，新旧面板的备份可以互相还原。
//! 只实现用得到的部分：deflate/stored，不支持 zip64 和加密。

use std::io::{self, Read, Write};

use chrono::{DateTime, Datelike, Timelike, Utc};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Crc, CrcReader};

const LOCAL_SIG: u32 = 0x0403_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const END_SIG: u32 = 0x0605_4b50;
/// 文件名是 UTF-8。
const FLAG_UTF8: u16 = 0x0800;
const DEFLATE: u16 = 8;
const STORED: u16 = 0;

/// 写一个 zip 包，整个放在内存里。
pub struct Writer {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
    time: u16,
    date: u16,
}

/// 一个正在写的条目：数据边写边压缩。
pub struct Entry {
    name: String,
    enc: DeflateEncoder<Vec<u8>>,
    crc: Crc,
    size: u64,
}

impl Entry {
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.crc.update(data);
        self.size += data.len() as u64;
        self.enc.write_all(data)
    }
}

fn too_big() -> io::Error {
    io::Error::other("备份超过 4 GiB，zip 格式放不下")
}

impl Writer {
    pub fn new(now: DateTime<Utc>) -> Self {
        // DOS 时间：秒精度 2，年份从 1980 起。
        let time = ((now.hour() << 11) | (now.minute() << 5) | (now.second() / 2)) as u16;
        let date = (((now.year().clamp(1980, 2107) - 1980) as u32) << 9) | (now.month() << 5) | now.day();
        Self { out: Vec::new(), central: Vec::new(), count: 0, time, date: date as u16 }
    }

    pub fn entry(name: &str) -> Entry {
        Entry { name: name.to_string(), enc: DeflateEncoder::new(Vec::new(), Compression::default()), crc: Crc::new(), size: 0 }
    }

    pub fn add(&mut self, e: Entry) -> io::Result<()> {
        let data = e.enc.finish()?;
        let (csize, size) = (u32::try_from(data.len()).map_err(|_| too_big())?, u32::try_from(e.size).map_err(|_| too_big())?);
        let offset = u32::try_from(self.out.len()).map_err(|_| too_big())?;
        let name = e.name.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| io::Error::other("文件名太长"))?;
        self.count = self.count.checked_add(1).ok_or_else(|| io::Error::other("条目太多"))?;

        let common = |b: &mut Vec<u8>| {
            put16(b, 20); // 解压需要的版本
            put16(b, FLAG_UTF8);
            put16(b, DEFLATE);
            put16(b, self.time);
            put16(b, self.date);
            put32(b, e.crc.sum());
            put32(b, csize);
            put32(b, size);
            put16(b, name_len);
            put16(b, 0); // 扩展字段长度
        };
        put32(&mut self.out, LOCAL_SIG);
        common(&mut self.out);
        self.out.extend_from_slice(name);
        self.out.extend_from_slice(&data);

        put32(&mut self.central, CENTRAL_SIG);
        put16(&mut self.central, 20); // 创建者版本
        common(&mut self.central);
        put16(&mut self.central, 0); // 注释长度
        put16(&mut self.central, 0); // 起始磁盘
        put16(&mut self.central, 0); // 内部属性
        put32(&mut self.central, 0); // 外部属性
        put32(&mut self.central, offset);
        self.central.extend_from_slice(name);
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<Vec<u8>> {
        let offset = u32::try_from(self.out.len()).map_err(|_| too_big())?;
        let size = u32::try_from(self.central.len()).map_err(|_| too_big())?;
        self.out.append(&mut self.central);
        put32(&mut self.out, END_SIG);
        put16(&mut self.out, 0);
        put16(&mut self.out, 0);
        put16(&mut self.out, self.count);
        put16(&mut self.out, self.count);
        put32(&mut self.out, size);
        put32(&mut self.out, offset);
        put16(&mut self.out, 0);
        Ok(self.out)
    }
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn get16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn get32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// 读 zip 包（按中央目录，兼容带数据描述符的条目）。
pub struct Archive<'a> {
    data: &'a [u8],
    entries: Vec<EntryInfo>,
}

#[derive(Clone, Debug)]
pub struct EntryInfo {
    pub name: String,
    method: u16,
    crc: u32,
    compressed: usize,
    size: u64,
    local_offset: usize,
}

fn bad() -> String {
    "备份文件不是有效的 zip".into()
}

impl<'a> Archive<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, String> {
        // 结尾记录在最后 22 + 65535（注释）字节内，从后往前找。
        let min = data.len().saturating_sub(22 + 0xffff);
        let end = (min..=data.len().saturating_sub(22)).rev().find(|&i| get32(data, i) == Some(END_SIG)).ok_or_else(bad)?;
        let count = get16(data, end + 10).ok_or_else(bad)?;
        let cd_size = get32(data, end + 12).ok_or_else(bad)?;
        let cd_offset = get32(data, end + 16).ok_or_else(bad)?;
        if count == 0xffff || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err("不支持 zip64 格式的备份".into());
        }
        let mut at = cd_offset as usize;
        let mut entries = Vec::with_capacity(count.into());
        for _ in 0..count {
            if get32(data, at) != Some(CENTRAL_SIG) {
                return Err(bad());
            }
            let flags = get16(data, at + 8).ok_or_else(bad)?;
            let method = get16(data, at + 10).ok_or_else(bad)?;
            let crc = get32(data, at + 16).ok_or_else(bad)?;
            let compressed = get32(data, at + 20).ok_or_else(bad)? as usize;
            let size = get32(data, at + 24).ok_or_else(bad)?.into();
            let name_len = usize::from(get16(data, at + 28).ok_or_else(bad)?);
            let extra_len = usize::from(get16(data, at + 30).ok_or_else(bad)?);
            let comment_len = usize::from(get16(data, at + 32).ok_or_else(bad)?);
            let local_offset = get32(data, at + 42).ok_or_else(bad)? as usize;
            let name = data.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
            if flags & 1 != 0 {
                return Err("不支持加密的 zip".into());
            }
            if method != DEFLATE && method != STORED {
                return Err(format!("不支持的压缩方式 {method}"));
            }
            entries.push(EntryInfo { name: String::from_utf8_lossy(name).into_owned(), method, crc, compressed, size, local_offset });
            at += 46 + name_len + extra_len + comment_len;
        }
        Ok(Self { data, entries })
    }

    pub fn entries(&self) -> &[EntryInfo] {
        &self.entries
    }

    /// 打开一个条目，读出的是解压后的数据。读完后用 [`EntryReader::verify`] 校验。
    pub fn open(&self, e: &EntryInfo) -> Result<EntryReader<'a>, String> {
        let at = e.local_offset;
        if get32(self.data, at) != Some(LOCAL_SIG) {
            return Err(bad());
        }
        // 本地头里的文件名、扩展字段长度可能与中央目录不同，以本地头为准。
        let name_len = usize::from(get16(self.data, at + 26).ok_or_else(bad)?);
        let extra_len = usize::from(get16(self.data, at + 28).ok_or_else(bad)?);
        let start = at + 30 + name_len + extra_len;
        let raw = self.data.get(start..start + e.compressed).ok_or_else(bad)?;
        let inner: Box<dyn Read + Send + 'a> = if e.method == DEFLATE { Box::new(DeflateDecoder::new(raw)) } else { Box::new(raw) };
        Ok(EntryReader { inner: CrcReader::new(inner), crc: e.crc, size: e.size })
    }
}

pub struct EntryReader<'a> {
    inner: CrcReader<Box<dyn Read + Send + 'a>>,
    crc: u32,
    size: u64,
}

impl Read for EntryReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl EntryReader<'_> {
    /// 读到结尾后检查长度和 CRC，防止还原损坏的数据。
    pub fn verify(&self) -> Result<(), String> {
        let c = self.inner.crc();
        if u64::from(c.amount()) != self.size || c.sum() != self.crc {
            return Err("备份文件已损坏（校验不符）".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(a: &Archive, e: &EntryInfo) -> Vec<u8> {
        let mut r = a.open(e).unwrap();
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        r.verify().unwrap();
        out
    }

    #[test]
    fn roundtrip() {
        let mut w = Writer::new(Utc::now());
        let mut a = Writer::entry("users.csv");
        a.write(b"id,username\n").unwrap();
        a.write(b"1,alice\n").unwrap();
        w.add(a).unwrap();
        w.add(Writer::entry("empty.csv")).unwrap();
        let bytes = w.finish().unwrap();

        let ar = Archive::parse(&bytes).unwrap();
        let names: Vec<_> = ar.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["users.csv", "empty.csv"]);
        assert_eq!(read_all(&ar, &ar.entries()[0]), b"id,username\n1,alice\n");
        assert_eq!(read_all(&ar, &ar.entries()[1]), b"");
    }

    /// Go `archive/zip`（`zw.Create`，带数据描述符）写出的包，即旧面板的备份格式。
    #[test]
    fn reads_go_archive() {
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, GO_ZIP).unwrap();
        let ar = Archive::parse(&bytes).unwrap();
        let names: Vec<_> = ar.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["settings.csv", "users.csv"]);
        assert_eq!(read_all(&ar, &ar.entries()[0]), b"key,value\nsite_name,\"a,b\"\n");
        assert_eq!(read_all(&ar, &ar.entries()[1]), b"id,username\nu1,alice\n");
    }

    #[test]
    fn corrupt_data_is_rejected() {
        let mut w = Writer::new(Utc::now());
        let mut e = Writer::entry("t.csv");
        e.write(&[b'x'; 1000]).unwrap();
        w.add(e).unwrap();
        let mut bytes = w.finish().unwrap();
        assert!(Archive::parse(&bytes[..bytes.len() - 1]).is_err());
        assert!(Archive::parse(b"not a zip").is_err());
        // 改坏压缩数据里的一个字节：要么解压出错，要么校验不符
        bytes[40] ^= 0xff;
        let ar = Archive::parse(&bytes).unwrap();
        let mut r = ar.open(&ar.entries()[0]).unwrap();
        let mut out = Vec::new();
        assert!(r.read_to_end(&mut out).is_err() || r.verify().is_err());
    }

    const GO_ZIP: &str = "UEsDBBQACAAIAAAAAAAAAAAAAAAAAAAAAAAMAAAAc2V0dGluZ3MuY3N2ABoA5f9rZXksdmFsdWUKc2l0ZV9uYW1lLCJhLGIiCgMAUEsHCB9h52shAAAAGgAAAFBLAwQUAAgACAAAAAAAAAAAAAAAAAAAAAAACQAAAHVzZXJzLmNzdgAVAOr/aWQsdXNlcm5hbWUKdTEsYWxpY2UKAwBQSwcIgGRkTBwAAAAVAAAAUEsBAhQAFAAIAAgAAAAAAB9h52shAAAAGgAAAAwAAAAAAAAAAAAAAAAAAAAAAHNldHRpbmdzLmNzdlBLAQIUABQACAAIAAAAAACAZGRMHAAAABUAAAAJAAAAAAAAAAAAAAAAAFsAAAB1c2Vycy5jc3ZQSwUGAAAAAAIAAgBxAAAArgAAAAAA";
}
