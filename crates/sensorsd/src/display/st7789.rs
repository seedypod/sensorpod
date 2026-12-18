//! Adafruit's 1.9" 320×170 IPS TFT (product 5394), an ST7789 on the Pi's
//! SPI0 with chip select CE0. Not yet run on the panel: see
//! `docs/hardware/display.md` for the wiring assumed and what to check.
//!
//! The panel's glass is 170×320 in the middle of the controller's 240×320
//! memory, hence the offset of 35 columns, and as an IPS panel it wants
//! colour inversion on. Both are as Adafruit's own drivers set them.

use anyhow::{anyhow, Context};
use mipidsi::interface::{Interface, InterfaceKind, SpiInterface};
use mipidsi::models::ST7789;
use mipidsi::options::{ColorInversion, Orientation, Rotation};
use mipidsi::{Builder, Display};
use rppal::gpio::{Gpio, OutputPin};
use rppal::hal::Delay;
use rppal::spi::{Bus, Mode, SimpleHalSpiDevice, SlaveSelect, Spi};

use super::framebuffer::Framebuffer;
use super::screens::SIZE;
use super::Panel;
use crate::config::DisplayConfig;

/// What Adafruit's Raspberry Pi examples drive this panel at.
const SPI_HZ: u32 = 24_000_000;
/// The most spidev takes in one transfer by default.
const CHUNK: usize = 4096;
const COLUMN_OFFSET: u16 = 35;

pub struct St7789 {
    display: Display<Spi4Wire, ST7789, OutputPin>,
    _backlight: OutputPin,
}

/// mipidsi's [`SpiInterface`] with a transfer buffer of its own. That one
/// borrows its buffer for as long as the display lives, and the display is
/// opened again after every failure, so a buffer leaked to satisfy the
/// borrow would be another 4 KiB gone with each attempt.
struct Spi4Wire {
    spi: SimpleHalSpiDevice,
    dc: OutputPin,
    buffer: Box<[u8]>,
}

impl Spi4Wire {
    fn borrowed(&mut self) -> SpiInterface<'_, &mut SimpleHalSpiDevice, &mut OutputPin> {
        SpiInterface::new(&mut self.spi, &mut self.dc, &mut self.buffer)
    }
}

impl Interface for Spi4Wire {
    type Word = u8;
    type Error = <SpiInterface<'static, SimpleHalSpiDevice, OutputPin> as Interface>::Error;

    const KIND: InterfaceKind = InterfaceKind::Serial4Line;

    fn send_command(&mut self, command: u8, args: &[u8]) -> Result<(), Self::Error> {
        self.borrowed().send_command(command, args)
    }

    fn send_pixels<const N: usize>(
        &mut self,
        pixels: impl IntoIterator<Item = [Self::Word; N]>,
    ) -> Result<(), Self::Error> {
        self.borrowed().send_pixels(pixels)
    }

    fn send_repeated_pixel<const N: usize>(
        &mut self,
        pixel: [Self::Word; N],
        count: u32,
    ) -> Result<(), Self::Error> {
        self.borrowed().send_repeated_pixel(pixel, count)
    }
}

impl St7789 {
    pub fn open(config: &DisplayConfig) -> anyhow::Result<Self> {
        let spi = Spi::new(Bus::Spi0, SlaveSelect::Ss0, SPI_HZ, Mode::Mode0)
            .context("opening SPI0 (/dev/spidev0.0); is SPI enabled? sudo raspi-config nonint do_spi 0")?;
        let gpio = Gpio::new().context("opening the GPIO")?;
        // Left as they are when the daemon exits, so the last frame stays lit.
        let pin = |number: u8, high: bool| -> anyhow::Result<OutputPin> {
            let pin = gpio.get(number).with_context(|| format!("taking GPIO{number}"))?;
            let mut pin = if high {
                pin.into_output_high()
            } else {
                pin.into_output_low()
            };
            pin.set_reset_on_drop(false);
            Ok(pin)
        };
        let dc = pin(config.dc_pin, false)?;
        let reset = pin(config.reset_pin, true)?;
        let backlight = pin(config.backlight_pin, config.backlight)?;

        let interface = Spi4Wire {
            spi: SimpleHalSpiDevice::new(spi),
            dc,
            buffer: vec![0; CHUNK].into_boxed_slice(),
        };
        let rotation = match config.rotation {
            180 => Rotation::Deg270,
            _ => Rotation::Deg90,
        };
        let display = Builder::new(ST7789, interface)
            .reset_pin(reset)
            .display_size(SIZE.height as u16, SIZE.width as u16)
            .display_offset(COLUMN_OFFSET, 0)
            .invert_colors(ColorInversion::Inverted)
            .orientation(Orientation::new().rotate(rotation))
            .init(&mut Delay::new())
            .map_err(|e| anyhow!("initialising the ST7789: {e:?}"))?;
        Ok(Self {
            display,
            _backlight: backlight,
        })
    }
}

impl Panel for St7789 {
    fn show(&mut self, frame: &Framebuffer) -> anyhow::Result<()> {
        let (right, bottom) = (SIZE.width as u16 - 1, SIZE.height as u16 - 1);
        self.display
            .set_pixels(0, 0, right, bottom, frame.pixels().iter().copied())
            .map_err(|e| anyhow!("writing to the ST7789: {e:?}"))
    }
}
