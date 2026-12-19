//! 记录 ID：与 Go 面板相同的雪花算法（2025-01-01 起的毫秒数、10 位机器号、12 位序号），
//! 新旧记录的 ID 混在一起也按时间有序。

use parking_lot::Mutex;

const EPOCH_MS: i64 = 1_735_689_600_000;
const MACHINE: i64 = 1;
const SEQ_BITS: u32 = 12;
const MACHINE_BITS: u32 = 10;
const SEQ_MASK: i64 = (1 << SEQ_BITS) - 1;

static STATE: Mutex<(i64, i64)> = Mutex::new((0, 0));

pub fn next() -> i64 {
    let mut s = STATE.lock();
    let (last, seq) = *s;
    let mut now = chrono::Utc::now().timestamp_millis().max(last);
    let seq = if now == last {
        let seq = (seq + 1) & SEQ_MASK;
        if seq == 0 {
            while now <= last {
                std::thread::yield_now();
                now = chrono::Utc::now().timestamp_millis();
            }
        }
        seq
    } else {
        0
    };
    *s = (now, seq);
    ((now - EPOCH_MS) << (MACHINE_BITS + SEQ_BITS)) | (MACHINE << SEQ_BITS) | seq
}

pub fn next_string() -> String {
    next().to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn increasing_and_shaped_like_go_ids() {
        let a = super::next();
        let b = super::next();
        assert!(b > a);
        // 线上 2026 年的 ID 是 18 位数
        assert_eq!(a.to_string().len(), 18);
        assert_eq!((a >> 12) & 0x3ff, 1);
    }
}
