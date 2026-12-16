use std::sync::{Arc, Mutex};
use std::vec::Vec;

use i2c_target::{Controller, I2cTarget};

use super::*;

const MS: u64 = 1_000_000;
/// The end of the first conversion after power-up.
const FIRST: u64 = 5_800_000;
/// The period of the conversions at power-up.
const PERIOD: u64 = 27_500_000;

/// Writes the pointer and `data`, as the bus does.
fn write_bytes(m: &mut Tmp1075, reg: u8, data: &[u8]) {
    assert!(m.start(false));
    assert!(m.write(reg));
    for &byte in data {
        assert!(m.write(byte));
    }
    m.stop();
}

fn write_word(m: &mut Tmp1075, reg: u8, value: u16) {
    write_bytes(m, reg, &value.to_be_bytes());
}

/// Reads `n` bytes from the pointer as it is.
fn read_bytes(m: &mut Tmp1075, n: usize) -> Vec<u8> {
    assert!(m.start(true));
    let bytes = (0..n).map(|i| m.read(i + 1 < n)).collect();
    m.stop();
    bytes
}

/// Writes the pointer, then reads a word.
fn read_word(m: &mut Tmp1075, reg: u8) -> u16 {
    write_bytes(m, reg, &[]);
    let bytes = read_bytes(m, 2);
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// The device after its first conversion at `celsius`.
fn at(celsius: f32) -> Tmp1075 {
    let mut m = Tmp1075::new();
    m.set_temperature(celsius);
    m.advance(FIRST);
    m
}

/// The limits TLOW 30 °C, THIGH 40 °C.
fn limits(m: &mut Tmp1075) {
    write_word(m, LLIM, 0x1E00);
    write_word(m, HLIM, 0x2800);
}

/// Runs the next conversion at `celsius`.
fn convert(m: &mut Tmp1075, celsius: f32) {
    m.set_temperature(celsius);
    m.advance(PERIOD);
}

#[test]
fn power_up_values() {
    let mut m = Tmp1075::new();
    assert_eq!(m.address(), 0x48);
    assert_eq!(read_word(&mut m, TEMP), 0x0000);
    assert_eq!(read_word(&mut m, CFGR), 0x00FF);
    assert_eq!(read_word(&mut m, LLIM), 0x4B00);
    assert_eq!(read_word(&mut m, HLIM), 0x5000);
    assert_eq!(read_word(&mut m, DIEID), 0x7500);
    for reg in [0x04, 0x0E, 0x10, 0xFF] {
        assert_eq!(read_word(&mut m, reg), 0, "register {reg:02X}h");
    }
    assert!(!m.alert());
    assert!(!m.alert_low());
}

#[test]
fn reads_the_temperature_at_the_pointer_of_power_up() {
    let mut m = at(25.0);
    assert_eq!(read_bytes(&mut m, 2), [0x19, 0x00]);
}

#[test]
fn first_conversion_ends_after_the_reset_time() {
    let mut m = Tmp1075::new();
    m.set_temperature(30.0);
    m.advance(FIRST - 1);
    assert_eq!(m.register(TEMP), 0);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x1E00);
}

#[test]
fn encodes_the_temperature() {
    for (celsius, raw) in [
        (127.9375, 0x7FF0),
        (100.0, 0x6400),
        (25.0, 0x1900),
        (25.03, 0x1900),
        (25.04, 0x1910),
        (0.25, 0x0040),
        (0.0625, 0x0010),
        (0.0, 0x0000),
        (-0.0625, 0xFFF0),
        (-0.25, 0xFFC0),
        (-25.0, 0xE700),
        (-50.0, 0xCE00),
        (-128.0, 0x8000),
        (150.0, 0x7FF0),
        (-150.0, 0x8000),
    ] {
        assert_eq!(at(celsius).register(TEMP), raw, "{celsius} °C");
    }
}

