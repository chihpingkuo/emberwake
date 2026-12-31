use std::fmt;
use std::io::{self, Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

/// Default Windows serial port for the Kapok 501 USB-RS485 interface.
pub const DEFAULT_PORT_NAME: &str = "COM3";

/// Serial parameters from `doc/kapok_501_modbus_specs.txt`: 9600, 8, N, 1.
pub const BAUD_RATE: u32 = 9600;

/// Default polling cadence in the `Connected` and `Recording` states (2 seconds).
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Default polling cadence in seconds.
pub const DEFAULT_POLL_INTERVAL_SECS: f64 = 2.0;

/// Minimum supported customizable polling interval in seconds.
pub const MIN_POLL_INTERVAL_SECS: f64 = 0.5;

/// Maximum supported customizable polling interval in seconds.
pub const MAX_POLL_INTERVAL_SECS: f64 = 60.0;

/// Modbus function code 03H: Read Holding Registers.
pub const FUNCTION_READ_HOLDING_REGISTERS: u8 = 0x03;

/// Delta DTA/DTB Channel 1 Process Value (PV) holding register: 18176 (0x4700).
pub const PV_REGISTER_ADDRESS: u16 = 18176;

/// Number of 16-bit registers read per temperature channel.
pub const PV_REGISTER_QUANTITY: u16 = 1;

/// Delta DTA/DTB PV resolution is 0.1 degree (`divider = 1/10`).
pub const PV_DIVIDER: f64 = 10.0;

/// Slave IDs on the Kapok 501 RS-485 bus (`doc/kapok_501_modbus_specs.txt`).
pub const SLAVE_ID_ET: u8 = 1;
pub const SLAVE_ID_BT: u8 = 2;
pub const SLAVE_ID_INLET: u8 = 3;

/// Hard deadline per Modbus slave query (fits 3 queries well inside 2 seconds).
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Read slice timeout on the underlying OS serial port so deadlines stay exact.
const SERIAL_READ_SLICE_TIMEOUT: Duration = Duration::from_millis(50);

/// RS-485 half-duplex transceiver turnaround pause between consecutive slaves.
const INTER_FRAME_DELAY: Duration = Duration::from_millis(25);

/// Maximum buffered ASCII frame bytes before discarding malformed line noise.
const MAX_ASCII_FRAME_LEN: usize = 64;

/// The three thermocouple channels exposed by a Kapok 501 coffee roaster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KapokChannel {
    Et,
    Bt,
    Inlet,
}

impl KapokChannel {
    pub const ALL: [Self; 3] = [Self::Et, Self::Bt, Self::Inlet];
    pub const DISPLAY_ORDER: [Self; 3] = [Self::Bt, Self::Et, Self::Inlet];

    pub const fn slave_id(self) -> u8 {
        match self {
            Self::Et => SLAVE_ID_ET,
            Self::Bt => SLAVE_ID_BT,
            Self::Inlet => SLAVE_ID_INLET,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Et => "ET",
            Self::Bt => "BT",
            Self::Inlet => "Inlet",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Et => "Exhaust",
            Self::Bt => "Bean",
            Self::Inlet => "Inlet",
        }
    }
}

/// Errors that can occur during a Modbus ASCII transaction with a Delta DTB controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModbusError {
    PortOpen(String),
    Io { message: String, fatal: bool },
    Timeout,
    InvalidFrame(&'static str),
    LrcMismatch { expected: u8, actual: u8 },
    SlaveMismatch { expected: u8, actual: u8 },
    FunctionMismatch { expected: u8, actual: u8 },
    DeviceException(u8),
    SensorError(&'static str),
}

impl ModbusError {
    fn from_io(err: &io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Timeout,
            _ => Self::Io {
                message: err.to_string(),
                fatal: true,
            },
        }
    }

    fn is_fatal_port_error(&self) -> bool {
        matches!(self, Self::PortOpen(_) | Self::Io { fatal: true, .. })
    }
}

