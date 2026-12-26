//! Everything that moves or makes a sound. Each clip has one thread that prepares two
//! frames and then sleeps until they were shown, so a hidden clip costs nothing.
//! Videos and voice messages use the decoders built into Windows.

use std::{
    mem::ManuallyDrop,
    sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    time::Duration,
};

use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, StructuredStorage::*},
        System::Variant::VT_I8,
        UI::Shell::SHCreateMemStream,
    },
    core::{GUID, Interface, Result, w},
};

use crate::{
    image::{Pixels, shrink},
    lottie::Lottie,
};

struct Frame {
    /// Seconds since the clip started, counting every round.
    at: f32,
    pixels: Pixels,
}

pub struct Clip {
    frames: Receiver<Frame>,
    next: Option<Frame>,
    clock: f32,
    /// Sound to go with it, ready to be played.
    pub sound: Option<Vec<u8>>,
    /// Length of the sound in seconds.
    pub secs: f32,
    ended: bool,
}

/// Time, width, height and tightly packed BGRX pixels.
type Raw = (i64, usize, usize, Vec<u8>);

/// Nobody needs more than this many pictures per second.
const FPS: f32 = 30.0;
/// Ten minutes of ordinary stereo sound.
const MAX_SOUND: usize = 110 << 20;

impl Clip {
    /// With its sound, for whatever has one. Blocks like `open`.
    pub fn play(bytes: Vec<u8>, side: u32) -> Option<Self> {
        let sound = sound(&bytes);
        let silent = Self { frames: sync_channel(0).1, next: None, clock: 0.0, sound: None, secs: 0.0, ended: true };
        let mut clip = Self::open(bytes, side, true).or(sound.is_some().then_some(silent))?;
        if let Some((wav, secs)) = sound {
            (clip.sound, clip.secs) = (Some(wav), secs);
        }
        Some(clip)
    }

    /// Everything was shown and heard.
    pub fn over(&self) -> bool {
        self.ended && self.next.is_none() && self.clock >= self.secs
    }

    pub fn at(&self) -> f32 {
        self.clock
    }

    /// Blocks until the first picture is there. `once`: instead of starting over for ever.
    pub fn open(bytes: Vec<u8>, side: u32, once: bool) -> Option<Self> {
        let (tx, frames) = sync_channel(2);
        std::thread::Builder::new()
            .name("clip".into())
            .spawn(move || unsafe {
                if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                    if bytes.starts_with(&[0x1f, 0x8b]) || bytes.starts_with(b"{") {
                        drawn(&bytes, side, &tx);
                    } else if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() {
                        let _ = filmed(&bytes, side, !once, &tx);
                        let _ = MFShutdown();
                    }
                    CoUninitialize();
                }
            })
            .ok()?;
        let next = frames.recv_timeout(Duration::from_secs(10)).ok()?;
        Some(Self { frames, next: Some(next), clock: 0.0, sound: None, secs: 0.0, ended: false })
    }

    /// Let time pass. Returns the picture to show now, if it is a new one.
    pub fn advance(&mut self, dt: f32) -> Option<Pixels> {
        self.clock += dt;
        let mut out = None;
        loop {
            match self.next.take() {
                Some(f) if f.at <= self.clock => out = Some(f.pixels),
                Some(f) => {
                    self.next = Some(f);
                    return out;
                }
                None => {}
            }
            match self.frames.try_recv() {
                Ok(f) => self.next = Some(f),
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    return out;
                }
                Err(TryRecvError::Empty) => {
                    // The thread fell behind: wait for it instead of skipping ahead later.
                    if out.is_none() {
                        self.clock -= dt;
                    }
                    return out;
                }
            }
        }
    }

    /// Seconds until the next picture is due.
    pub fn wait(&self) -> f32 {
        self.next.as_ref().map_or(0.03, |f| (f.at - self.clock).max(0.0))
    }
}

