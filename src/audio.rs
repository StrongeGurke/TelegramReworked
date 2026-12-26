//! The microphone and the speakers. Both are open only while somebody records or talks,
//! and what they deliver never touches the disk.

use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use opus_pure::{Application, MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, OggOpusReader, OggOpusWriter, OpusEncoder, OpusHead, Trim};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Media::Audio::*,
        System::{
            Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{Interface, Result},
};

/// Everything here is mono at this rate, in pieces of 20 ms.
pub const RATE: usize = 48_000;
pub const FRAME: usize = RATE / 50;
/// Seconds a voice message can have.
const LONGEST: usize = 3600;
/// Bars in the picture of a voice message.
const BARS: usize = 100;

// ---------------------------------------------------------------- devices

#[derive(Clone, Copy, PartialEq)]
enum Way {
    #[cfg(test)]
    Speak,
    Listen,
    /// What the speakers play, so that tests need no microphone.
    #[cfg(test)]
    Echo,
}

struct Device {
    client: IAudioClient,
    ready: HANDLE,
}

impl Device {
    /// Windows converts between this format and whatever the device likes. The stream is
    /// marked as communication, which brings echo cancellation where Windows offers it.
    unsafe fn open(way: Way) -> Result<Self> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = all.GetDefaultAudioEndpoint(if way == Way::Listen { eCapture } else { eRender }, eCommunications)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let kind =
                AudioClientProperties { cbSize: size_of::<AudioClientProperties>() as u32, eCategory: AudioCategory_Communications, ..Default::default() };
            if way == Way::Listen {
                let _ = client.cast::<IAudioClient2>().and_then(|c| c.SetClientProperties(&kind));
            }
            // 3 is IEEE float.
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 1,
                nSamplesPerSec: RATE as u32,
                nAvgBytesPerSec: RATE as u32 * 4,
                nBlockAlign: 4,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            #[cfg(test)]
            let flags = if way == Way::Echo { flags | AUDCLNT_STREAMFLAGS_LOOPBACK } else { flags };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 400_000, 0, &format, None)?;
            let ready = CreateEventW(None, false, false, None)?;
            let d = Self { client, ready };
            d.client.SetEventHandle(ready)?;
            Ok(d)
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.ready);
        }
    }
}

/// Runs on a thread of its own until told to stop. A pulled plug ends it with an error.
fn with_com<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let r = f();
        CoUninitialize();
        r
    }
}

fn listen(way: Way, stop: &AtomicBool, mut take: impl FnMut(&[f32])) -> Result<()> {
    with_com(|| unsafe {
        let d = Device::open(way)?;
        let source: IAudioCaptureClient = d.client.GetService()?;
        d.client.Start()?;
        let mut held: Vec<f32> = Vec::with_capacity(FRAME * 4);
        while !stop.load(Ordering::Relaxed) {
            WaitForSingleObject(d.ready, 100);
            while source.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                source.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    held.resize(held.len() + n as usize, 0.0);
                } else {
                    held.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n as usize));
                }
                source.ReleaseBuffer(n)?;
            }
            let whole = held.len() / FRAME * FRAME;
            held[..whole].as_chunks::<FRAME>().0.iter().for_each(|f| take(f));
            held.drain(..whole);
        }
        Ok(())
    })
}

/// Only the tests make a sound of their own, to have something to record.
#[cfg(test)]
fn speak(stop: &AtomicBool, mut give: impl FnMut(&mut [f32])) -> Result<()> {
    with_com(|| unsafe {
        let d = Device::open(Way::Speak)?;
        let sink: IAudioRenderClient = d.client.GetService()?;
        let room = d.client.GetBufferSize()?;
        d.client.Start()?;
        while !stop.load(Ordering::Relaxed) {
            if WaitForSingleObject(d.ready, 200) != windows::Win32::Foundation::WAIT_OBJECT_0 {
                continue;
            }
            let n = room - d.client.GetCurrentPadding()?;
            if n > 0 {
                let data = sink.GetBuffer(n)?;
                give(std::slice::from_raw_parts_mut(data as *mut f32, n as usize));
                sink.ReleaseBuffer(n, 0)?;
            }
        }
        Ok(())
    })
}