#[test]
fn converts_at_the_configured_rate() {
    for (rate, period) in [
        (0u8, 27_500_000),
        (1, 55_000_000),
        (2, 110_000_000),
        (3, 220_000_000),
    ] {
        let mut m = Tmp1075::new();
        write_bytes(&mut m, CFGR, &[rate << 5]);
        m.set_temperature(20.0);
        m.advance(FIRST);
        assert_eq!(m.register(TEMP), 0x1400, "rate {rate}");
        m.set_temperature(21.0);
        m.advance(period - 1);
        assert_eq!(m.register(TEMP), 0x1400, "rate {rate}");
        m.advance(1);
        assert_eq!(m.register(TEMP), 0x1500, "rate {rate}");
    }
}

#[test]
fn a_rate_change_moves_the_next_conversion() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x60]);
    m.set_temperature(20.0);
    // Conversions start at 0.3 ms, then 220.3 ms.
    m.advance(100 * MS);
    m.set_temperature(21.0);
    write_bytes(&mut m, CFGR, &[0x00]);
    // 27.5 ms after 0.3 ms is gone: the next conversion starts now.
    m.advance(5_500_000 - 1);
    assert_eq!(m.register(TEMP), 0x1400);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x1500);
}

#[test]
fn single_byte_reads_give_the_msb_and_reads_go_on_from_the_msb() {
    let mut m = at(25.5);
    write_bytes(&mut m, TEMP, &[]);
    assert_eq!(read_bytes(&mut m, 1), [0x19]);
    assert_eq!(read_bytes(&mut m, 4), [0x19, 0x80, 0x19, 0x80]);
    // The pointer is kept.
    assert_eq!(read_bytes(&mut m, 2), [0x19, 0x80]);
}

#[test]
fn single_byte_writes_update_bits_15_8() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x60]);
    assert_eq!(m.register(CFGR), 0x60FF);
    write_bytes(&mut m, CFGR, &[0x00, 0x12]);
    assert_eq!(m.register(CFGR), 0x0012);
    write_bytes(&mut m, LLIM, &[0x32]);
    assert_eq!(m.register(LLIM), 0x3200);
    write_bytes(&mut m, LLIM, &[0x32, 0x40]);
    write_bytes(&mut m, LLIM, &[0x28]);
    assert_eq!(m.register(LLIM), 0x2840);
    // Bytes after the second are ignored.
    write_bytes(&mut m, HLIM, &[0x55, 0x10, 0xAA, 0xBB]);
    assert_eq!(m.register(HLIM), 0x5510);
}

#[test]
fn read_only_and_missing_registers_ignore_writes() {
    let mut m = at(25.0);
    write_bytes(&mut m, TEMP, &[0x12, 0x34]);
    write_bytes(&mut m, DIEID, &[0x12, 0x34]);
    write_bytes(&mut m, 0x04, &[0x12, 0x34]);
    assert_eq!(read_word(&mut m, TEMP), 0x1900);
    assert_eq!(read_word(&mut m, DIEID), 0x7500);
    assert_eq!(read_word(&mut m, 0x04), 0);
}

#[test]
fn os_reads_0() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x81]);
    assert_eq!(read_word(&mut m, CFGR), 0x01FF);
}

#[test]
fn shutdown_lets_the_conversion_in_progress_end() {
    let mut m = Tmp1075::new();
    m.set_temperature(20.0);
    m.advance(MS);
    write_bytes(&mut m, CFGR, &[0x01]);
    m.advance(FIRST - MS);
    assert_eq!(m.register(TEMP), 0x1400);
    m.set_temperature(30.0);
    m.advance(1_000 * MS);
    assert_eq!(m.register(TEMP), 0x1400);
}

#[test]
fn one_shot_converts_once_in_shutdown() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x01]);
    m.set_temperature(42.0);
    m.advance(100 * MS);
    assert_eq!(m.register(TEMP), 0);

    write_bytes(&mut m, CFGR, &[0x81]);
    m.advance(5_500_000 - 1);
    assert_eq!(m.register(TEMP), 0);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x2A00);
    m.set_temperature(43.0);
    m.advance(1_000 * MS);
    assert_eq!(m.register(TEMP), 0x2A00);

    write_bytes(&mut m, CFGR, &[0x81]);
    m.advance(5_500_000);
    assert_eq!(m.register(TEMP), 0x2B00);
}