fn drawn(bytes: &[u8], side: u32, tx: &SyncSender<Frame>) {
    let Some(l) = Lottie::open(bytes, side) else { return };
    let step = (l.fps / FPS).ceil().max(1.0) as usize;
    let n = l.frames();
    for i in (0..).step_by(step) {
        let Ok(pixels) = l.frame(i % n) else { return };
        if tx.send(Frame { at: i as f32 / l.fps, pixels }).is_err() {
            return;
        }
    }
}

unsafe fn reader(bytes: &[u8]) -> Result<IMFSourceReader> {
    unsafe {
        let memory = SHCreateMemStream(Some(bytes)).ok_or_else(windows::core::Error::empty)?;
        let stream = MFCreateMFByteStreamOnStream(&memory)?;
        // There is no file name to tell the kind from.
        let kind = match bytes {
            [0x1a, 0x45, 0xdf, 0xa3, ..] => w!("video/webm"),
            [b'O', b'g', b'g', b'S', ..] => w!("audio/ogg"),
            [b'I', b'D', b'3', ..] | [0xff, 0xf2 | 0xf3 | 0xfa | 0xfb, ..] => w!("audio/mpeg"),
            _ => w!("video/mp4"),
        };
        stream.cast::<IMFAttributes>()?.SetString(&MF_BYTESTREAM_CONTENT_TYPE, kind)?;
        let mut wishes = None;
        MFCreateAttributes(&mut wishes, 1)?;
        let wishes = wishes.ok_or_else(windows::core::Error::empty)?;
        wishes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        MFCreateSourceReaderFromByteStream(&stream, &wishes)
    }
}

unsafe fn ask(r: &IMFSourceReader, stream: u32, major: &GUID, sub: &GUID) -> Result<IMFMediaType> {
    unsafe {
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        r.SetStreamSelection(stream, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        r.SetCurrentMediaType(stream, None, &t)?;
        r.GetCurrentMediaType(stream)
    }
}

/// `None` at the end of the file.
unsafe fn sample(r: &IMFSourceReader, stream: u32) -> Result<Option<(i64, IMFSample)>> {
    unsafe {
        // The first reads may only announce things.
        for _ in 0..100 {
            let (mut flags, mut at, mut sample) = (0, 0, None);
            r.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            if let Some(s) = sample {
                return Ok(Some((at, s)));
            }
        }
        Ok(None)
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

struct Film {
    reader: IMFSourceReader,
    kind: Option<Shape>,
}

#[derive(Clone, Copy)]
struct Shape {
    /// Of the stored picture, which may be padded.
    stride: i32,
    rows: usize,
    // Of the visible part.
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Film {
    unsafe fn open(bytes: &[u8]) -> Result<Self> {
        unsafe {
            let reader = reader(bytes)?;
            ask(&reader, VIDEO, &MFMediaType_Video, &MFVideoFormat_RGB32)?;
            Ok(Self { reader, kind: None })
        }
    }

    unsafe fn shape(&mut self) -> Result<Shape> {
        if let Some(s) = self.kind {
            return Ok(s);
        }
        unsafe {
            let t = self.reader.GetCurrentMediaType(VIDEO)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as usize, size as u32 as usize);
            if w == 0 || h == 0 || w > 4096 || h > 4096 {
                return Err(windows::core::Error::empty());
            }
            let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);
            let mut s = Shape { stride, rows: h, x: 0, y: 0, w, h };
            let mut area = MFVideoArea::default();
            let bytes = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, size_of::<MFVideoArea>());
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() {
                let (x, y) = (area.OffsetX.value as usize, area.OffsetY.value as usize);
                let (cw, ch) = (area.Area.cx as usize, area.Area.cy as usize);
                if cw > 0 && ch > 0 && x + cw <= w && y + ch <= h {
                    (s.x, s.y, s.w, s.h) = (x, y, cw, ch);
                }
            }
            self.kind = Some(s);
            Ok(s)
        }
    }

    /// Top row first.
    unsafe fn next(&mut self) -> Result<Option<Raw>> {
        unsafe {
            let Some((at, sample)) = sample(&self.reader, VIDEO)? else { return Ok(None) };
            let s = self.shape()?;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut p, None, Some(&mut n))?;
            let data = std::slice::from_raw_parts(p, n as usize);
            let line = s.stride.unsigned_abs() as usize;
            let mut out = Vec::with_capacity(s.w * s.h * 4);
            for y in s.y..s.y + s.h {
                // A negative stride means the last row comes first.
                let row = if s.stride < 0 { s.rows - 1 - y } else { y };
                match data.get(row * line + s.x * 4..row * line + (s.x + s.w) * 4) {
                    Some(d) => out.extend(d),
                    None => out.resize(out.len() + s.w * 4, 0),
                }
            }
            buffer.Unlock()?;
            Ok(Some((at, s.w, s.h, out)))
        }
    }

    unsafe fn rewind(&self) -> Result<()> {
        unsafe {
            let start = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_I8, Anonymous: PROPVARIANT_0_0_0 { hVal: 0 }, ..Default::default() }),
                },
            };
            self.reader.SetCurrentPosition(&GUID::zeroed(), &start)
        }
    }
}

