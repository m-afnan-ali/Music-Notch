//! What the visualizer and the screen glow know about the sound.
//!
//! The visualizer uses the endpoint peak meter that Windows already maintains
//! for the volume mixer (`IAudioMeterInformation`): reading it is a single cheap
//! call, and we only call it while something is animating.
//!
//! The screen glow, while it follows music, also has to tell bass from voice.
//! `Ears` then listens to what the PC plays. Each bit of sound is boiled down to
//! six loudness numbers on the spot and forgotten: nothing is kept, saved or
//! sent, and the microphone is never touched.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use windows::{
    core::PWSTR,
    Win32::Media::Audio::Endpoints::IAudioMeterInformation,
    Win32::Media::Audio::{
        eMultimedia, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
    },
    Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    },
};

use crate::anim::{clamp01, lerp};

/// Follows how strong one part of the music is, compared to its own loudest
/// moments lately. It rises with a hit and sinks softly: it breathes with the song, and a soft
/// passage or a weaker hit stays smaller than a strong one.
#[derive(Clone, Copy, Default)]
pub struct Follower {
    loud: f32,
    /// How strong it has been over the last seconds.
    usual: f32,
    first: f32,
    value: f32,
}

impl Follower {
    /// Without music: eases to a value on its own.
    pub fn rest(&mut self, to: f32, dt: f32) -> f32 {
        self.value = lerp(self.value, to, 1.0 - (-dt / 0.9).exp());
        self.first = self.value;
        self.value
    }

    pub fn step(&mut self, peak: f32, dt: f32) -> f32 {
        self.loud = peak.max(self.loud * (1.0 - dt / 9.0));
        let toward = |from: f32, to: f32, secs: f32| lerp(from, to, 1.0 - (-dt / secs).exp());
        let now = clamp01(peak / self.loud.max(0.004));
        self.usual = toward(self.usual, now, 3.0);
        // What is always there fades into the background, what comes and goes stands out.
        let floor = self.usual * 0.65;
        let to = clamp01((now - floor) / (1.0 - floor)).powf(1.2);
        // Softened a second time, just enough that a rise is no jump.
        self.first = toward(self.first, to, if to > self.first { 0.02 } else { 0.45 });
        self.value = toward(self.value, self.first, 0.055);
        self.value
    }
}

/// From the lowest bass to the highs, with voices and melodies between.
pub const BANDS: usize = 6;