#[test]
fn one_shot_is_ignored_while_converting_and_in_continuous_mode() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x01]);
    m.set_temperature(42.0);
    write_bytes(&mut m, CFGR, &[0x81]);
    m.advance(MS);
    write_bytes(&mut m, CFGR, &[0x81]);
    m.advance(4_500_000);
    assert_eq!(m.register(TEMP), 0x2A00);
    m.set_temperature(43.0);
    m.advance(10 * MS);
    assert_eq!(m.register(TEMP), 0x2A00);

    let mut m = at(25.0);
    m.advance(5 * MS);
    m.set_temperature(50.0);
    write_bytes(&mut m, CFGR, &[0x80]);
    m.advance(10 * MS);
    assert_eq!(m.register(TEMP), 0x1900);
}

#[test]
fn leaving_shutdown_converts_at_once() {
    let mut m = Tmp1075::new();
    write_bytes(&mut m, CFGR, &[0x01]);
    m.advance(50 * MS);
    m.set_temperature(33.0);
    write_bytes(&mut m, CFGR, &[0x00]);
    m.advance(5_500_000);
    assert_eq!(m.register(TEMP), 0x2100);
    m.set_temperature(34.0);
    m.advance(PERIOD - 1);
    assert_eq!(m.register(TEMP), 0x2100);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x2200);
}

#[test]
fn comparator_mode_has_the_limits_as_hysteresis() {
    let mut m = at(35.0);
    limits(&mut m);
    convert(&mut m, 35.0);
    assert!(!m.alert());
    convert(&mut m, 40.0);
    assert!(m.alert());
    assert!(m.alert_low());
    convert(&mut m, 35.0);
    assert!(m.alert());
    convert(&mut m, 30.0);
    assert!(m.alert());
    convert(&mut m, 29.9375);
    assert!(!m.alert());
    assert!(!m.alert_low());
    // A read does not release it.
    convert(&mut m, 45.0);
    read_word(&mut m, TEMP);
    assert!(m.alert());
}

#[test]
fn fault_queue_counts_consecutive_conversions() {
    for (byte, faults) in [(0x00, 1), (0x08, 2), (0x10, 3), (0x18, 4)] {
        let mut m = at(35.0);
        limits(&mut m);
        write_bytes(&mut m, CFGR, &[byte]);
        for _ in 1..faults {
            convert(&mut m, 45.0);
            assert!(!m.alert(), "{faults} faults");
        }
        convert(&mut m, 45.0);
        assert!(m.alert(), "{faults} faults");
        for _ in 1..faults {
            convert(&mut m, 25.0);
            assert!(m.alert(), "{faults} faults");
        }
        convert(&mut m, 25.0);
        assert!(!m.alert(), "{faults} faults");
    }

    // A conversion within the limits starts the count again.
    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x08]);
    convert(&mut m, 45.0);
    convert(&mut m, 35.0);
    convert(&mut m, 45.0);
    assert!(!m.alert());
    convert(&mut m, 45.0);
    assert!(m.alert());
}

#[test]
fn interrupt_mode_is_released_by_a_read() {
    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x02]);
    convert(&mut m, 45.0);
    assert!(m.alert());
    convert(&mut m, 35.0);
    assert!(m.alert());
    // Writing the pointer is no read.
    write_bytes(&mut m, DIEID, &[]);
    assert!(m.alert());
    read_bytes(&mut m, 2);
    assert!(!m.alert());
    // Then the conversions compare with TLOW.
    convert(&mut m, 45.0);
    assert!(!m.alert());
    convert(&mut m, 25.0);
    assert!(m.alert());
    read_word(&mut m, TEMP);
    assert!(!m.alert());
    convert(&mut m, 25.0);
    assert!(!m.alert());
    convert(&mut m, 40.0);
    assert!(m.alert());
}