impl fmt::Display for ModbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortOpen(msg) => write!(f, "{msg}"),
            Self::Io { message, .. } => write!(f, "I/O error: {message}"),
            Self::Timeout => write!(f, "Timeout"),
            Self::InvalidFrame(reason) => write!(f, "Invalid frame: {reason}"),
            Self::LrcMismatch { expected, actual } => {
                write!(
                    f,
                    "LRC mismatch (expected {expected:02X}, got {actual:02X})"
                )
            }
            Self::SlaveMismatch { expected, actual } => {
                write!(f, "Slave ID mismatch (expected {expected}, got {actual})")
            }
            Self::FunctionMismatch { expected, actual } => {
                write!(
                    f,
                    "Function mismatch (expected {expected:02X}, got {actual:02X})"
                )
            }
            Self::DeviceException(code) => write!(f, "Modbus exception 0x{code:02X}"),
            Self::SensorError(status) => write!(f, "{status}"),
        }
    }
}

impl std::error::Error for ModbusError {}

/// One full 3-channel temperature poll across Slave IDs 1 (ET), 2 (BT), and 3 (Inlet).
#[derive(Debug, Clone, PartialEq)]
pub struct KapokSnapshot {
    pub et: Result<f64, String>,
    pub bt: Result<f64, String>,
    pub inlet: Result<f64, String>,
    pub port_error: Option<String>,
}

impl KapokSnapshot {
    pub fn port_failure(port_name: &str, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        let summary = format!("{port_name}: {reason}");
        Self {
            et: Err("Port unavailable".to_string()),
            bt: Err("Port unavailable".to_string()),
            inlet: Err("Port unavailable".to_string()),
            port_error: Some(summary),
        }
    }

    pub fn reading(&self, channel: KapokChannel) -> &Result<f64, String> {
        match channel {
            KapokChannel::Et => &self.et,
            KapokChannel::Bt => &self.bt,
            KapokChannel::Inlet => &self.inlet,
        }
    }
}

/// Computes the Modbus ASCII Longitudinal Redundancy Check (LRC):
/// two's complement of the 8-bit sum of all binary message bytes.
pub fn compute_lrc(data: &[u8]) -> u8 {
    let sum = data.iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    sum.wrapping_neg()
}

/// Encodes a Modbus ASCII function 03H (Read Holding Registers) request frame:
/// `:[ADDR:2][FUNC:2][REG:4][QTY:4][LRC:2]\r\n`.
pub fn encode_read_holding_register_request(slave_id: u8, register: u16, quantity: u16) -> Vec<u8> {
    let reg_bytes = register.to_be_bytes();
    let qty_bytes = quantity.to_be_bytes();
    let pdu = [
        slave_id,
        FUNCTION_READ_HOLDING_REGISTERS,
        reg_bytes[0],
        reg_bytes[1],
        qty_bytes[0],
        qty_bytes[1],
    ];
    let lrc = compute_lrc(&pdu);

    format!(
        ":{:02X}{:02X}{:04X}{:04X}{:02X}\r\n",
        slave_id, FUNCTION_READ_HOLDING_REGISTERS, register, quantity, lrc
    )
    .into_bytes()
}

/// Encodes the exact Kapok 501 PV request for a given channel (`register = 18176`, `quantity = 1`).
pub fn encode_channel_request(channel: KapokChannel) -> Vec<u8> {
    encode_read_holding_register_request(
        channel.slave_id(),
        PV_REGISTER_ADDRESS,
        PV_REGISTER_QUANTITY,
    )
}

