//! pulse 面板：管理后台和用户自助页的接口、订阅、计费，以及与节点的长连接。
//!
//! 表结构和前端接口（路径、JSON 字段）最早沿用自 Go 版面板，2026-12-18 起只有这一版。

pub mod accounting;
pub mod acme;
pub mod backup;
pub mod ca;
pub mod cloudflare;
pub mod config;
pub mod db;
pub mod domain;
pub mod error;
pub mod geoip;
pub mod http;
pub mod hub;
pub mod ids;
pub mod jobs;
pub mod metrics;
pub mod model;
pub mod nodecfg;
pub mod payment;
pub mod plan;
pub mod server;
pub mod state;
pub mod subscription;
pub mod time;
