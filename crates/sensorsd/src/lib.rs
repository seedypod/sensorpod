//! The pH and EC monitor daemon. The binary is a thin shell over these
//! modules so each one tests on its own.

pub mod history;
pub mod reading;
