//! 时间的文本格式。很多表把时间存成文本（Go 的 RFC3339Nano），新写入的值保持同样格式，回滚后旧程序照样能读。

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};

/// 与 Go `time.RFC3339Nano` 相同：UTC，小数秒去掉末尾的 0。
pub fn format(t: DateTime<Utc>) -> String {
    let s = t.to_rfc3339_opts(SecondsFormat::Nanos, true);
    match s.split_once('.') {
        Some((head, frac)) => {
            let digits = frac.trim_end_matches('Z').trim_end_matches('0');
            if digits.is_empty() { format!("{head}Z") } else { format!("{head}.{digits}Z") }
        }
        None => s,
    }
}

/// 精确到秒，与 Go `time.RFC3339` 相同（会话等表用这种）。
pub fn format_secs(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn now() -> String {
    format(Utc::now())
}

/// 读文本时间：RFC3339（任意小数位），或只有日期（当天 0 点 UTC）。
pub fn parse(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        // Postgres 的文本格式，如 "2026-05-08 09:34:04.173201+00"
        .or_else(|| DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%#z").ok())
        .map(|t| t.with_timezone(&Utc))
        .or_else(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().map(|d| d.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc()))
}

/// 与 Go `t.AddDate(years, months, days)` 相同：月份溢出的日子顺延（1 月 31 日加一个月是 3 月 3 日或 2 日），
/// 不像 chrono 那样截到月底。流量重置周期按它算，新旧面板算出的时间一致。
pub fn add_date(t: DateTime<Utc>, years: i32, months: i32, days: i64) -> DateTime<Utc> {
    use chrono::{Datelike, Duration};
    let total = t.year() * 12 + t.month0() as i32 + years * 12 + months;
    let (y, m0) = (total.div_euclid(12), total.rem_euclid(12));
    let Some(first) = NaiveDate::from_ymd_opt(y, m0 as u32 + 1, 1) else {
        return t;
    };
    let date = first + Duration::days(i64::from(t.day()) - 1 + days);
    date.and_time(t.time()).and_utc()
}

/// 用量按天汇总用的日期，UTC。
pub fn day(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_text_as_go() {
        let t = parse("2026-12-15T15:35:48.040058317Z").unwrap();
        assert_eq!(format(t), "2026-12-15T15:35:48.040058317Z");
        assert_eq!(format(parse("2026-12-15T15:35:48.100Z").unwrap()), "2026-12-15T15:35:48.1Z");
        assert_eq!(format(parse("2026-12-15T15:35:48Z").unwrap()), "2026-12-15T15:35:48Z");
        assert_eq!(format(parse("2026-12-15T23:35:48+08:00").unwrap()), "2026-12-15T15:35:48Z");
        assert_eq!(format(parse("2026-07-26").unwrap()), "2026-07-26T00:00:00Z");
        assert_eq!(parse(""), None);
        assert_eq!(format(parse("2026-05-08 09:34:04.173201+00").unwrap()), "2026-05-08T09:34:04.173201Z");
        assert_eq!(day(parse("2026-12-18T23:59:59Z").unwrap()), "2026-12-18");
        let jan31 = parse("2027-01-31T08:00:00Z").unwrap();
        assert_eq!(format(add_date(jan31, 0, 1, 0)), "2027-03-03T08:00:00Z");
        assert_eq!(format(add_date(jan31, 1, 0, 0)), "2028-01-31T08:00:00Z");
        assert_eq!(format(add_date(parse("2028-02-29T00:00:00Z").unwrap(), 1, 0, 0)), "2029-03-01T00:00:00Z");
        assert_eq!(format(add_date(parse("2026-12-15T00:00:00Z").unwrap(), 0, 1, 0)), "2027-01-15T00:00:00Z");
        assert_eq!(format(add_date(parse("2026-12-15T00:00:00Z").unwrap(), 0, 0, 7)), "2026-12-22T00:00:00Z");
    }
}

/// serde 用：时间按 Go 的格式输出。`#[serde(with = "crate::time::go")]`
pub mod go {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format(*t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let s = String::deserialize(d)?;
        super::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("bad time: {s}")))
    }
}

/// 同上，可为空：`#[serde(with = "crate::time::go_opt", skip_serializing_if = "Option::is_none", default)]`
pub mod go_opt {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&super::format(*t)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        Ok(s.as_deref().and_then(super::parse))
    }
}

/// Go 的零值时间 0001-01-01T00:00:00Z（字段不能为空、库里又没有值时用）。
pub fn zero() -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(1, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc()).unwrap_or(DateTime::<Utc>::MIN_UTC)
}