unsafe fn filmed(bytes: &[u8], side: u32, again: bool, tx: &SyncSender<Frame>) -> Result<()> {
    unsafe {
        let mut film = Film::open(bytes)?;
        // Windows ignores transparency, so it is decoded as a second film.
        let hidden = alpha_track(bytes);
        let mut alpha = hidden.as_ref().and_then(|b| Film::open(b).ok());
        let (mut round, mut last, mut shown) = (0.0, 0.0f32, f32::MIN);
        loop {
            let Some((at, w, h, mut data)) = film.next()? else {
                if !again || last <= 0.0 {
                    return Ok(());
                }
                round += last;
                (last, shown) = (0.0, f32::MIN);
                film.rewind()?;
                if let Some(a) = &alpha {
                    a.rewind()?;
                }
                continue;
            };
            let mask = match &mut alpha {
                Some(a) => a.next()?,
                None => None,
            };
            let at = at as f32 / 1e7;
            last = last.max(at + 1.0 / FPS);
            if at - shown < 0.8 / FPS {
                continue;
            }
            shown = at;
            match mask {
                // RGB made from video levels: grey is exactly the opacity.
                Some((_, mw, mh, m)) if (mw, mh) == (w, h) => {
                    data.as_chunks_mut::<4>().0.iter_mut().zip(m.as_chunks::<4>().0).for_each(|(p, a)| p[3] = a[1]);
                }
                _ => data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255),
            }
            let pixels = shrink(w, h, &data, side.max(16) as usize, false);
            if tx.send(Frame { at: round + at, pixels }).is_err() {
                return Ok(());
            }
        }
    }
}

/// All of a file's sound as one WAV, which Windows plays from memory.
pub fn sound(bytes: &[u8]) -> Option<(Vec<u8>, f32)> {
    if bytes.starts_with(b"OggS")
        && let Some(voice) = crate::audio::open_ogg(bytes)
    {
        return Some(voice);
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() {
            let r = listen(bytes);
            let _ = MFShutdown();
            r.ok()
        } else {
            None
        };
        CoUninitialize();
        result
    }
}

unsafe fn listen(bytes: &[u8]) -> Result<(Vec<u8>, f32)> {
    unsafe {
        let r = reader(bytes)?;
        let t = ask(&r, AUDIO, &MFMediaType_Audio, &MFAudioFormat_PCM)?;
        let get = |k| t.GetUINT32(k);
        let (channels, rate, bits) = (get(&MF_MT_AUDIO_NUM_CHANNELS)?, get(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?, get(&MF_MT_AUDIO_BITS_PER_SAMPLE)?);
        let frame = channels * bits / 8;
        let mut out = Vec::new();
        while let Some((_, s)) = sample(&r, AUDIO)? {
            let buffer = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut p, None, Some(&mut n))?;
            out.extend(std::slice::from_raw_parts(p, n as usize));
            buffer.Unlock()?;
            if out.len() > MAX_SOUND {
                break;
            }
        }
        let len = out.len() as u32;
        if len == 0 || frame == 0 {
            return Err(windows::core::Error::empty());
        }
        Ok((wav(channels, rate, bits, &out), len as f32 / (rate * frame) as f32))
    }
}

