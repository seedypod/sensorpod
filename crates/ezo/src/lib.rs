//! Atlas Scientific EZO circuits (pH, EC, RTD) in I²C mode.
//!
//! The protocol is generic over [`I2cBus`] and [`Delay`], so everything but
//! the bus itself runs and tests on any machine: [`fake::FakeBus`] simulates
//! the circuits, and `hw::RppalI2c` (feature `hardware`) is the Pi's bus.

pub mod bus;
pub mod fake;
#[cfg(feature = "hardware")]
pub mod hw;
mod protocol;

pub use bus::{BusError, Delay, I2cBus, StdDelay};
pub use protocol::{
    calibration_args, check_export, parse_cell_constant, parse_export_info, parse_response, parse_slope,
    parse_value, CalPoint, Ezo, EzoError, EzoKind, Slope, EXPORT_STRING_LEN, MAX_EXPORT_STRINGS, READ_WAIT,
    REBOOT_WAIT, RESPONSE_LEN, SHORT_WAIT,
};
