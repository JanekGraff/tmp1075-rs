//! A model of the TMP1075 and TMP1075N for emulators and tests: the device as its I2C bus and
//! its ALERT pin see it.
//!
//! [`Tmp1075`] answers the bus through [`I2cTarget`]: the pointer register and the 16-bit
//! registers, read and written MSB first, a single byte written to one of them updating its bits
//! 15-8 and a single byte read giving them. Time goes on with [`Tmp1075::advance`]: in continuous
//! conversion mode a conversion (5.5 ms, 10 ms on the TMP1075N) at the start of every cycle of the
//! configured period (27.5 ms to 220 ms, 250 ms on the TMP1075N), in shutdown mode one conversion
//! for each one-shot start; ALERT in comparator or interrupt mode, with its fault queue and
//! polarity. [`Variant`] picks the orderable.
//!
//! The board sets the device's temperature ([`Tmp1075::set_temperature`]), reads its ALERT pin
//! ([`Tmp1075::alert`], [`Tmp1075::alert_low`]) and passes it what the bus sends to the SMBus
//! Alert Response Address ([`Tmp1075::alert_response`]) and to the general call address
//! ([`Tmp1075::general_call`]).
//!
//! What the model assumes where the datasheet gives no figure:
//!
//! - A conversion's result is the temperature at its end, rounded to the nearest 0.0625 °C and
//!   held within the register's –128 °C to 127.9375 °C.
//! - The first conversion starts 0.3 ms after power-up or a general call reset; a conversion
//!   started by a write (SD cleared, or a one-shot start) starts at once.
//! - Setting SD lets the conversion in progress end. A one-shot start written while converting,
//!   or in continuous conversion mode, is ignored.
//! - A single byte written to a limit register updates its bits 15-8 and keeps its bits 7-0, as
//!   it does for the configuration register.
//! - On the TMP1075, any write of the configuration register's bits 15-8 is a write to TM: it
//!   releases ALERT and clears the fault count and the interrupt history. On the TMP1075N only a
//!   change of TM does so; a write with SD set releases ALERT in interrupt mode, as a shutdown
//!   command, and other writes leave ALERT as it is.
//! - In interrupt mode the read that releases ALERT is the first byte read of any register.
//! - On the TMP1075, with both limits at the rails (TLOW –128 °C, THIGH 127.9375 °C) ALERT stays
//!   released and the conversions leave its state as it is. The TMP1075N has no such case.
//! - On the TMP1075N the configuration register's bits 7-0 are read-only: a word written to it,
//!   which the datasheet rules out on that orderable, updates bits 15-8 only. Its OS bit reads 1
//!   from the end of a one-shot conversion until the next write of the register.
//! - Data bytes after the second are acknowledged and ignored; the bytes read after the second
//!   read the register again from its MSB. A register that does not exist reads 0; data written
//!   to it or to a read-only register are acknowledged and ignored.
//! - The device wins the arbitration of the Alert Response Address.
//!
//! Not modelled: the time-out, the high-speed mode master code.
//!
//! ```
//! # #[cfg(feature = "blocking")] {
//! use i2c_target::Controller;
//! use tmp1075::model::Tmp1075 as Device;
//! use tmp1075::Tmp1075;
//!
//! let mut device = Device::new();
//! device.set_temperature(41.5);
//! // The first conversion: 0.3 ms after power-up, then 5.5 ms.
//! device.advance(5_800_000);
//!
//! let mut tmp1075 = Tmp1075::new(Controller::new(0x48, &mut device));
//! assert_eq!(tmp1075.get_temperature_float().unwrap(), 41.5);
//! tmp1075.set_high_limit_msb(40).unwrap();
//! drop(tmp1075);
//!
//! // ALERT goes low at the next conversion, 27.5 ms after the first one started.
//! device.advance(27_500_000);
//! assert!(device.alert_low());
//! # }
//! ```

use i2c_target::I2cTarget;

/// The address with A0, A1 and A2 tied to ground.
const DEFAULT_ADDRESS: u8 = 0x48;

const TEMP: u8 = 0x00;
const CFGR: u8 = 0x01;
const LLIM: u8 = 0x02;
const HLIM: u8 = 0x03;
const DIEID: u8 = 0x0F;

