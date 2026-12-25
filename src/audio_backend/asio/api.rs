//! The driver interface by hand: the C layouts and the vtable (from Steinberg's `asio.h` and
//! `iasiodrv.h`, under their GPL-3.0 option), and [`Driver`], one created driver. Nothing here
//! touches COM or a window, so the tests drive all of it with a fake vtable.

use std::ffi::{c_char, c_void, CStr};
use std::ptr::null_mut;
use std::time::Duration;

use super::callbacks::Slot;
use super::driver_thread::HiddenWindow;

pub type Long = i32;
pub type AsioError = i32;
pub type This = *mut c_void;

pub const OK: AsioError = 0;
/// `AsioTimeInfo::flags`: the sample position is valid.
pub const SAMPLE_POSITION_VALID: u32 = 2;
/// The rate a driver that reports none is set to.
const DEFAULT_RATE: f64 = 48_000.0;

#[repr(C, packed(4))]
pub struct BufferInfo {
    pub is_input: Long,
    pub channel: Long,
    pub halves: [*mut c_void; 2],
}

#[repr(C, packed(4))]
pub struct ChannelInfo {
    pub channel: Long,
    pub is_input: Long,
    pub is_active: Long,
    pub group: Long,
    pub sample_type: Long,
    pub name: [u8; 32],
}

/// A 64-bit count as the interface passes it: high word first.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HiLo {
    pub hi: u32,
    pub lo: u32,
}

#[repr(C, packed(4))]
pub struct TimeInfo {
    pub speed: f64,
    pub system_time: HiLo,
    pub sample_position: HiLo,
    pub sample_rate: f64,
    pub flags: u32,
    pub reserved: [u8; 12],
}

/// The driver's own block, only ever seen behind its pointer: a time code follows, never read.
#[repr(C, packed(4))]
pub struct Time {
    pub reserved: [Long; 4],
    pub time_info: TimeInfo,
}

#[repr(C, packed(4))]
pub struct Callbacks {
    pub buffer_switch: unsafe extern "system" fn(Long, Long),
    pub sample_rate_did_change: unsafe extern "system" fn(f64),
    pub asio_message: unsafe extern "system" fn(Long, Long, *mut c_void, *mut f64) -> Long,
    pub buffer_switch_time_info: unsafe extern "system" fn(*mut Time, Long, Long) -> *mut Time,
}

/// A slot this app never calls.
pub type Unused = usize;

#[repr(C)]
pub struct Vtable {
    /// Never called: Realtek's driver crashes when asked for `IUnknown`.
    pub query_interface: Unused,
    pub add_ref: Unused,
    pub release: unsafe extern "system" fn(This) -> u32,
    pub init: unsafe extern "system" fn(This, *mut c_void) -> Long,
    pub get_driver_name: Unused,
    pub get_driver_version: Unused,
    pub get_error_message: unsafe extern "system" fn(This, *mut c_char),
    pub start: unsafe extern "system" fn(This) -> AsioError,
    pub stop: unsafe extern "system" fn(This) -> AsioError,
    pub get_channels: unsafe extern "system" fn(This, *mut Long, *mut Long) -> AsioError,
    pub get_latencies: unsafe extern "system" fn(This, *mut Long, *mut Long) -> AsioError,
    pub get_buffer_size:
        unsafe extern "system" fn(This, *mut Long, *mut Long, *mut Long, *mut Long) -> AsioError,
    pub can_sample_rate: unsafe extern "system" fn(This, f64) -> AsioError,
    pub get_sample_rate: unsafe extern "system" fn(This, *mut f64) -> AsioError,
    pub set_sample_rate: unsafe extern "system" fn(This, f64) -> AsioError,
    pub get_clock_sources: Unused,
    pub set_clock_source: Unused,
    pub get_sample_position: Unused,
    pub get_channel_info: unsafe extern "system" fn(This, *mut ChannelInfo) -> AsioError,
    pub create_buffers:
        unsafe extern "system" fn(This, *mut BufferInfo, Long, Long, *const Callbacks) -> AsioError,
    pub dispose_buffers: unsafe extern "system" fn(This) -> AsioError,
    pub control_panel: Unused,
    pub future: Unused,
    pub output_ready: unsafe extern "system" fn(This) -> AsioError,
}

/// Why a driver could not be used.
#[derive(Clone, Copy, Debug)]
pub enum DriverError {
    /// The driver's or the system's error number.
    Code(i32),
    SampleType(Long),
    /// Our own reason; the driver gave no number.
    Own(&'static str),
}

impl DriverError {
    pub fn text(self, name: &str) -> String {
        match self {
            Self::Code(n) => format!("{name} could not be opened (error {n})."),
            Self::Own(reason) => format!("{name} could not be opened ({reason})."),
            Self::SampleType(n) => {
                format!("{name} uses a sample format Slimphonic cannot play (type {n}).")
            }
        }
    }
}

/// An error code as a result; the log names the call, which the user's text does not.
fn check(call: &str, code: AsioError) -> Result<(), DriverError> {
    if code == OK {
        return Ok(());
    }
    eprintln!("Audio driver: {call} returned {code}");
    Err(DriverError::Code(code))
}

/// The sample formats this app writes, all little-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    Int16,
    /// Three bytes a sample.
    Int24,
    Int32,
    Float32,
}