/// Plain samples with the header Windows wants to see.
pub fn wav(channels: u32, rate: u32, bits: u32, samples: &[u8]) -> Vec<u8> {
    let frame = channels * bits / 8;
    let len = samples.len() as u32;
    [
        &b"RIFF"[..],
        &(len + 36).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &(channels as u16).to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * frame).to_le_bytes(),
        &(frame as u16).to_le_bytes(),
        &(bits as u16).to_le_bytes(),
        b"data",
        &len.to_le_bytes(),
        samples,
    ]
    .concat()
}

// ---------------------------------------------------------------- transparency in WebM

/// Video stickers keep their transparency as a second picture next to each frame. Returns
/// the same film with only those, or nothing if there are none.
fn alpha_track(b: &[u8]) -> Option<Vec<u8>> {
    const SEGMENT: u32 = 0x18538067;
    const CLUSTER: u32 = 0x1f43b675;
    let mut out = Vec::new();
    let mut body = Vec::new();
    let mut found = false;
    let mut at = 0;
    while let Some((id, from, to)) = element(b, at) {
        if id != SEGMENT {
            out.extend(&b[at..to]);
            at = to;
            continue;
        }
        let mut i = from;
        while let Some((id, f, t)) = element(&b[..to], i) {
            match id {
                // Info and tracks stay as they are. Indexes would point to the wrong places.
                0x1549a966 | 0x1654ae6b => body.extend(&b[i..t]),
                CLUSTER => {
                    let mut cluster = Vec::new();
                    let mut j = f;
                    while let Some((id, f, t)) = element(&b[..t], j) {
                        match id {
                            0xe7 => cluster.extend(&b[j..t]),
                            0xa0 => {
                                if let Some(block) = alpha_block(&b[f..t]) {
                                    found = true;
                                    put(&mut cluster, 0xa3, &block);
                                }
                            }
                            _ => {}
                        }
                        j = t;
                    }
                    put(&mut body, CLUSTER, &cluster);
                }
                _ => {}
            }
            i = t;
        }
        at = to;
    }
    put(&mut out, SEGMENT, &body);
    found.then_some(out)
}

/// The head of the frame, followed by the picture of its opacity.
fn alpha_block(group: &[u8]) -> Option<Vec<u8>> {
    let find = |b: &[u8], want: u32| {
        let mut i = 0;
        while let Some((id, f, t)) = element(b, i) {
            if id == want {
                return Some((f, t));
            }
            i = t;
        }
        None
    };
    let (f, t) = find(group, 0xa1)?;
    let head = group[f..t].get(..4)?;
    // Without a reference to another frame it can be decoded on its own.
    let key = find(group, 0xfb).is_none();
    let (f, t) = find(group, 0x75a1)?;
    let more = &group[f..t];
    let (f, t) = find(more, 0xa6)?;
    let more = &more[f..t];
    let (f, t) = find(more, 0xa5)?;
    Some([&head[..3], &[if key { 0x80 } else { 0 }], &more[f..t]].concat())
}

/// Id, start and end of the content of the element at `at`.
fn element(b: &[u8], at: usize) -> Option<(u32, usize, usize)> {
    let first = *b.get(at)?;
    let n = first.leading_zeros() as usize + 1;
    if n > 4 {
        return None;
    }
    let id = b.get(at..at + n)?.iter().fold(0, |v, b| v << 8 | *b as u32);
    let at = at + n;
    let first = *b.get(at)?;
    let n = first.leading_zeros() as usize + 1;
    if n > 8 {
        return None;
    }
    let mask = if n == 8 { 0 } else { 0xffu8 >> n };
    let size = b.get(at + 1..at + n)?.iter().fold((first & mask) as u64, |v, b| v << 8 | *b as u64);
    let from = at + n;
    // All ones means "until the end".
    let to = if size == (1 << (7 * n)) - 1 { b.len() } else { from.checked_add(usize::try_from(size).ok()?)?.min(b.len()) };
    Some((id, from, to))
}