// Configuration register.
const OS: u16 = 0x8000;
const RATE: u16 = 0x6000;
const TM: u16 = 0x0200;
const POL: u16 = 0x0400;
const SD: u16 = 0x0100;

const DEVICE_ID: u16 = 0x7500;

/// The software reset sent to the general call address.
const GENERAL_CALL_RESET: u8 = 0x06;

/// The time from a reset to the start of the first conversion.
const RESET_NS: u64 = 300_000;

/// An orderable of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variant {
    /// The TMP1075 (D, DGK and DSG packages).
    Tmp1075,
    /// The TMP1075N (DRL package): the configuration register at `60A0h` with a fixed 250 ms
    /// period, 10 ms conversions, fault queues of 1, 2, 4 or 6 conversions, no device ID.
    Tmp1075N,
}

/// The TMP1075 or TMP1075N.
#[derive(Debug, Clone)]
pub struct Tmp1075 {
    variant: Variant,
    address: u8,
    pointer: u8,
    /// The next byte written is the pointer.
    expect_pointer: bool,
    /// The data bytes written or read since the pointer or the START.
    count: usize,
    config: u16,
    low_limit: u16,
    high_limit: u16,
    result: u16,
    /// ALERT is active.
    active: bool,
    /// The consecutive conversions that met the condition of ALERT's next change.
    faults: u8,
    /// In interrupt mode, the conversions compare with TLOW: ALERT was released after THIGH.
    compare_low: bool,
    /// The end of the conversion in progress.
    converting: Option<u64>,
    /// The conversion in progress is a one-shot conversion.
    one_shot: bool,
    /// On the TMP1075N, a one-shot conversion ended since the last configuration write.
    one_shot_done: bool,
    /// When the last conversion since the reset started.
    last_start: Option<u64>,
    /// When the first conversion after the reset starts in continuous conversion mode.
    first_start: u64,
    now: u64,
    celsius: f32,
}

impl Default for Tmp1075 {
    fn default() -> Self {
        Tmp1075::new()
    }
}

impl Tmp1075 {
    /// A TMP1075 at `0x48` (A0, A1 and A2 tied to ground) just powered up, at 25 °C.
    pub fn new() -> Self {
        Tmp1075::with_address(DEFAULT_ADDRESS)
    }

    /// A TMP1075 at `address`, which it answers with on the Alert Response Address.
    pub fn with_address(address: u8) -> Self {
        Tmp1075::with_variant(Variant::Tmp1075, address)
    }

    /// A `variant` at `address` just powered up, at 25 °C.
    pub fn with_variant(variant: Variant, address: u8) -> Self {
        let mut device = Tmp1075 {
            variant,
            address,
            pointer: 0,
            expect_pointer: false,
            count: 0,
            config: 0,
            low_limit: 0,
            high_limit: 0,
            result: 0,
            active: false,
            faults: 0,
            compare_low: false,
            converting: None,
            one_shot: false,
            one_shot_done: false,
            last_start: None,
            first_start: 0,
            now: 0,
            celsius: 25.0,
        };
        device.power_on_reset();
        device
    }

    /// The device as at power-up: every register at its power-up value, the result 0 °C, ALERT
    /// released, and the first conversion 0.3 ms from now. Its temperature is kept.
    pub fn power_on_reset(&mut self) {
        self.pointer = 0;
        self.expect_pointer = false;
        self.count = 0;
        self.config = match self.variant {
            Variant::Tmp1075 => 0x00FF,
            Variant::Tmp1075N => 0x60A0,
        };
        self.low_limit = 0x4B00;
        self.high_limit = 0x5000;
        self.result = 0;
        self.active = false;
        self.faults = 0;
        self.compare_low = false;
        self.converting = None;
        self.one_shot = false;
        self.one_shot_done = false;
        self.last_start = None;
        self.first_start = self.now + RESET_NS;
    }

    /// The orderable.
    pub fn variant(&self) -> Variant {
        self.variant
    }

    /// The device's I2C address.
    pub fn address(&self) -> u8 {
        self.address
    }