#[test]
fn interrupt_mode_answers_the_alert_response_address() {
    for (byte, high, low) in [(0x02, 0x90, 0x91), (0x06, 0x91, 0x90)] {
        let mut m = at(35.0);
        limits(&mut m);
        write_bytes(&mut m, CFGR, &[byte]);
        assert_eq!(m.alert_response(), None);
        convert(&mut m, 45.0);
        assert_eq!(m.alert_response(), Some(high), "config {byte:02X}h");
        assert!(!m.alert());
        assert_eq!(m.alert_response(), None);
        convert(&mut m, 25.0);
        assert_eq!(m.alert_response(), Some(low), "config {byte:02X}h");
        assert!(!m.alert());
    }

    let mut m = Tmp1075::with_address(0x4F);
    m.set_temperature(35.0);
    m.advance(FIRST);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x02]);
    convert(&mut m, 45.0);
    assert_eq!(m.alert_response(), Some(0x9E));
}

#[test]
fn comparator_mode_ignores_the_alert_response_address() {
    let mut m = at(35.0);
    limits(&mut m);
    convert(&mut m, 45.0);
    assert!(m.alert());
    assert_eq!(m.alert_response(), None);
    assert!(m.alert());
}

#[test]
fn a_configuration_write_releases_alert_and_clears_the_faults() {
    let mut m = at(35.0);
    limits(&mut m);
    convert(&mut m, 45.0);
    assert!(m.alert());
    write_bytes(&mut m, CFGR, &[0x00]);
    assert!(!m.alert());

    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x08]);
    convert(&mut m, 45.0);
    write_bytes(&mut m, CFGR, &[0x08]);
    convert(&mut m, 45.0);
    assert!(!m.alert());
    convert(&mut m, 45.0);
    assert!(m.alert());

    // The interrupt history too: the conversions compare with THIGH again.
    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x02]);
    convert(&mut m, 45.0);
    read_word(&mut m, TEMP);
    write_bytes(&mut m, CFGR, &[0x02]);
    convert(&mut m, 25.0);
    assert!(!m.alert());
    convert(&mut m, 45.0);
    assert!(m.alert());
}

#[test]
fn polarity_inverts_the_pin() {
    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x04]);
    assert!(!m.alert());
    assert!(m.alert_low());
    convert(&mut m, 45.0);
    assert!(m.alert());
    assert!(!m.alert_low());
}

#[test]
fn limits_at_the_rails_disable_alert() {
    let mut m = at(35.0);
    write_word(&mut m, LLIM, 0x8000);
    write_word(&mut m, HLIM, 0x7FF0);
    convert(&mut m, 200.0);
    assert!(!m.alert());
    convert(&mut m, -200.0);
    assert!(!m.alert());

    let mut m = at(35.0);
    limits(&mut m);
    convert(&mut m, 45.0);
    assert!(m.alert());
    write_word(&mut m, LLIM, 0x8000);
    write_word(&mut m, HLIM, 0x7FF0);
    assert!(!m.alert());
    convert(&mut m, 45.0);
    write_word(&mut m, LLIM, 0x1E00);
    write_word(&mut m, HLIM, 0x2800);
    assert!(!m.alert());
}

#[test]
fn general_call_resets_the_device() {
    let mut m = at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x7F, 0x00]);
    write_bytes(&mut m, HLIM, &[]);
    m.general_call(0x04);
    assert_eq!(m.register(CFGR), 0x7F00);
    m.general_call(0x06);
    assert_eq!(m.register(CFGR), 0x00FF);
    assert_eq!(m.register(LLIM), 0x4B00);
    assert_eq!(m.register(HLIM), 0x5000);
    assert_eq!(m.register(TEMP), 0);
    assert_eq!(read_bytes(&mut m, 2), [0x00, 0x00]);
    m.advance(FIRST - 1);
    assert_eq!(m.register(TEMP), 0);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x2300);
}

/// The end of a TMP1075N's first conversion after power-up.
const N_FIRST: u64 = 10_300_000;
/// A TMP1075N's period.
const N_PERIOD: u64 = 250_000_000;

