//! The rppal-backed I²C bus. Only compiled with the `hardware` feature;
//! opening it fails at runtime off a Raspberry Pi.

use std::sync::{Arc, Mutex};

use rppal::i2c::I2c;

use crate::bus::{BusError, I2cBus};

/// The Pi's header bus: `/dev/i2c-1`, on GPIO 2 (SDA) and 3 (SCL).
pub const PI_BUS: u8 = 1;

fn bus_err<E: std::fmt::Display>(e: E) -> BusError {
    BusError(e.to_string())
}

/// One `/dev/i2c-N` handle; clones share it.
#[derive(Clone)]
pub struct RppalI2c(Arc<Mutex<I2c>>);

impl RppalI2c {
    pub fn open(bus: u8) -> Result<Self, BusError> {
        let i2c = I2c::with_bus(bus).map_err(bus_err)?;
        Ok(Self(Arc::new(Mutex::new(i2c))))
    }
}

impl I2cBus for RppalI2c {
    fn write(&mut self, addr: u16, bytes: &[u8]) -> Result<(), BusError> {
        let mut i2c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        i2c.set_slave_address(addr).map_err(bus_err)?;
        i2c.write(bytes).map_err(bus_err).map(|_| ())
    }
    fn read(&mut self, addr: u16, buf: &mut [u8]) -> Result<(), BusError> {
        let mut i2c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        i2c.set_slave_address(addr).map_err(bus_err)?;
        i2c.read(buf).map_err(bus_err).map(|_| ())
    }
}
