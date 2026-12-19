//! The pH and EC monitor daemon. The binary is a thin shell over these
//! modules so each one tests on its own.
pub mod addresses;
pub mod advice;
pub mod api;
pub mod boost;
pub mod config;
pub mod daemon;
pub mod display;
pub mod events;
pub mod history;
pub mod notify;
pub mod probes;
pub mod publish;
pub mod reading;
pub mod sampler;
pub mod settings;
pub mod update;
pub mod version;
pub mod water;