/// One second-order filter (Butterworth).
#[derive(Clone, Copy, Default)]
struct Filter {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Filter {
    fn new(low: bool, hz: f32, rate: f32) -> Self {
        let w = std::f32::consts::TAU * (hz / rate).min(0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin * std::f32::consts::FRAC_1_SQRT_2;
        let side = if low { 1.0 - cos } else { 1.0 + cos } / 2.0;
        let mid = if low { 1.0 - cos } else { -1.0 - cos };
        let a0 = 1.0 + alpha;
        Filter { b: [side / a0, mid / a0, side / a0], a: [-2.0 * cos / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Splits sound into the bands and keeps only the loudest moment of each.
pub struct Splitter {
    filters: [[Filter; 3]; BANDS],
    pub loudest: [f32; BANDS],
}

impl Splitter {
    pub fn new(rate: f32) -> Self {
        let low = |hz| Filter::new(true, hz, rate);
        let high = |hz| Filter::new(false, hz, rate);
        Splitter {
            filters: [
                [low(75.0), low(75.0), high(25.0)],
                [high(95.0), low(200.0), low(200.0)],
                [high(230.0), high(230.0), low(500.0)],
                [high(600.0), high(600.0), low(1500.0)],
                [high(1900.0), high(1900.0), low(5000.0)],
                [high(6500.0), high(6500.0), high(6500.0)],
            ],
            loudest: [0.0; BANDS],
        }
    }

    pub fn hear(&mut self, x: f32) {
        // A broken sample must not stay in the filters.
        let x = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
        for (band, top) in self.filters.iter_mut().zip(&mut self.loudest) {
            *top = top.max(band.iter_mut().fold(x, |x, f| f.run(x)).abs());
        }
    }
}

#[derive(Default)]
struct Heard {
    /// The loudest moment of each band since last asked, as f32 bits.
    bands: [AtomicU32; BANDS],
    /// Whether listening works.
    works: AtomicBool,
    stop: AtomicBool,
}

/// Listens to what the PC plays, on its own thread, for as long as it exists.
pub struct Ears(Arc<Heard>);

impl Ears {
    pub fn open() -> Self {
        let heard = Arc::new(Heard::default());
        let h = heard.clone();
        let _ = std::thread::Builder::new().name("ears".into()).stack_size(128 * 1024).spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED);
            while !h.stop.load(Ordering::Acquire) {
                // Ends when the output device changes or goes away: start over.
                let _ = listen(&h);
                h.works.store(false, Ordering::Release);
                for _ in 0..10 {
                    if !h.stop.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            if com.is_ok() {
                CoUninitialize();
            }
        });
        Ears(heard)
    }

    /// The loudest moment of each band since the last call, or `None` while
    /// listening doesn't work.
    pub fn bands(&self) -> Option<[f32; BANDS]> {
        let bands = std::array::from_fn(|i| f32::from_bits(self.0.bands[i].swap(0, Ordering::AcqRel)));
        self.0.works.load(Ordering::Acquire).then_some(bands)
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Release);
    }
}

unsafe fn device_id(e: &IMMDeviceEnumerator) -> windows::core::Result<String> {
    let id: PWSTR = e.GetDefaultAudioEndpoint(eRender, eMultimedia)?.GetId()?;
    let s = id.to_string().unwrap_or_default();
    CoTaskMemFree(Some(id.0 as *const _));
    Ok(s)
}

/// Reads the default output until told to stop, or until that output changes.
unsafe fn listen(heard: &Heard) -> windows::core::Result<()> {
    let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let id = device_id(&e)?;
    let client: IAudioClient = e.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let f: WAVEFORMATEX = format.read_unaligned();
    // Windows mixes in 32-bit floats. "Extensible" formats say so further on.
    let kind = match f.wFormatTag {
        0xFFFE if f.cbSize >= 22 => (format as *const u8).add(24).cast::<u16>().read_unaligned(),
        t => t,
    };
    let (channels, rate) = (f.nChannels as usize, f.nSamplesPerSec);
    let fits = kind == 3 && f.wBitsPerSample == 32 && channels > 0 && f.nBlockAlign as usize == channels * 4;
    let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, format, None);
    CoTaskMemFree(Some(format as *const _));
    ready?;
    if !fits || rate == 0 {
        // Nothing we can read. Wait for another device rather than ask again and again.
        while !heard.stop.load(Ordering::Acquire) && device_id(&e)? == id {
            std::thread::sleep(Duration::from_millis(500));
        }
        return Ok(());
    }
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    heard.works.store(true, Ordering::Release);
    let mut split = Splitter::new(rate as f32);
    let mut checked = Instant::now();
    while !heard.stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(12));
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                let sound = std::slice::from_raw_parts(data as *const f32, frames as usize * channels);
                let used = channels.min(2);
                for frame in sound.chunks_exact(channels) {
                    split.hear(frame[..used].iter().sum::<f32>() / used as f32);
                }
            }
            capture.ReleaseBuffer(frames)?;
        }
        for (to, top) in heard.bands.iter().zip(&mut split.loudest) {
            let top = std::mem::take(top);
            // Both are positive, so their bits compare like the numbers.
            to.fetch_max(top.to_bits(), Ordering::AcqRel);
        }
        if checked.elapsed().as_secs() >= 2 {
            checked = Instant::now();
            if device_id(&e)? != id {
                break; // headphones plugged in, for example
            }
        }
    }
    client.Stop()
}

pub struct Meter {
    enumerator: Option<IMMDeviceEnumerator>,
    meter: Option<IAudioMeterInformation>,
    device: String,
    checked: Option<Instant>,
    // auto-gain envelope, so quiet and loud songs both fill the bars
    lo: f32,
    hi: f32,
    smooth: f32,
}

impl Meter {
    pub fn new() -> Self {
        Self { enumerator: None, meter: None, device: String::new(), checked: None, lo: 0.2, hi: 0.8, smooth: 0.0 }
    }

