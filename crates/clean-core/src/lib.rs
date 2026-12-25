//! Shared cleanup kernel: fd-relative safety primitives, plan model, accounting,
//! config, reporting, notifications, bounded file readers, and macOS app metadata.

pub mod accounting;
pub mod apps;
pub mod config;
pub mod fs_util;
pub mod notify;
pub mod plan;
pub mod report;
pub mod safety;