fn put(out: &mut Vec<u8>, id: u32, data: &[u8]) {
    let id = id.to_be_bytes();
    out.extend(&id[id.iter().take_while(|b| **b == 0).count()..]);
    out.extend((data.len() as u64 | 1 << 56).to_be_bytes());
    out.extend(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    const BALL: &str = r#"{"w":512,"h":512,"fr":60,"ip":0,"op":60,"layers":[
        {"ty":4,"ip":0,"op":60,"ks":{"p":{"a":1,"k":[{"t":0,"s":[100,256],"i":{"x":1,"y":1},"o":{"x":0,"y":0}},{"t":60,"s":[400,256]}]}},
        "shapes":[{"ty":"gr","it":[{"ty":"el","p":{"k":[0,0]},"s":{"k":[100,100]}},{"ty":"fl","c":{"k":[1,0,0,1]},"o":{"k":100}},{"ty":"tr"}]}]}]}"#;

    fn pixel(p: &Pixels, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * p.w + x) * 4) as usize;
        p.data[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn a_drawn_ball_moves_and_loops() {
        let mut c = Clip::open(BALL.into(), 256, false).unwrap();
        let start = c.advance(0.0).unwrap();
        assert_eq!((start.w, start.h), (256, 256));
        assert_eq!((pixel(&start, 50, 128), pixel(&start, 200, 128)), ([0, 0, 255, 255], [0; 4]));
        let mut later = None;
        for _ in 0..200 {
            later = c.advance(1.0 / 60.0).or(later);
            std::thread::sleep(Duration::from_millis(2));
            if c.clock > 0.9 {
                break;
            }
        }
        let later = later.unwrap();
        assert_eq!((pixel(&later, 50, 128), pixel(&later, 190, 128)[2]), ([0; 4], 255));
    }

    #[test]
    fn garbage_is_refused() {
        assert!(Clip::open(b"{\"w\":1}".to_vec(), 100, false).is_none());
        assert!(Clip::open(vec![0x1f, 0x8b, 1, 2], 100, false).is_none());
        assert!(Clip::open(b"not a video at all".to_vec(), 100, false).is_none());
        assert!(alpha_track(&[0x1a, 0x45, 0xdf, 0xa3, 0xff]).is_none());
        assert!(sound(b"OggS").is_none());
    }

    /// Plays every file in the folder TEST_CLIPS and writes a picture of a few moments.
    #[test]
    #[ignore = "needs sample files"]
    fn samples() {
        let dir = std::path::PathBuf::from(std::env::var("TEST_CLIPS").unwrap());
        for f in std::fs::read_dir(&dir).unwrap() {
            let f = f.unwrap().path();
            let ext = f.extension().unwrap_or_default().to_string_lossy().to_string();
            if !["webm", "mp4", "json", "ogg", "tgs"].contains(&&ext[..]) {
                continue;
            }
            let bytes = std::fs::read(&f).unwrap();
            let name = f.file_stem().unwrap().to_string_lossy().to_string();
            let start = std::time::Instant::now();
            let sound = if ext == "json" { None } else { sound(&bytes) };
            let took = start.elapsed();
            let Some(mut c) = Clip::open(bytes, 240, false) else {
                println!("{name}: no picture, sound {:?} in {took:?}", sound.map(|s| (s.0.len(), s.1)));
                continue;
            };
            let start = std::time::Instant::now();
            let (mut n, mut waited) = (0, 0);
            for shot in 0..3 {
                let goal = 0.1 + shot as f32 * 0.9;
                let mut last = None;
                while c.clock < goal && waited < 4000 {
                    match c.advance(1.0 / 30.0) {
                        Some(p) => (last, n) = (Some(p), n + 1),
                        None => {
                            waited += 1;
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
                if let Some(p) = last {
                    std::fs::write(dir.join(format!("{name}.{shot}.{}x{}.bgra", p.w, p.h)), &p.data).unwrap();
                }
            }
            println!("{name}: {n} frames in {:?}, sound {:?} in {took:?}", start.elapsed(), sound.map(|s| (s.0.len(), s.1)));
        }
    }
}
