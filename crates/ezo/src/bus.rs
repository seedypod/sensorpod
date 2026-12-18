//! The thin seam between the protocol and the silicon. The protocol is
//! generic over these traits so its framing and timing run on a laptop
//! against [`crate::fake::FakeBus`]; `crate::hw` implements the bus with rppal.

use std::time::Duration;

/// The bus couldn't complete a transfer: no ACK, no adapter, a wiring fault.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BusError(pub String);

/// 7-bit-addressed I²C master. Every call names the slave address so one bus
/// object serves every circuit on it.
pub trait I2cBus: Send {
    fn write(&mut self, addr: u16, bytes: &[u8]) -> Result<(), BusError>;
    fn read(&mut self, addr: u16, buf: &mut [u8]) -> Result<(), BusError>;
}

impl<T: I2cBus + ?Sized> I2cBus for &mut T {
    fn write(&mut self, addr: u16, bytes: &[u8]) -> Result<(), BusError> {
        (**self).write(addr, bytes)
    }
    fn read(&mut self, addr: u16, buf: &mut [u8]) -> Result<(), BusError> {
        (**self).read(addr, buf)
    }
}

/// Blocking sleep; tests substitute one that doesn't.
pub trait Delay: Send {
    fn sleep(&mut self, d: Duration);
}

impl<T: Delay + ?Sized> Delay for &mut T {
    fn sleep(&mut self, d: Duration) {
        (**self).sleep(d)
    }
}

/// `std::thread::sleep`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdDelay;
impl Delay for StdDelay {
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}