/// A TMP1075N at `0x4A` after its first conversion at `celsius`.
fn n_at(celsius: f32) -> Tmp1075 {
    let mut m = Tmp1075::with_variant(Variant::Tmp1075N, 0x4A);
    m.set_temperature(celsius);
    m.advance(N_FIRST);
    m
}

fn n_convert(m: &mut Tmp1075, celsius: f32) {
    m.set_temperature(celsius);
    m.advance(N_PERIOD);
}

#[test]
fn tmp1075n_power_up_values() {
    let mut m = Tmp1075::with_variant(Variant::Tmp1075N, 0x4A);
    assert_eq!(m.variant(), Variant::Tmp1075N);
    assert_eq!(m.address(), 0x4A);
    assert_eq!(read_word(&mut m, TEMP), 0x0000);
    assert_eq!(read_word(&mut m, CFGR), 0x60A0);
    assert_eq!(read_word(&mut m, LLIM), 0x4B00);
    assert_eq!(read_word(&mut m, HLIM), 0x5000);
    assert_eq!(read_word(&mut m, DIEID), 0x0000);
    assert_eq!(Tmp1075::new().variant(), Variant::Tmp1075);
}

#[test]
fn tmp1075n_converts_every_250_ms_in_10_ms() {
    let mut m = Tmp1075::with_variant(Variant::Tmp1075N, 0x4A);
    m.set_temperature(30.0);
    m.advance(N_FIRST - 1);
    assert_eq!(m.register(TEMP), 0);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x1E00);
    // R1 and R0 are read-only.
    write_bytes(&mut m, CFGR, &[0x00]);
    assert_eq!(m.register(CFGR), 0x60A0);
    m.set_temperature(31.0);
    m.advance(N_PERIOD - 1);
    assert_eq!(m.register(TEMP), 0x1E00);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x1F00);
}

#[test]
fn tmp1075n_configuration_low_byte_is_read_only() {
    let mut m = Tmp1075::with_variant(Variant::Tmp1075N, 0x4A);
    write_bytes(&mut m, CFGR, &[0x05, 0x12]);
    assert_eq!(read_word(&mut m, CFGR), 0x65A0);
    write_bytes(&mut m, CFGR, &[]);
    assert_eq!(read_bytes(&mut m, 1), [0x65]);
}

#[test]
fn tmp1075n_fault_queue_counts_up_to_6() {
    for (byte, faults) in [(0x00, 1), (0x08, 2), (0x10, 4), (0x18, 6)] {
        let mut m = n_at(35.0);
        limits(&mut m);
        write_bytes(&mut m, CFGR, &[byte]);
        for _ in 1..faults {
            n_convert(&mut m, 45.0);
            assert!(!m.alert(), "{faults} faults");
        }
        n_convert(&mut m, 45.0);
        assert!(m.alert(), "{faults} faults");
    }
}

#[test]
fn tmp1075n_one_shot_reads_os_back() {
    let mut m = Tmp1075::with_variant(Variant::Tmp1075N, 0x4A);
    write_bytes(&mut m, CFGR, &[0x01]);
    m.set_temperature(42.0);
    m.advance(N_PERIOD);
    assert_eq!(m.register(TEMP), 0);
    write_bytes(&mut m, CFGR, &[0x81]);
    assert_eq!(read_word(&mut m, CFGR), 0x61A0);
    m.advance(10_000_000 - 1);
    assert_eq!(read_word(&mut m, CFGR), 0x61A0);
    m.advance(1);
    assert_eq!(m.register(TEMP), 0x2A00);
    assert_eq!(read_word(&mut m, CFGR), 0xE1A0);
    write_bytes(&mut m, CFGR, &[0x01]);
    assert_eq!(read_word(&mut m, CFGR), 0x61A0);
}