    /// The device's time, in nanoseconds since it was created.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// Sets the device's temperature, in °C.
    pub fn set_temperature(&mut self, celsius: f32) {
        self.celsius = celsius;
    }

    /// The device's temperature, in °C.
    pub fn temperature(&self) -> f32 {
        self.celsius
    }

    /// A register as read, without the side effects of a read.
    pub fn register(&self, addr: u8) -> u16 {
        match addr {
            TEMP => self.result,
            CFGR if self.one_shot_done => self.config | OS,
            CFGR => self.config,
            LLIM => self.low_limit,
            HLIM => self.high_limit,
            DIEID if self.variant == Variant::Tmp1075 => DEVICE_ID,
            _ => 0,
        }
    }

    /// ALERT is asserted, whatever its polarity.
    pub fn alert(&self) -> bool {
        self.active && !self.rails()
    }

    /// The ALERT pin is pulled low: asserted with POL = 0, released with POL = 1.
    pub fn alert_low(&self) -> bool {
        self.alert() != (self.config & POL != 0)
    }

    /// A read of the SMBus Alert Response Address (`0x0C`): in interrupt mode with ALERT
    /// asserted, the device answers with its address in bits 7-1 and, in bit 0, POL if the
    /// temperature reached THIGH or its complement if it fell below TLOW, and releases ALERT;
    /// otherwise it does not answer.
    pub fn alert_response(&mut self) -> Option<u8> {
        if self.config & TM == 0 || !self.alert() {
            return None;
        }
        let pol = self.config & POL != 0;
        let bit = if self.compare_low { !pol } else { pol };
        self.release();
        Some(self.address << 1 | u8::from(bit))
    }

    /// A byte written to the general call address (`0x00`): `06h` resets the device to its
    /// power-up values, aborting the conversion in progress.
    pub fn general_call(&mut self, byte: u8) {
        if byte == GENERAL_CALL_RESET {
            self.power_on_reset();
        }
    }

    /// Runs the device for `ns` nanoseconds.
    pub fn advance(&mut self, ns: u64) {
        let target = self.now.saturating_add(ns);
        loop {
            let (event, end) = match (self.converting, self.next_start()) {
                (Some(end), _) => (end, true),
                (None, Some(start)) => (start, false),
                (None, None) => break,
            };
            if event > target {
                break;
            }
            self.now = event;
            if end {
                self.end_conversion();
            } else {
                self.start_conversion(false);
            }
        }
        self.now = target;
    }

    fn continuous(&self) -> bool {
        self.config & SD == 0
    }

    /// The time between the starts of two conversions in continuous conversion mode.
    fn period(&self) -> u64 {
        match self.variant {
            Variant::Tmp1075 => 27_500_000 << (self.config >> 13 & 0x03),
            Variant::Tmp1075N => 250_000_000,
        }
    }

    /// The time of a conversion.
    fn conversion_time(&self) -> u64 {
        match self.variant {
            Variant::Tmp1075 => 5_500_000,
            Variant::Tmp1075N => 10_000_000,
        }
    }

    /// The consecutive conversions that change ALERT.
    fn fault_queue(&self) -> u8 {
        let f = usize::from(self.config >> 11 & 0x03);
        match self.variant {
            Variant::Tmp1075 => [1, 2, 3, 4][f],
            Variant::Tmp1075N => [1, 2, 4, 6][f],
        }
    }

    /// When the next conversion starts in continuous conversion mode, while none is in progress.
    fn next_start(&self) -> Option<u64> {
        if !self.continuous() {
            return None;
        }
        let start = match self.last_start {
            Some(last) => last + self.period(),
            None => self.first_start,
        };
        Some(start.max(self.now))
    }

    /// On the TMP1075, both limits are at the rails: ALERT is disabled.
    fn rails(&self) -> bool {
        self.variant == Variant::Tmp1075
            && self.low_limit >> 4 == 0x800
            && self.high_limit >> 4 == 0x7FF
    }

    fn start_conversion(&mut self, one_shot: bool) {
        self.last_start = Some(self.now);
        self.converting = Some(self.now + self.conversion_time());
        self.one_shot = one_shot;
    }

