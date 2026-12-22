mod common;

use std::collections::HashMap;
use std::time::Duration;

use axum::Router;
use axum::extract::Query;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use common::TestApp;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};

const GOOD_KEY: &str = "AbCdEfGh_0123456789_mmk";

/// 造 MaxMind DB 用的值（只实现测试用到的类型）。
enum V {
    S(&'static str),
    U16(u16),
    U32(u32),
    U64(u64),
    F(f64),
    M(Vec<(&'static str, V)>),
    A(Vec<V>),
}

fn ctrl(out: &mut Vec<u8>, ty: u8, size: usize) {
    let (first, ext) = if ty <= 7 { (ty, None) } else { (0, Some(ty - 7)) };
    let (bits, extra) = if size < 29 { (size as u8, vec![]) } else { (29, vec![(size - 29) as u8]) };
    out.push(first << 5 | bits);
    out.extend(ext);
    out.extend(extra);
}

fn uint(out: &mut Vec<u8>, ty: u8, be: &[u8]) {
    let b: Vec<u8> = be.iter().copied().skip_while(|&x| x == 0).collect();
    ctrl(out, ty, b.len());
    out.extend(b);
}

fn enc(out: &mut Vec<u8>, v: &V) {
    match v {
        V::S(s) => {
            ctrl(out, 2, s.len());
            out.extend(s.as_bytes());
        }
        V::F(f) => {
            ctrl(out, 3, 8);
            out.extend(f.to_be_bytes());
        }
        V::U16(n) => uint(out, 5, &n.to_be_bytes()),
        V::U32(n) => uint(out, 6, &n.to_be_bytes()),
        V::U64(n) => uint(out, 9, &n.to_be_bytes()),
        V::M(kv) => {
            ctrl(out, 7, kv.len());
            for (k, v) in kv {
                enc(out, &V::S(k));
                enc(out, v);
            }
        }
        V::A(items) => {
            ctrl(out, 11, items.len());
            for i in items {
                enc(out, i);
            }
        }
    }
}

/// 最小的 IPv4 库：一个节点，左右记录都指向数据区开头，所有地址查到同一条记录。
fn mmdb(db_type: &'static str, record: V) -> Vec<u8> {
    let mut out = Vec::new();
    let ptr: u32 = 1 + 16; // node_count + 16 + 数据偏移 0
    for _ in 0..2 {
        out.extend(&ptr.to_be_bytes()[1..]);
    }
    out.extend([0u8; 16]);
    enc(&mut out, &record);
    out.extend(b"\xAB\xCD\xEFMaxMind.com");
    enc(
        &mut out,
        &V::M(vec![
            ("binary_format_major_version", V::U16(2)),
            ("binary_format_minor_version", V::U16(0)),
            ("build_epoch", V::U64(1_700_000_000)),
            ("database_type", V::S(db_type)),
            ("description", V::M(vec![("en", V::S("test"))])),
            ("ip_version", V::U16(4)),
            ("languages", V::A(vec![V::S("en")])),
            ("node_count", V::U32(1)),
            ("record_size", V::U16(24)),
        ]),
    );
    out
}

fn city_db() -> Vec<u8> {
    let names = |en, zh| V::M(vec![("en", V::S(en)), ("zh-CN", V::S(zh))]);
    mmdb(
        "GeoLite2-City",
        V::M(vec![
            ("city", V::M(vec![("names", names("Tokyo", "东京"))])),
            ("country", V::M(vec![("iso_code", V::S("JP")), ("names", names("Japan", "日本"))])),
            ("location", V::M(vec![("latitude", V::F(35.6)), ("longitude", V::F(139.7)), ("time_zone", V::S("Asia/Tokyo"))])),
            ("subdivisions", V::A(vec![V::M(vec![("names", V::M(vec![("en", V::S("Tokyo-to"))]))])])),
        ]),
    )
}

fn asn_db() -> Vec<u8> {
    mmdb("GeoLite2-ASN", V::M(vec![("autonomous_system_number", V::U32(2497)), ("autonomous_system_organization", V::S("IIJ"))]))
}

fn targz(path: &str, data: &[u8]) -> Vec<u8> {
    let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut h = tar::Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    b.append_data(&mut h, path, data).unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

/// 假的 MaxMind 下载服务。
async fn fake_maxmind(Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("license_key").map(String::as_str) != Some(GOOD_KEY) || q.get("suffix").map(String::as_str) != Some("tar.gz") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match q.get("edition_id").map(String::as_str) {
        Some("GeoLite2-City") => targz("GeoLite2-City_20261218/GeoLite2-City.mmdb", &city_db()).into_response(),
        Some("GeoLite2-ASN") => targz("GeoLite2-ASN_20261218/GeoLite2-ASN.mmdb", &asn_db()).into_response(),
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn app_with_fake() -> TestApp {
    let app = TestApp::new().await.admin().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, Router::new().route("/app/geoip_download", get(fake_maxmind))).await.unwrap() });
    app.state.geoip.set_download_base(&format!("http://{addr}/app/geoip_download"));
    app
}

async fn wait_download(app: &TestApp) -> Value {
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if !app.state.geoip.downloading() {
            break;
        }
    }
    app.get("/v1/settings/maxmind").await.1
}

#[tokio::test]
async fn geoip_requires_admin() {
    let app = TestApp::new().await;
    for (m, p) in [
        (Method::GET, "/v1/settings/maxmind"),
        (Method::PUT, "/v1/settings/maxmind"),
        (Method::POST, "/v1/system/geoip/download"),
        (Method::GET, "/v1/system/geoip/lookup?host=1.1.1.1"),
        (Method::GET, "/v1/nodes/geoip"),
    ] {
        assert_eq!(app.call(m.clone(), p, Some(json!({}))).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
    }
}

#[tokio::test]
async fn license_key_is_masked() {
    let app = TestApp::new().await.admin().await;
    assert_eq!(app.get("/v1/settings/maxmind").await.1, json!({"has_key": false, "key": "", "db_ready": false}));
    assert_eq!(app.call(Method::PUT, "/v1/settings/maxmind", Some(json!({"key": GOOD_KEY}))).await.1, json!({"ok": true}));
    let v = app.get("/v1/settings/maxmind").await.1;
    assert_eq!((v["has_key"].as_bool(), v["key"].as_str()), (Some(true), Some("AbCd***************_mmk")));

    // 打码值原样提交不改；空值清除
    app.call(Method::PUT, "/v1/settings/maxmind", Some(json!({"key": v["key"].clone()}))).await;
    let stored = pulse_panel::model::settings::get_or_empty(&app.db.pool, "maxmind_license_key").await.unwrap();
    assert_eq!(stored, GOOD_KEY);
    app.call(Method::PUT, "/v1/settings/maxmind", Some(json!({"key": ""}))).await;
    assert_eq!(app.get("/v1/settings/maxmind").await.1["has_key"], false);
    let (s, _) = app.raw(Method::PUT, "/v1/settings/maxmind", Some(b"{".to_vec()), "application/json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn not_ready_and_missing_key() {
    let app = TestApp::new().await.admin().await;
    let (s, v) = app.call(Method::POST, "/v1/system/geoip/download", None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("未配置 MaxMind License Key")));
    for p in ["/v1/system/geoip/lookup?host=1.1.1.1", "/v1/nodes/geoip"] {
        let (s, v) = app.get(p).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("GeoIP 数据库未就绪，请先下载")), "{p}");
    }
}

#[tokio::test]
async fn download_lookup_and_nodes() {
    let app = app_with_fake().await;
    app.call(Method::PUT, "/v1/settings/maxmind", Some(json!({"key": GOOD_KEY}))).await;
    let (s, v) = app.call(Method::POST, "/v1/system/geoip/download", None).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)));
    assert_eq!(wait_download(&app).await["db_ready"], true);
    // 下载时间在 downloading() 变回假之后才写入，稍等一下
    let mut last = String::new();
    for _ in 0..100 {
        last = pulse_panel::model::settings::get_or_empty(&app.db.pool, "maxmind_last_download").await.unwrap();
        if !last.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(pulse_panel::time::parse(&last).is_some(), "{last}");

    let (s, v) = app.get("/v1/system/geoip/lookup?host=1.2.3.4").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v,
        json!({"ip": "1.2.3.4", "country_code": "JP", "country_name": "日本", "region": "Tokyo-to", "city": "东京",
               "asn": 2497, "asn_org": "IIJ", "lat": 35.6, "lon": 139.7, "timezone": "Asia/Tokyo"})
    );
    let (s, v) = app.get("/v1/system/geoip/lookup?host=%20").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("host 参数不能为空")));
    // 本机 DNS 可能是 fake-ip（什么名字都能解析），用解析器本身就拒绝的名字
    let (s, v) = app.get("/v1/system/geoip/lookup?host=bad%20host").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(v["error"].as_str().unwrap().starts_with("DNS 解析"), "{v}");

    sqlx::raw_sql("INSERT INTO nodes (id, name, address) VALUES ('n1', 'a', '1.2.3.4'), ('n2', 'b', '5.6.7.8'), ('n3', 'c', '')")
        .execute(&app.db.pool)
        .await
        .unwrap();
    let (s, v) = app.get("/v1/nodes/geoip").await;
    assert_eq!(s, StatusCode::OK);
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 3);
    assert_eq!((r[0]["node_id"].as_str(), r[0]["info"]["ip"].as_str(), r[0].get("error")), (Some("n1"), Some("1.2.3.4"), None));
    assert_eq!((r[1]["node_id"].as_str(), r[1]["info"]["country_code"].as_str()), (Some("n2"), Some("JP")));
    assert_eq!(r[1]["info"]["ip"], "5.6.7.8");
    assert_eq!((r[2]["node_id"].as_str(), r[2].get("info"), r[2]["error"].as_str()), (Some("n3"), None, Some("无法解析地址")));

    // 下次启动直接从目录加载；目录里只有两个库文件，没有残留的临时文件
    let dir = app.state.config.data_dir.join("geoip");
    let fresh = pulse_panel::geoip::GeoIp::new(dir.clone());
    assert!(fresh.ready());
    assert_eq!(fresh.lookup("9.9.9.9".parse().unwrap()).unwrap().asn, 2497);
    let mut files: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    files.sort();
    assert_eq!(files, ["GeoLite2-ASN.mmdb", "GeoLite2-City.mmdb"]);
}

#[tokio::test]
async fn failed_download_keeps_state_and_hides_key() {
    let app = app_with_fake().await;
    let err = app.state.geoip.download("wrong-key-123").await.unwrap_err();
    assert!(err.contains("401") && !err.contains("wrong-key-123"), "{err}");
    assert!(!app.state.geoip.ready());
    let dir = app.state.config.data_dir.join("geoip");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // 已有可用的库时，失败的下载不影响它
    app.state.geoip.download(GOOD_KEY).await.unwrap();
    assert!(app.state.geoip.download("wrong-key-123").await.is_err());
    assert!(app.state.geoip.ready());
    assert_eq!(app.state.geoip.lookup("1.1.1.1".parse().unwrap()).unwrap().city, "东京");
}