#[test]
fn tmp1075n_keeps_alert_through_configuration_writes() {
    let mut m = n_at(35.0);
    limits(&mut m);
    n_convert(&mut m, 45.0);
    assert!(m.alert());
    // POL inverts the pin, ALERT stays asserted.
    write_bytes(&mut m, CFGR, &[0x04]);
    assert!(m.alert());
    assert!(!m.alert_low());
    // A change of TM releases it.
    write_bytes(&mut m, CFGR, &[0x06]);
    assert!(!m.alert());

    // In interrupt mode, a shutdown command releases it.
    let mut m = n_at(35.0);
    limits(&mut m);
    write_bytes(&mut m, CFGR, &[0x02]);
    n_convert(&mut m, 45.0);
    assert!(m.alert());
    write_bytes(&mut m, CFGR, &[0x03]);
    assert!(!m.alert());
}

#[test]
fn tmp1075n_has_no_rails_case() {
    let mut m = n_at(35.0);
    write_word(&mut m, LLIM, 0x8000);
    write_word(&mut m, HLIM, 0x7FF0);
    n_convert(&mut m, 200.0);
    assert!(m.alert());
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Tmp1075>>);

impl Shared {
    fn new(device: Tmp1075) -> Self {
        Shared(Arc::new(Mutex::new(device)))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tmp1075> {
        self.0.lock().unwrap()
    }
}

impl I2cTarget for Shared {
    fn start(&mut self, read: bool) -> bool {
        self.lock().start(read)
    }

    fn write(&mut self, byte: u8) -> bool {
        self.lock().write(byte)
    }

    fn read(&mut self, ack: bool) -> u8 {
        self.lock().read(ack)
    }

    fn stop(&mut self) {
        self.lock().stop()
    }
}

#[cfg(feature = "blocking")]
mod driver_blocking {
    use super::*;
    use crate::{
        AlertFunction, AlertPolarity, ConsecutiveFaults, ConversionRate, PowerMode,
        Tmp1075 as Driver,
    };

    #[test]
    fn reads_the_temperature() {
        let mut device = at(41.5);
        let mut tmp = Driver::new(Controller::new(0x48, &mut device));
        assert_eq!(tmp.get_temperature_raw().unwrap(), 0x2980);
        assert_eq!(tmp.get_temperature_float().unwrap(), 41.5);
        assert_eq!(tmp.get_temperature_msb().unwrap(), 41);
        assert_eq!(tmp.get_device_id().unwrap(), 0x7500);

        let mut device = at(-10.25);
        let mut tmp = Driver::with_address(0x48, Controller::new(0x48, &mut device));
        assert_eq!(tmp.get_temperature_float().unwrap(), -10.25);
        assert_eq!(tmp.get_temperature_msb().unwrap(), -11);
    }