/// Decodes a Modbus ASCII Read Holding Register response frame and converts the
/// Delta DTA/DTB PV register into degrees (`divider = 1/10`), checking LRC and
/// Delta DTB hardware status codes (`0x8002..=0x8007`).
pub fn decode_temperature_response(
    frame: &[u8],
    expected_slave_id: u8,
) -> Result<f64, ModbusError> {
    let Some(start_idx) = frame.iter().rposition(|&b| b == b':') else {
        return Err(ModbusError::InvalidFrame("missing ':' start delimiter"));
    };
    let frame = &frame[start_idx..];

    let hex_body = frame
        .strip_prefix(b":")
        .and_then(|rest| rest.strip_suffix(b"\r\n"))
        .ok_or(ModbusError::InvalidFrame("missing CRLF frame terminator"))?;

    let (pairs, remainder) = hex_body.as_chunks::<2>();
    if pairs.is_empty() || !remainder.is_empty() {
        return Err(ModbusError::InvalidFrame("odd or empty hex payload"));
    }

    let mut decoded = Vec::with_capacity(pairs.len());
    for &[hi_byte, lo_byte] in pairs {
        let hi = decode_hex_nibble(hi_byte)
            .ok_or(ModbusError::InvalidFrame("non-hex character in payload"))?;
        let lo = decode_hex_nibble(lo_byte)
            .ok_or(ModbusError::InvalidFrame("non-hex character in payload"))?;
        decoded.push((hi << 4) | lo);
    }

    // Minimum Modbus response with LRC is [slave, func, code_or_len, lrc] = 4 bytes.
    if decoded.len() < 4 {
        return Err(ModbusError::InvalidFrame("payload too short"));
    }

    let (&actual_lrc, message) = decoded
        .split_last()
        .expect("decoded length checked to be at least 4");
    let expected_lrc = compute_lrc(message);
    if actual_lrc != expected_lrc {
        return Err(ModbusError::LrcMismatch {
            expected: expected_lrc,
            actual: actual_lrc,
        });
    }

    let slave_id = message[0];
    if slave_id != expected_slave_id {
        return Err(ModbusError::SlaveMismatch {
            expected: expected_slave_id,
            actual: slave_id,
        });
    }

    let function = message[1];
    if function == (FUNCTION_READ_HOLDING_REGISTERS | 0x80) {
        return Err(ModbusError::DeviceException(message[2]));
    }
    if function != FUNCTION_READ_HOLDING_REGISTERS {
        return Err(ModbusError::FunctionMismatch {
            expected: FUNCTION_READ_HOLDING_REGISTERS,
            actual: function,
        });
    }

    let byte_count = message[2];
    if byte_count != 2 || message.len() != 5 {
        return Err(ModbusError::InvalidFrame(
            "expected 2 register bytes for quantity 1",
        ));
    }

    let raw_word = u16::from_be_bytes([message[3], message[4]]);
    decode_delta_dtb_pv(raw_word)
}