impl SampleType {
    fn from_code(code: Long) -> Result<Self, DriverError> {
        match code {
            16 => Ok(Self::Int16),
            17 => Ok(Self::Int24),
            18 => Ok(Self::Int32),
            19 => Ok(Self::Float32),
            _ => Err(DriverError::SampleType(code)),
        }
    }

    pub fn bytes(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
        }
    }
}

/// The buffer sizes a driver allows, in frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BufferSizes {
    pub min: Long,
    pub max: Long,
    pub preferred: Long,
    /// 0: only the three above; negative: powers of two.
    pub step: Long,
}

impl BufferSizes {
    /// The allowed size nearest to `frames`, the larger of two as near.
    pub fn snap(&self, frames: u32) -> u32 {
        let (min, max) = (self.min.max(1), self.max.max(self.min).max(1));
        let asked = (frames.min(Long::MAX as u32) as Long).clamp(min, max);
        let below = |step| asked - (asked - min) % step;
        let mut sizes: Vec<Long> = match self.step {
            0 => vec![min, max],
            ..0 => (0..31).map(|n| 1 << n).collect(),
            step => vec![below(step), below(step).saturating_add(step)],
        };
        sizes.retain(|n| (min..=max).contains(n));
        sizes.push(self.preferred);
        let nearest = |&n: &Long| (n.abs_diff(asked), std::cmp::Reverse(n));
        sizes.into_iter().min_by_key(nearest).unwrap_or_default() as u32
    }
}

/// What a driver says about itself once its rate is set.
pub struct Prepared {
    pub sample_rate: u32,
    /// The well-known rates the driver takes.
    pub rates: Vec<u32>,
    pub sizes: BufferSizes,
    /// The first two output channels (one, when the driver has one).
    pub outputs: Vec<SampleType>,
}

/// One output channel's two buffers; some drivers give one address for both.
pub struct OutputChannel {
    pub halves: [*mut u8; 2],
    pub sample_type: SampleType,
}

/// What the buffer callback works on.
pub struct Buffers {
    pub outputs: Vec<OutputChannel>,
    /// The driver and its `outputReady`, when it wants that called after every block.
    pub ready: Option<(This, unsafe extern "system" fn(This) -> AsioError)>,
}

// SAFETY: the addresses are the driver's; they stay valid on any thread until its buffers are
// disposed of, which happens after the callbacks have ended.
unsafe impl Send for Buffers {}

/// A created driver, not initialised yet, and the window it is given, which outlives it. The
/// one reference to the driver.
pub struct Instance {
    pub ptr: This,
    pub window: HiddenWindow,
}

/// One driver on its own thread: every method runs there. Dropping it stops and releases it.
pub struct Driver {
    instance: Instance,
    running: bool,
    /// The callbacks its buffers were made with; `None` without buffers.
    slot: Option<&'static Slot>,
}

impl Driver {
    /// Initialises `instance`; the driver's own message about a failure goes to the log.
    pub fn init(instance: Instance) -> Result<Self, DriverError> {
        let driver = Self {
            instance,
            running: false,
            slot: None,
        };
        let this = driver.instance.ptr;
        // SAFETY: here and in every call below: a live driver, on its own thread, with
        // out-pointers that are valid for the call. `init` answers a boolean, not an error code.
        let answer = unsafe { (driver.vtable().init)(this, driver.instance.window.0) };
        if answer != 0 {
            return Ok(driver);
        }
        let mut text = [0u8; 512];
        unsafe { (driver.vtable().get_error_message)(this, text.as_mut_ptr().cast()) };
        let text = CStr::from_bytes_until_nul(&text).unwrap_or_default();
        eprintln!("Audio driver: init failed: {}", text.to_string_lossy());
        Err(DriverError::Code(answer))
    }

    fn vtable(&self) -> &Vtable {
        // SAFETY: an interface pointer points at its vtable pointer; the object lives until
        // `drop` releases it.
        unsafe { &**self.instance.ptr.cast::<*const Vtable>() }
    }

    /// 0 when the driver knows none (some then also return an error).
    fn sample_rate(&self) -> f64 {
        let mut rate = 0.0;
        unsafe { (self.vtable().get_sample_rate)(self.instance.ptr, &mut rate) };
        rate
    }

    fn takes_rate(&self, rate: u32) -> bool {
        unsafe { (self.vtable().can_sample_rate)(self.instance.ptr, f64::from(rate)) == OK }
    }