    #[test]
    fn configures_the_device() {
        let device = Shared::new(Tmp1075::new());
        let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
        tmp.set_conversion_rate(ConversionRate::Rate110ms).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x40FF);
        tmp.set_consecutive_faults(ConsecutiveFaults::Four).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x58FF);
        tmp.set_alert_polarity(AlertPolarity::ActiveHigh).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x5CFF);
        tmp.set_alert_function(AlertFunction::InterruptMode)
            .unwrap();
        assert_eq!(device.lock().register(CFGR), 0x5EFF);
        tmp.set_power_mode(PowerMode::Shutdown).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x5FFF);
        tmp.set_power_mode(PowerMode::ContinuousConversion).unwrap();
        tmp.set_alert_polarity(AlertPolarity::ActiveLow).unwrap();
        tmp.set_alert_function(AlertFunction::ComparatorMode)
            .unwrap();
        tmp.set_consecutive_faults(ConsecutiveFaults::One).unwrap();
        tmp.set_conversion_rate(ConversionRate::Rate27_5ms).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x00FF);
    }

    #[test]
    fn sets_the_limits() {
        let device = Shared::new(Tmp1075::new());
        let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
        tmp.set_low_limit_msb(-10).unwrap();
        tmp.set_high_limit_msb(90).unwrap();
        assert_eq!(device.lock().register(LLIM), 0xF600);
        assert_eq!(device.lock().register(HLIM), 0x5A00);
    }

    #[test]
    fn measures_once_in_shutdown() {
        let device = Shared::new(Tmp1075::new());
        let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
        tmp.set_power_mode(PowerMode::Shutdown).unwrap();
        device.lock().set_temperature(60.0);
        device.lock().advance(100 * MS);
        assert_eq!(tmp.get_temperature_raw().unwrap(), 0);
        tmp.trigger_one_shot_measurement().unwrap();
        device.lock().advance(5_500_000);
        assert_eq!(tmp.get_temperature_float().unwrap(), 60.0);
        assert_eq!(device.lock().register(CFGR), 0x01FF);
    }

    #[test]
    fn configures_a_tmp1075n() {
        let device = Shared::new(Tmp1075::with_variant(Variant::Tmp1075N, 0x4A));
        let mut tmp = Driver::with_address(0x4A, Controller::new(0x4A, device.clone()));
        assert_eq!(tmp.get_device_id().unwrap(), 0);
        tmp.set_alert_polarity(AlertPolarity::ActiveHigh).unwrap();
        tmp.set_consecutive_faults(ConsecutiveFaults::Four).unwrap();
        assert_eq!(device.lock().register(CFGR), 0x7CA0);
        tmp.set_power_mode(PowerMode::Shutdown).unwrap();
        device.lock().set_temperature(-20.5);
        tmp.trigger_one_shot_measurement().unwrap();
        device.lock().advance(10_000_000);
        assert_eq!(tmp.get_temperature_float().unwrap(), -20.5);
        assert_eq!(device.lock().register(CFGR), 0xFDA0);
    }

    #[test]
    fn an_interrupt_is_released_by_a_reading() {
        let device = Shared::new(Tmp1075::new());
        let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
        tmp.set_alert_function(AlertFunction::InterruptMode)
            .unwrap();
        tmp.set_high_limit_msb(40).unwrap();
        tmp.set_low_limit_msb(30).unwrap();
        device.lock().set_temperature(45.0);
        device.lock().advance(FIRST);
        assert!(device.lock().alert_low());
        assert_eq!(tmp.get_temperature_msb().unwrap(), 45);
        assert!(!device.lock().alert_low());
    }
}

#[cfg(feature = "async")]
mod driver_async {
    use embassy_futures::block_on;

    use super::*;
    use crate::{AlertFunction, ConversionRate, PowerMode, Tmp1075 as Driver};

    #[test]
    fn reads_the_temperature() {
        let mut device = at(41.5);
        block_on(async {
            let mut tmp = Driver::new(Controller::new(0x48, &mut device));
            assert_eq!(tmp.get_temperature_raw().await.unwrap(), 0x2980);
            assert_eq!(tmp.get_temperature_float().await.unwrap(), 41.5);
            assert_eq!(tmp.get_temperature_msb().await.unwrap(), 41);
            assert_eq!(tmp.get_device_id().await.unwrap(), 0x7500);
        });
    }

    #[test]
    fn configures_the_device() {
        let device = Shared::new(Tmp1075::new());
        block_on(async {
            let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
            tmp.set_conversion_rate(ConversionRate::Rate220ms)
                .await
                .unwrap();
            tmp.set_alert_function(AlertFunction::InterruptMode)
                .await
                .unwrap();
            assert_eq!(device.lock().register(CFGR), 0x62FF);
            tmp.set_low_limit_msb(-10).await.unwrap();
            tmp.set_high_limit_msb(90).await.unwrap();
            assert_eq!(device.lock().register(LLIM), 0xF600);
            assert_eq!(device.lock().register(HLIM), 0x5A00);
        });
    }

    #[test]
    fn measures_once_in_shutdown() {
        let device = Shared::new(Tmp1075::new());
        block_on(async {
            let mut tmp = Driver::new(Controller::new(0x48, device.clone()));
            tmp.set_power_mode(PowerMode::Shutdown).await.unwrap();
            device.lock().set_temperature(60.0);
            tmp.trigger_one_shot_measurement().await.unwrap();
            device.lock().advance(5_500_000);
            assert_eq!(tmp.get_temperature_float().await.unwrap(), 60.0);
        });
    }
}