/// A device in use. Dropping it closes the device.
pub struct Running {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(work: impl FnOnce(&AtomicBool) -> Result<()> + Send + 'static) -> Self {
        let (stop, failed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (s, f) = (stop.clone(), failed.clone());
        let thread = std::thread::Builder::new().name("audio".into()).spawn(move || {
            let r = work(&s);
            f.store(r.is_err(), Ordering::Relaxed)
        });
        if thread.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        Self { stop, failed, thread: thread.ok() }
    }

    /// `take` gets 20 ms at a time.
    pub fn microphone(take: impl FnMut(&[f32]) + Send + 'static) -> Self {
        Self::start(move |stop| listen(Way::Listen, stop, take))
    }

    /// `give` fills what will be heard next.
    #[cfg(test)]
    pub fn speakers(give: impl FnMut(&mut [f32]) + Send + 'static) -> Self {
        Self::start(move |stop| speak(stop, give))
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------- voice messages

/// A finished recording, ready to be sent.
#[derive(Clone, Debug, Default)]
pub struct Voice {
    pub ogg: Vec<u8>,
    pub secs: i32,
    /// A hundred bars of 5 bits each, as Telegram draws them.
    pub wave: Vec<u8>,
}

/// Compresses while recording, so that a long message needs hardly any memory.
struct Press {
    encoder: OpusEncoder,
    ogg: OggOpusWriter<Vec<u8>>,
    skip: u64,
    /// Not compressed yet.
    held: Vec<f32>,
    total: usize,
    /// Loudest moment of each 20 ms.
    peaks: Vec<f32>,
}

impl Press {
    fn new() -> opus_pure::Result<Self> {
        let mut encoder = OpusEncoder::new(RATE as i32, 1, Application::Voip)?;
        encoder.bitrate_bps = 32_000;
        let head = OpusHead::for_encoder(&encoder, RATE as u32);
        let skip = head.pre_skip as u64;
        Ok(Self { encoder, ogg: OggOpusWriter::new(Vec::new(), head)?, skip, held: Vec::new(), total: 0, peaks: Vec::new() })
    }

    fn add(&mut self, sound: &[f32]) -> opus_pure::Result<()> {
        self.held.extend_from_slice(sound);
        self.total += sound.len();
        while self.held.len() >= FRAME {
            let frame: Vec<f32> = self.held.drain(..FRAME).collect();
            self.peaks.push(peak(&frame));
            let packet = self.pack(&frame)?;
            self.ogg.write_packet(&packet)?;
        }
        Ok(())
    }

    fn pack(&mut self, frame: &[f32]) -> opus_pure::Result<Vec<u8>> {
        let mut out = vec![0; MAX_PACKET_BYTES];
        let n = self.encoder.encode(frame, FRAME, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    fn finish(mut self) -> opus_pure::Result<Voice> {
        // The encoder lags behind a little: push the rest through, then say where the end is.
        let end = self.skip + self.total as u64;
        let mut rest = std::mem::take(&mut self.held);
        rest.resize((rest.len() + self.skip as usize).next_multiple_of(FRAME), 0.0);
        let frames = rest.len() / FRAME;
        for (i, frame) in rest.as_chunks::<FRAME>().0.iter().enumerate() {
            let packet = self.pack(frame)?;
            if i + 1 == frames {
                let left = end - self.ogg.granule() as u64;
                self.ogg.write_packet_with_duration(&packet, left as u32)?;
            } else {
                self.ogg.write_packet(&packet)?;
            }
        }
        Ok(Voice { ogg: self.ogg.finish()?, secs: (self.total.div_ceil(RATE) as i32).max(1), wave: pack_wave(&self.peaks) })
    }
}

pub fn peak(sound: &[f32]) -> f32 {
    sound.iter().fold(0.0, |m, s| s.abs().max(m))
}

fn pack_wave(peaks: &[f32]) -> Vec<u8> {
    let top = peaks.iter().copied().fold(0.02, f32::max);
    let mut out = vec![0u8; (BARS * 5).div_ceil(8)];
    for i in 0..BARS {
        let from = i * peaks.len() / BARS;
        let to = ((i + 1) * peaks.len() / BARS).max(from + 1).min(peaks.len());
        let bar = (peak(peaks.get(from..to).unwrap_or_default()) / top * 31.0) as u16;
        let wide = bar << (i * 5 % 8);
        out[i * 5 / 8] |= wide as u8;
        if wide > 255 {
            out[i * 5 / 8 + 1] |= (wide >> 8) as u8;
        }
    }
    out
}

/// The bars of a voice message, each from 0 to 31.
pub fn unpack_wave(b: &[u8]) -> Vec<u8> {
    let bars = b.len().min(1000) * 8 / 5;
    (0..bars).map(|i| ((b[i * 5 / 8] as u16 | (*b.get(i * 5 / 8 + 1).unwrap_or(&0) as u16) << 8) >> (i * 5 % 8) & 31) as u8).collect()
}

/// Records until it is stopped or dropped, then waits to be sent.
pub struct Recorder {
    device: Option<Running>,
    press: Arc<Mutex<Option<Press>>>,
    done: Option<Voice>,
}

impl Recorder {
    /// `pretend`: a hum instead of the microphone, for the demo.
    pub fn start(pretend: bool) -> Self {
        let press = Arc::new(Mutex::new(Press::new().ok()));
        let into = press.clone();
        let take = move |sound: &[f32]| {
            if let Some(p) = &mut *into.lock().unwrap()
                && p.total < RATE * LONGEST
            {
                let _ = p.add(sound);
            }
        };
        let device = if pretend { Running::start(move |stop| hum(stop, take)) } else { Running::microphone(take) };
        Self { device: Some(device), press, done: None }
    }

    /// One that could not be sent.
    pub fn again(voice: Voice) -> Self {
        Self { device: None, press: Arc::default(), done: Some(voice) }
    }

    pub fn running(&self) -> bool {
        self.device.is_some()
    }

    /// Closes the microphone and keeps what was said.
    pub fn stop(&mut self) {
        self.device = None;
    }

    /// There is no microphone, or Windows keeps it from us.
    pub fn failed(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.failed())
    }

    /// How long it is, and how loud the last moments were.
    pub fn state(&self, bars: usize) -> (f32, Vec<f32>) {
        if let Some(v) = &self.done {
            return (v.secs as f32, unpack_wave(&v.wave).iter().take(bars).map(|b| *b as f32 / 31.0).collect());
        }
        let p = self.press.lock().unwrap();
        let Some(p) = &*p else { return Default::default() };
        // Three pieces for each bar. Counting from the start keeps the bars from flickering.
        let list: Vec<f32> = p.peaks.chunks(3).map(peak).collect();
        (p.total as f32 / RATE as f32, list[list.len().saturating_sub(bars)..].to_vec())
    }

    pub fn finish(mut self) -> Option<Voice> {
        self.stop();
        if self.done.is_some() {
            return self.done;
        }
        self.press.lock().unwrap().take()?.finish().ok()
    }
}

fn hum(stop: &AtomicBool, mut take: impl FnMut(&[f32])) -> Result<()> {
    let mut n = 0usize;
    while !stop.load(Ordering::Relaxed) {
        let mut wave = [0.0; FRAME];
        for s in &mut wave {
            let t = n as f32 / RATE as f32;
            *s = (t * 1400.0).sin() * (0.15 + 0.5 * (t * 2.3).sin().abs() * (t * 7.1).cos().abs());
            n += 1;
        }
        take(&wave);
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// A voice message as a WAV and its length. Windows itself only reads these with an
/// extension that not every PC has.
pub fn open_ogg(bytes: &[u8]) -> Option<(Vec<u8>, f32)> {
    /// An hour and a half.
    const MOST: usize = RATE * 5400 * 2;
    let mut reader = OggOpusReader::new(Cursor::new(bytes)).ok()?;
    let channels = reader.head().channel_count as usize;
    if channels > 2 {
        return None;
    }
    let mut decoder = reader.head().decoder(RATE as i32).ok()?;
    let mut trim = Trim::new(reader.head(), RATE as i32, channels).ok()?;
    let mut block = vec![0.0; MAX_PACKET_SAMPLES * channels];
    let mut out = Vec::new();
    for packet in reader.packets() {
        let Ok(packet) = packet else { break };
        let Ok(n) = decoder.decode(&packet.data, MAX_PACKET_SAMPLES, &mut block) else { continue };
        out.extend(trim.keep(&packet, &block[..n * channels]).iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
        if out.len() > MOST {
            break;
        }
    }
    let secs = out.len() as f32 / (RATE * 2 * channels) as f32;
    (!out.is_empty()).then(|| (crate::player::wav(channels as u32, RATE as u32, 16, &out), secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_round_trip() {
        let mut p = Press::new().unwrap();
        let sound: Vec<f32> = (0..RATE * 2 + 333).map(|i| (i as f32 * 0.05).sin() * 0.5 * (i as f32 / RATE as f32).min(1.0)).collect();
        sound.chunks(700).for_each(|c| p.add(c).unwrap());
        let v = p.finish().unwrap();
        assert_eq!((v.secs, v.wave.len(), &v.ogg[..4]), (3, 63, &b"OggS"[..]));
        assert!(v.ogg.len() < 14_000, "{}", v.ogg.len());
        let (wav, secs) = open_ogg(&v.ogg).unwrap();
        // To the sample.
        assert_eq!(wav.len() - 44, sound.len() * 2);
        assert!((secs - 2.007).abs() < 0.001);
        let bars = unpack_wave(&v.wave);
        assert_eq!(bars.len(), 100);
        assert!(bars[2] < 8 && bars[80] > 28, "{bars:?}");
    }

    #[test]
    fn short_and_empty_recordings() {
        for n in [0, 1, FRAME, FRAME + 1] {
            let mut p = Press::new().unwrap();
            p.add(&vec![0.1; n]).unwrap();
            assert_eq!(p.finish().unwrap().secs, 1);
        }
        assert!(open_ogg(b"OggS nonsense").is_none());
        assert!(unpack_wave(&[]).is_empty());
    }

    #[test]
    fn waves_keep_their_bars() {
        let peaks: Vec<f32> = (0..100).map(|i| (i % 32) as f32 / 31.0 + 0.001).collect();
        let bars = unpack_wave(&pack_wave(&peaks));
        for (i, b) in bars.iter().enumerate() {
            assert!((*b as i32 - (i % 32) as i32).abs() <= 1, "{i}: {b}");
        }
    }

    /// Plays silence and listens to the speakers instead of the microphone.
    #[test]
    #[ignore = "needs a sound card"]
    fn live_devices() {
        let count = Arc::new(Mutex::new((0, 0)));
        let (a, b) = (count.clone(), count.clone());
        let out = Running::speakers(move |s| {
            s.fill(0.0);
            a.lock().unwrap().0 += s.len();
        });
        let back = Running::start(move |stop| listen(Way::Echo, stop, |s| b.lock().unwrap().1 += s.len()));
        std::thread::sleep(Duration::from_secs(2));
        assert!(!out.failed() && !back.failed());
        drop((out, back));
        let (played, heard) = *count.lock().unwrap();
        println!("played {played}, heard {heard}");
        assert!((60_000..130_000).contains(&played) && (60_000..130_000).contains(&heard));
    }
}