/// Converts a raw 16-bit Delta DTA/DTB PV word (`1000H` / `4700H`) into degrees,
/// mapping documented Delta DTB error status words (`DELTA_IA-TC_DTB_OM_EN_20201202.pdf`,
/// pages 8-9 & 13) to descriptive errors.
pub fn decode_delta_dtb_pv(raw_word: u16) -> Result<f64, ModbusError> {
    match raw_word {
        0x8002 => Err(ModbusError::SensorError("Initializing")),
        0x8003 => Err(ModbusError::SensorError("No sensor")),
        0x8004 => Err(ModbusError::SensorError("Input error")),
        0x8006 => Err(ModbusError::SensorError("ADC error")),
        0x8007 => Err(ModbusError::SensorError("Memory error")),
        word => Ok(f64::from(word as i16) / PV_DIVIDER),
    }
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Reads a single Modbus ASCII frame (`:...CRLF`) from `reader` before `deadline`.
/// Any leading bytes prior to `:` are ignored, and any fresh `:` resets the frame buffer.
pub fn read_ascii_frame<R: Read + ?Sized>(
    reader: &mut R,
    deadline: Instant,
) -> Result<Vec<u8>, ModbusError> {
    let mut frame = Vec::with_capacity(16);
    let mut in_frame = false;
    let mut one = [0u8; 1];

    loop {
        if Instant::now() >= deadline {
            return Err(ModbusError::Timeout);
        }

        match reader.read(&mut one) {
            Ok(0) => return Err(ModbusError::Timeout),
            Ok(_) => {
                let byte = one[0];
                if byte == b':' {
                    frame.clear();
                    frame.push(b':');
                    in_frame = true;
                } else if in_frame {
                    frame.push(byte);
                    if frame.ends_with(b"\r\n") {
                        return Ok(frame);
                    }
                    if frame.len() > MAX_ASCII_FRAME_LEN {
                        frame.clear();
                        in_frame = false;
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(ModbusError::Timeout);
                }
            }
            Err(err) => return Err(ModbusError::from_io(&err)),
        }
    }
}

/// Sends a Modbus ASCII request for `channel` over `stream` and reads the matching response.
pub fn query_channel_on_stream<S: Read + Write + ?Sized>(
    stream: &mut S,
    channel: KapokChannel,
    timeout: Duration,
) -> Result<f64, ModbusError> {
    let request = encode_channel_request(channel);
    stream
        .write_all(&request)
        .map_err(|err| ModbusError::from_io(&err))?;
    stream.flush().map_err(|err| ModbusError::from_io(&err))?;

    let deadline = Instant::now() + timeout;
    loop {
        let frame = read_ascii_frame(stream, deadline)?;
        match decode_temperature_response(&frame, channel.slave_id()) {
            // Ignore late frames belonging to a previous slave ID while time remains.
            Err(ModbusError::SlaveMismatch { .. }) if Instant::now() < deadline => continue,
            other => return other,
        }
    }
}

/// Abstraction over the 3-channel Kapok 501 temperature source for serial hardware and tests.
pub trait TemperatureSource: Send {
    fn read_temperatures(&mut self) -> KapokSnapshot;
    fn close(&mut self);

    #[cfg(test)]
    fn simulated_read_delay(&mut self) -> Duration {
        Duration::ZERO
    }
}

/// Production Kapok 501 serial reader using `COM3` at 9600, 8, N, 1 (Modbus ASCII).
pub struct KapokSerialReader {
    port_name: String,
    port: Option<Box<dyn SerialPort>>,
}

impl KapokSerialReader {
    pub fn new(port_name: impl Into<String>) -> Self {
        Self {
            port_name: port_name.into(),
            port: None,
        }
    }

    pub fn com3() -> Self {
        Self::new(DEFAULT_PORT_NAME)
    }

    fn ensure_open(&mut self) -> Result<&mut dyn SerialPort, ModbusError> {
        if self.port.is_none() {
            let opened = serialport::new(&self.port_name, BAUD_RATE)
                .data_bits(DataBits::Eight)
                .parity(Parity::None)
                .stop_bits(StopBits::One)
                .flow_control(FlowControl::None)
                .timeout(SERIAL_READ_SLICE_TIMEOUT)
                .open()
                .map_err(|err| ModbusError::PortOpen(err.to_string()))?;
            self.port = Some(opened);
        }

        Ok(self.port.as_deref_mut().expect("serial port initialized"))
    }

    fn poll_single_channel(&mut self, channel: KapokChannel) -> Result<f64, ModbusError> {
        let port = self.ensure_open()?;
        let _ = port.clear(ClearBuffer::Input);
        query_channel_on_stream(&mut *port, channel, REQUEST_TIMEOUT)
    }
}

impl TemperatureSource for KapokSerialReader {
    fn read_temperatures(&mut self) -> KapokSnapshot {
        if let Err(ModbusError::PortOpen(reason)) = self.ensure_open() {
            return KapokSnapshot::port_failure(&self.port_name, reason);
        }

        let mut results: [Result<f64, String>; 3] = [
            Err("Not polled".to_string()),
            Err("Not polled".to_string()),
            Err("Not polled".to_string()),
        ];
        let mut fatal_port_error: Option<String> = None;

        for (idx, channel) in KapokChannel::ALL.into_iter().enumerate() {
            if idx > 0 {
                thread::sleep(INTER_FRAME_DELAY);
            }

            match self.poll_single_channel(channel) {
                Ok(temp) => {
                    results[idx] = Ok(temp);
                }
                Err(err) => {
                    let is_fatal = err.is_fatal_port_error();
                    let msg = err.to_string();
                    results[idx] = Err(msg.clone());
                    if is_fatal {
                        // Drop the broken handle so the next 3-second poll reconnects cleanly.
                        self.port = None;
                        fatal_port_error = Some(format!("{}: {msg}", self.port_name));
                        for remaining in &mut results[(idx + 1)..] {
                            *remaining = Err("Port disconnected".to_string());
                        }
                        break;
                    }
                }
            }
        }

        let [et, bt, inlet] = results;
        KapokSnapshot {
            et,
            bt,
            inlet,
            port_error: fatal_port_error,
        }
    }

    fn close(&mut self) {
        self.port = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn build_response_frame(slave_id: u8, raw_word: u16) -> Vec<u8> {
        let [hi, lo] = raw_word.to_be_bytes();
        let pdu = [slave_id, FUNCTION_READ_HOLDING_REGISTERS, 0x02, hi, lo];
        let lrc = compute_lrc(&pdu);
        format!(
            ":{:02X}{:02X}02{:04X}{:02X}\r\n",
            slave_id, FUNCTION_READ_HOLDING_REGISTERS, raw_word, lrc
        )
        .into_bytes()
    }

    #[test]
    fn computes_lrc_matching_kapok_and_delta_dtb_specs() {
        // Spec request example: 01 03 47 00 00 01 -> LRC B4
        assert_eq!(compute_lrc(&[0x01, 0x03, 0x47, 0x00, 0x00, 0x01]), 0xB4);
        // Spec response example: 01 03 02 01 1D -> LRC DC
        assert_eq!(compute_lrc(&[0x01, 0x03, 0x02, 0x01, 0x1D]), 0xDC);
        // Delta DTB manual (p. 11) example: 01 03 10 00 00 02 -> LRC EA
        assert_eq!(compute_lrc(&[0x01, 0x03, 0x10, 0x00, 0x00, 0x02]), 0xEA);
    }

    #[test]
    fn encodes_exact_kapok_501_request_frames_for_all_three_channels() {
        let expected_et: &[u8] = &[
            0x3a, 0x30, 0x31, 0x30, 0x33, 0x34, 0x37, 0x30, 0x30, 0x30, 0x30, 0x30, 0x31, 0x42,
            0x34, 0x0d, 0x0a,
        ];
        assert_eq!(encode_channel_request(KapokChannel::Et), expected_et);
        assert_eq!(
            encode_channel_request(KapokChannel::Et),
            b":010347000001B4\r\n"
        );
        assert_eq!(
            encode_channel_request(KapokChannel::Bt),
            b":020347000001B3\r\n"
        );
        assert_eq!(
            encode_channel_request(KapokChannel::Inlet),
            b":030347000001B2\r\n"
        );
    }

    #[test]
    fn decodes_kapok_501_spec_response_frame() {
        let spec_response: &[u8] = &[
            0x3a, 0x30, 0x31, 0x30, 0x33, 0x30, 0x32, 0x30, 0x31, 0x31, 0x44, 0x44, 0x43, 0x0d,
            0x0a,
        ];
        let temp = decode_temperature_response(spec_response, SLAVE_ID_ET).unwrap();
        assert!((temp - 28.5).abs() < f64::EPSILON);
    }

    #[test]
    fn decodes_roasting_and_negative_temperatures_and_delta_dtb_error_codes() {
        // 215.7 °C -> 2157 (0x086D)
        let bt_frame = build_response_frame(SLAVE_ID_BT, 2157);
        assert_eq!(
            decode_temperature_response(&bt_frame, SLAVE_ID_BT),
            Ok(215.7)
        );

        // -12.5 °C -> -125 in i16 two's complement
        let subzero_word = (-125i16) as u16;
        let inlet_frame = build_response_frame(SLAVE_ID_INLET, subzero_word);
        assert_eq!(
            decode_temperature_response(&inlet_frame, SLAVE_ID_INLET),
            Ok(-12.5)
        );

        // Delta DTB error status codes on PV register (1000H / 4700H)
        for (word, expected_msg) in [
            (0x8002, "Initializing"),
            (0x8003, "No sensor"),
            (0x8004, "Input error"),
            (0x8006, "ADC error"),
            (0x8007, "Memory error"),
        ] {
            let err_frame = build_response_frame(SLAVE_ID_ET, word);
            assert_eq!(
                decode_temperature_response(&err_frame, SLAVE_ID_ET),
                Err(ModbusError::SensorError(expected_msg))
            );
        }
    }

    #[test]
    fn rejects_corrupted_lrc_slave_mismatch_and_modbus_exception() {
        // Bad LRC (last hex byte altered from DC to DD)
        assert!(matches!(
            decode_temperature_response(b":010302011DDD\r\n", SLAVE_ID_ET),
            Err(ModbusError::LrcMismatch {
                expected: 0xDC,
                actual: 0xDD
            })
        ));

        // Valid Slave 1 frame received when expecting Slave 2
        assert_eq!(
            decode_temperature_response(b":010302011DDC\r\n", SLAVE_ID_BT),
            Err(ModbusError::SlaveMismatch {
                expected: SLAVE_ID_BT,
                actual: SLAVE_ID_ET,
            })
        );

        // Modbus exception response: slave 03, func 83, exception code 02 (Illegal Data Address)
        let exc_lrc = compute_lrc(&[0x03, 0x83, 0x02]);
        let exc_frame = format!(":038302{exc_lrc:02X}\r\n").into_bytes();
        assert_eq!(
            decode_temperature_response(&exc_frame, SLAVE_ID_INLET),
            Err(ModbusError::DeviceException(0x02))
        );
    }

    struct MockDuplexStream {
        rx: VecDeque<u8>,
        tx: Vec<u8>,
    }

    impl MockDuplexStream {
        fn new(rx_bytes: &[u8]) -> Self {
            Self {
                rx: rx_bytes.iter().copied().collect(),
                tx: Vec::new(),
            }
        }
    }

    impl Read for MockDuplexStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            match self.rx.pop_front() {
                Some(b) => {
                    buf[0] = b;
                    Ok(1)
                }
                None => Err(io::Error::new(io::ErrorKind::TimedOut, "no more bytes")),
            }
        }
    }

    impl Write for MockDuplexStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn stream_query_resynchronizes_after_noise_and_skips_stale_slave_reply() {
        // Simulate RS-485 bus noise + interrupted partial frame + delayed Slave 1 frame
        // followed by the actual Slave 2 (BT = 198.4 °C -> 1984) response.
        let mut wire_input = Vec::new();
        wire_input.extend_from_slice(b"\xff\x00:0203BROKEN");
        wire_input.extend_from_slice(&build_response_frame(SLAVE_ID_ET, 285));
        wire_input.extend_from_slice(&build_response_frame(SLAVE_ID_BT, 1984));

        let mut stream = MockDuplexStream::new(&wire_input);
        let bt = query_channel_on_stream(&mut stream, KapokChannel::Bt, Duration::from_millis(200))
            .unwrap();

        assert_eq!(stream.tx, b":020347000001B3\r\n");
        assert!((bt - 198.4).abs() < f64::EPSILON);
    }
}