    /// Follows the default output device (headphones plugged in, etc.).
    fn refresh_device(&mut self) {
        if self.checked.is_some_and(|t| t.elapsed().as_secs() < 3) {
            return;
        }
        self.checked = Some(Instant::now());
        unsafe {
            if self.enumerator.is_none() {
                self.enumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
            }
            let Some(e) = &self.enumerator else { return };
            let Ok(dev) = e.GetDefaultAudioEndpoint(eRender, eMultimedia) else {
                self.meter = None;
                return;
            };
            let id = dev
                .GetId()
                .map(|p: PWSTR| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                })
                .unwrap_or_default();
            if id != self.device || self.meter.is_none() {
                self.meter = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok();
                self.device = id;
            }
        }
    }

    /// The output's peak right now, 0 to 1, or `None` if no meter.
    pub fn peak(&mut self) -> Option<f32> {
        self.refresh_device();
        unsafe { self.meter.as_ref()?.GetPeakValue().ok() }
    }

    /// Returns the current level in 0..1 (auto-gained), or `None` if no meter.
    pub fn level(&mut self) -> Option<f32> {
        let peak = self.peak()?;
        // dB scale feels far more musical than linear amplitude.
        let db = if peak > 1e-5 { 20.0 * peak.log10() } else { -90.0 };
        let raw = ((db + 42.0) / 42.0).clamp(0.0, 1.0);
        // Envelope followers: snap outward, relax inward slowly.
        if raw > self.hi {
            self.hi = raw
        } else {
            self.hi += (raw - self.hi) * 0.004
        }
        if raw < self.lo {
            self.lo = raw
        } else {
            self.lo += (raw - self.lo) * 0.002
        }
        let span = (self.hi - self.lo).max(0.18);
        let v = ((raw - self.lo) / span).clamp(0.0, 1.0);
        // Fast attack, softer release.
        let k = if v > self.smooth { 0.65 } else { 0.22 };
        self.smooth += (v - self.smooth) * k;
        Some(if raw <= 0.0 { 0.0 } else { self.smooth })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A follower's value over time, for `peak(t)`.
    fn follow(peak: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut f = Follower::default();
        (0..1200).map(|i| f.step(peak(i as f32 / 60.0), 1.0 / 60.0)).collect()
    }

    fn range(v: &[f32]) -> (f32, f32) {
        v.iter().fold((1.0, 0.0), |(a, b), v| (v.min(a), v.max(b)))
    }

    #[test]
    fn breathes_with_the_beat_at_any_volume() {
        let song = |t: f32| (-(t % 0.5) * 9.0).exp();
        for volume in [0.9, 0.05] {
            let v = follow(|t| song(t) * volume);
            let (lo, hi) = range(&v[600..]);
            assert!(hi - lo > 0.15 && hi > 0.4, "{lo} {hi}");
            // It answers a hit within an eighth of a second, yet without a jump.
            let beat = &v[1170..1200];
            let top = beat.iter().position(|x| *x == range(beat).1).unwrap();
            assert!(top <= 7, "{top}");
            assert!(v.windows(2).all(|w| (w[1] - w[0]).abs() < 0.18));
        }
    }

    #[test]
    fn a_weak_hit_stays_smaller_than_a_strong_one() {
        let v = follow(|t| (-(t % 1.0) * 6.0).exp() * if t as i32 % 2 == 0 { 0.8 } else { 0.3 });
        let (strong, weak) = (range(&v[1080..1140]).1, range(&v[1150..1200]).1);
        assert!(weak < strong * 0.75, "{weak} {strong}");
    }

    #[test]
    fn silence_stays_dark() {
        assert_eq!(range(&follow(|_| 0.0)), (0.0, 0.0));
        assert!(range(&follow(|_| 0.0001)).1 < 0.02);
    }

    #[test]
    fn tells_bass_from_voice_from_highs() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            for (hz, band) in [(45.0, 0), (140.0, 1), (340.0, 2), (950.0, 3), (3100.0, 4), (11_000.0, 5)] {
                let mut s = Splitter::new(rate);
                for i in 0..rate as usize / 4 {
                    if i == rate as usize / 8 {
                        s.loudest = [0.0; BANDS]; // after the start has settled
                    }
                    s.hear((i as f32 / rate * hz * std::f32::consts::TAU).sin());
                }
                for (b, v) in s.loudest.into_iter().enumerate() {
                    assert!(if b == band { v > 0.5 } else { v < 0.35 }, "{hz} Hz at {rate}: {:?}", s.loudest);
                }
            }
        }
    }

    #[test]
    fn broken_samples_do_not_stick() {
        let mut s = Splitter::new(48_000.0);
        [f32::NAN, f32::INFINITY, -1e30].into_iter().for_each(|x| s.hear(x));
        (0..48_000).for_each(|_| s.hear(0.0));
        s.loudest = [0.0; BANDS];
        s.hear(0.0);
        assert!(s.loudest.iter().all(|v| *v < 1e-3), "{:?}", s.loudest);
    }

    /// Run by hand: whether listening works on this PC, and what it costs.
    #[test]
    #[ignore]
    fn listens_on_this_pc() {
        let ears = Ears::open();
        std::thread::sleep(Duration::from_millis(1500));
        let heard = ears.bands();
        println!("heard {heard:?}");
        assert!(heard.is_some());
        let (mut s, at) = (Splitter::new(48_000.0), Instant::now());
        (0..480_000).for_each(|i| s.hear((i as f32 * 0.1).sin()));
        println!("10 s of sound took {:?} {:?}", at.elapsed(), s.loudest);
    }
}