    /// Sets `rate` when the driver takes it, else keeps the driver's own (0 asks for that), and
    /// then reads the rest: a new rate can change the buffer sizes.
    pub fn prepare(&mut self, rate: u32) -> Result<Prepared, DriverError> {
        let (this, v) = (self.instance.ptr, self.vtable());
        let (mut inputs, mut count) = (0, 0);
        check("getChannels", unsafe {
            (v.get_channels)(this, &mut inputs, &mut count)
        })?;
        if count < 1 {
            return Err(DriverError::Own("no outputs"));
        }
        let current = self.sample_rate();
        let wanted = if rate > 0 && self.takes_rate(rate) {
            f64::from(rate)
        } else if current > 0.0 {
            current
        } else {
            DEFAULT_RATE
        };
        if wanted != current {
            let set = check("setSampleRate", unsafe {
                (v.set_sample_rate)(this, wanted)
            });
            // A driver that refuses but has a rate (an external clock) runs at its own.
            if self.sample_rate() <= 0.0 {
                set?;
                return Err(DriverError::Own("no usable sample rate"));
            }
        }
        let sample_rate = self.sample_rate().round() as u32;
        let outputs = (0..count.min(2))
            .map(|channel| {
                let mut info = ChannelInfo {
                    channel,
                    is_input: 0,
                    is_active: 0,
                    group: 0,
                    sample_type: 0,
                    name: [0; 32],
                };
                check("getChannelInfo", unsafe {
                    (v.get_channel_info)(this, &mut info)
                })?;
                SampleType::from_code(info.sample_type)
            })
            .collect::<Result<_, _>>()?;
        let mut sizes = BufferSizes::default();
        check("getBufferSize", unsafe {
            (v.get_buffer_size)(
                this,
                &mut sizes.min,
                &mut sizes.max,
                &mut sizes.preferred,
                &mut sizes.step,
            )
        })?;
        if sizes.preferred < 1 {
            return Err(DriverError::Own("no usable buffer size"));
        }
        let mut ranges: Vec<_> = crate::audio::KNOWN_SAMPLE_RATES
            .into_iter()
            .filter(|&r| self.takes_rate(r))
            .map(|r| (r, r))
            .collect();
        ranges.push((sample_rate, sample_rate));
        Ok(Prepared {
            sample_rate,
            rates: crate::audio_backend::known_rates_in_ranges(&ranges),
            sizes,
            outputs,
        })
    }

    /// Makes the buffers of the first `types.len()` outputs.
    pub fn create_buffers(
        &mut self,
        types: &[SampleType],
        frames: u32,
        slot: &'static Slot,
    ) -> Result<Buffers, DriverError> {
        let this = self.instance.ptr;
        let mut infos: Vec<BufferInfo> = (0..types.len())
            .map(|channel| BufferInfo {
                is_input: 0,
                channel: channel as Long,
                halves: [null_mut(); 2],
            })
            .collect();
        check("createBuffers", unsafe {
            (self.vtable().create_buffers)(
                this,
                infos.as_mut_ptr(),
                infos.len() as Long,
                frames as Long,
                &slot.callbacks,
            )
        })?;
        self.slot = Some(slot);
        let mut outputs = Vec::new();
        for (info, &sample_type) in infos.iter().zip(types) {
            let halves = { info.halves }.map(|half| half.cast::<u8>());
            if halves.iter().any(|half| half.is_null()) {
                return Err(DriverError::Own("no usable buffer size"));
            }
            outputs.push(OutputChannel {
                halves,
                sample_type,
            });
        }
        // Asked once here: "not present" (the usual answer) means never call it.
        let call = self.vtable().output_ready;
        let ready = (unsafe { call(this) } == OK).then_some((this, call));
        Ok(Buffers { outputs, ready })
    }

    /// From a buffer callback until its block is heard, in frames. Some drivers know it only
    /// once their buffers exist or they run.
    pub fn output_latency(&self) -> Option<u32> {
        let (mut input, mut output) = (0, 0);
        let code =
            unsafe { (self.vtable().get_latencies)(self.instance.ptr, &mut input, &mut output) };
        (code == OK).then(|| output.max(0) as u32)
    }

    pub fn start(&mut self) -> Result<(), DriverError> {
        // Set first, so a driver that fails half way is stopped all the same.
        self.running = true;
        check("start", unsafe { (self.vtable().start)(self.instance.ptr) })
    }

    /// An error is only logged: the caller takes the stream away from the callbacks regardless.
    pub fn stop(&mut self) {
        if std::mem::take(&mut self.running) {
            let _ = check("stop", unsafe { (self.vtable().stop)(self.instance.ptr) });
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
        if let Some(slot) = self.slot {
            // A callback that is still inside writes into the buffers and calls the driver: with
            // one that never leaves, this abandoned thread keeps both for good.
            while !slot.detach(Duration::from_secs(1)) {}
            unsafe { (self.vtable().dispose_buffers)(self.instance.ptr) };
        }
        unsafe { (self.vtable().release)(self.instance.ptr) };
    }
}
