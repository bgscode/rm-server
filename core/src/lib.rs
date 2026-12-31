//! RM Server without a window: SQL turned into web APIs, for many stores.
#![allow(clippy::result_large_err)] // errors are rare here, and boxing them would only add noise
mod admin;
mod auth;
pub mod check;
pub mod connections;
pub mod db;
mod errors;
pub mod http;
pub mod log;
pub mod metrics;
mod params;
mod registry;
mod rows;
mod runner;
pub mod settings;
mod spool;
mod sql_text;

pub use admin::alerts;