    /// Stores the result and compares it with the limits.
    fn end_conversion(&mut self) {
        let value = to_sixteenths(self.celsius).clamp(-2048, 2047);
        self.result = (value as u16) << 4;
        self.compare(value);
        self.converting = None;
        if self.one_shot && self.variant == Variant::Tmp1075N {
            self.one_shot_done = true;
        }
        self.one_shot = false;
    }

    /// Compares a result, in 0.0625 °C, with the limits.
    fn compare(&mut self, value: i32) {
        if self.rails() {
            self.active = false;
            self.faults = 0;
            return;
        }
        let high = i32::from(self.high_limit as i16 >> 4);
        let low = i32::from(self.low_limit as i16 >> 4);
        let interrupt = self.config & TM != 0;
        if interrupt && self.active {
            // Waits for a release.
            return;
        }
        let met = if interrupt {
            if self.compare_low {
                value < low
            } else {
                value >= high
            }
        } else if self.active {
            value < low
        } else {
            value >= high
        };
        if !met {
            self.faults = 0;
            return;
        }
        self.faults += 1;
        if self.faults >= self.fault_queue() {
            self.faults = 0;
            self.active = interrupt || !self.active;
        }
    }

    /// In interrupt mode, releases ALERT; the conversions then compare with the other limit.
    fn release(&mut self) {
        if self.config & TM != 0 && self.active {
            self.active = false;
            self.faults = 0;
            self.compare_low = !self.compare_low;
        }
    }

    /// Writes bits 15-8 of the configuration register.
    fn write_config_msb(&mut self, byte: u8) {
        let old = self.config;
        let written = u16::from(byte) << 8;
        let one_shot = written & OS != 0;
        let read_only = match self.variant {
            Variant::Tmp1075 => 0x00FF,
            Variant::Tmp1075N => RATE | 0x00FF,
        };
        self.config = (written & !OS & !read_only) | (old & read_only);
        self.one_shot_done = false;
        if self.variant == Variant::Tmp1075 || (old ^ self.config) & TM != 0 {
            // A write to TM.
            self.active = false;
            self.faults = 0;
            self.compare_low = false;
        } else if self.config & SD != 0 {
            // A shutdown command.
            self.release();
        }
        if self.converting.is_none() {
            let leaves_shutdown = old & SD != 0 && self.continuous();
            if leaves_shutdown {
                self.start_conversion(false);
            } else if one_shot && !self.continuous() {
                self.start_conversion(true);
            }
        }
    }

    /// A data byte written to the register at the pointer, the `count`th of the transfer.
    fn write_register(&mut self, byte: u8) {
        let msb = match self.count {
            0 => true,
            1 => false,
            _ => return,
        };
        let merge = |reg: u16| {
            if msb {
                u16::from(byte) << 8 | (reg & 0x00FF)
            } else {
                (reg & 0xFF00) | u16::from(byte)
            }
        };
        match self.pointer {
            CFGR if msb => self.write_config_msb(byte),
            CFGR if self.variant == Variant::Tmp1075 => self.config = merge(self.config),
            LLIM => self.low_limit = merge(self.low_limit),
            HLIM => self.high_limit = merge(self.high_limit),
            _ => {}
        }
    }
}

/// A temperature in 0.0625 °C, rounded to the nearest.
fn to_sixteenths(celsius: f32) -> i32 {
    let x = celsius * 16.0;
    if x >= 0.0 {
        (x + 0.5) as i32
    } else {
        (x - 0.5) as i32
    }
}

impl I2cTarget for Tmp1075 {
    fn start(&mut self, read: bool) -> bool {
        self.expect_pointer = !read;
        self.count = 0;
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.expect_pointer {
            self.pointer = byte;
            self.expect_pointer = false;
        } else {
            self.write_register(byte);
            self.count += 1;
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let [msb, lsb] = self.register(self.pointer).to_be_bytes();
        if self.count == 0 {
            self.release();
        }
        self.count += 1;
        if self.count % 2 == 1 {
            msb
        } else {
            lsb
        }
    }

    fn stop(&mut self) {
        self.expect_pointer = false;
    }
}

#[cfg(test)]
mod tests;
