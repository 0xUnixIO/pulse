//! 访问记录：固定容量的环形缓冲，读取方按序号续读。写满时覆盖最旧的，不会拖慢转发。

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use pulse_api::report::{AccessBatch, AccessRecord, Network, Outcome};

use crate::users::Account;

pub(crate) struct AccessLog {
    ring: Mutex<Ring>,
    cap: usize,
}

struct Ring {
    records: VecDeque<AccessRecord>,
    next_seq: u64,
    /// 读取方已经读到的位置，之前的记录被覆盖不算丢失。
    read_upto: u64,
    dropped: u64,
}

impl AccessLog {
    pub fn new(cap: usize) -> Self {
        Self { ring: Mutex::new(Ring { records: VecDeque::with_capacity(cap.min(4096)), next_seq: 1, read_upto: 1, dropped: 0 }), cap }
    }

    pub fn record(&self, account: &Account, network: Network, source: SocketAddr, destination: String, remote: Option<IpAddr>, outcome: Outcome) {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let mut r = self.ring.lock();
        let seq = r.next_seq;
        r.next_seq += 1;
        if r.records.len() >= self.cap
            && let Some(old) = r.records.pop_front()
            && old.seq >= r.read_upto
        {
            r.dropped += 1;
        }
        r.records.push_back(AccessRecord {
            seq,
            time,
            inbound: account.inbound.to_string(),
            user: account.user.name.to_string(),
            network,
            source,
            destination,
            remote,
            outcome,
        });
    }

    /// 读序号不小于 `from` 的记录，最多 `max` 条。
    pub fn read(&self, from: u64, max: usize) -> AccessBatch {
        let mut r = self.ring.lock();
        let first = r.records.front().map_or(r.next_seq, |x| x.seq);
        let start = from.max(first);
        let skip = (start - first) as usize;
        let records: Vec<AccessRecord> = r.records.iter().skip(skip).take(max).cloned().collect();
        let next = records.last().map_or(start, |x| x.seq + 1);
        r.read_upto = r.read_upto.max(next);
        AccessBatch { records, next, missed: first.saturating_sub(from) }
    }

    pub fn dropped(&self) -> u64 {
        self.ring.lock().dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::UserState;
    use std::sync::Arc;

    #[test]
    fn wraps_and_reports_gaps() {
        let log = AccessLog::new(3);
        let a = Account::new(UserState::new("u", &Default::default()), "in".into(), Arc::default(), 1.0, Default::default());
        let src: SocketAddr = "1.2.3.4:5".parse().unwrap();
        for i in 0..2 {
            log.record(&a, Network::Tcp, src, format!("d{i}:80"), None, Outcome::Ok);
        }
        let b = log.read(0, 10);
        assert_eq!((b.records.len(), b.next, b.missed), (2, 3, 1));
        for i in 2..7 {
            log.record(&a, Network::Udp, src, format!("d{i}:80"), None, Outcome::Blocked);
        }
        // 3..=4 没被读就被覆盖了
        assert_eq!(log.dropped(), 2);
        let b = log.read(b.next, 2);
        assert_eq!(b.records.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![5, 6]);
        assert_eq!(b.missed, 2);
        let b = log.read(b.next, 10);
        assert_eq!((b.records.len(), b.next), (1, 8));
        assert_eq!(log.read(8, 10).records.len(), 0);
    }
}
