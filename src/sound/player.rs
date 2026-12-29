//! Playback (docs/sound.md, *Playback*): one audio thread renders the song tab's song and the spotify
//! tab's sound through the bass boost, the reverb and the limiter into Windows' default output device, with WASAPI in shared mode.
//! It follows the default device as it changes, plays into nothing while there is none, and stops
//! its stream once it has been silent for `IDLE_STOP`, so the device can sleep.
//!
//! The window sends commands and reads back the position. Until the audio thread has taken a
//! command, the window sees the state that command sets, as the old window's Web Audio did.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    eConsole, eRender, EDataFlow, ERole, IAudioClient, IAudioClock, IAudioRenderClient, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE, WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::bass::{Shelf, BASS_MAX_DB};
use super::limiter::Limiter;
use super::live::{Reader, Ring};
use super::resample::{Resampler, Slices};
use super::reverb::{Convolver, REVERB_LENGTH};
use super::{mix_gains, Song, MIX_SMOOTHING};

/// The stream's buffer, in 100 ns units. Each change is heard this late at most; a longer one rides
/// out longer stalls of the audio thread.
const BUFFER_DURATION: i64 = 500_000;
/// The rate the player keeps time at while there is no output device.
const FALLBACK_RATE: u32 = 48_000;
/// While there is no output device, how often the player renders into nothing and looks for one.
const NO_DEVICE_TICK: Duration = Duration::from_millis(10);
const NO_DEVICE_RETRY: Duration = Duration::from_secs(1);
/// Silence for this long, nothing playing and the reverb's tail gone, stops the stream.
const IDLE_STOP: Duration = Duration::from_secs(10);
/// A reverb gain below this is silent: the convolver stops.
const SILENT_GAIN: f64 = 1e-5;
/// A bass boost under this many dB is none: the shelf stops.
const SILENT_BASS: f64 = 0.01;
/// The shelf's coefficients follow a gliding boost in steps of this many dB.
const BASS_STEP: f64 = 0.01;

enum Command {
    Load(Arc<Song>),
    Play,
    Pause,
    Seek(f64),
    Speed(f64),
    Reverb(f64),
    /// The boost in dB.
    Bass(f64),
    Volume(f64),
    LiveVolume(f64),
    LiveStart(Arc<Ring>, f64),
    LiveStop,
    LiveSpeed(f64),
    LivePaused(bool),
    Quit,
}

/// What the audio thread reports back.
#[derive(Default)]
struct Shared {
    /// Song seconds, as f64 bits.
    position: AtomicU64,
    /// Seconds until the sound at that position is heard, as f64 bits.
    delay: AtomicU64,
    playing: AtomicBool,
    /// The last command taken.
    applied: AtomicU64,
    /// The output's sample rate.
    rate: AtomicU32,
}

/// A Windows event, shared between threads.
struct Event(HANDLE);

unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Event {
        Event(unsafe { CreateEventW(None, false, false, None) }.expect("windows made no event"))
    }

    fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The window's handle on the audio thread.
pub struct Player {
    commands: Sender<(u64, Command)>,
    wake: Arc<Event>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    sent: u64,
    /// The position and playing state the last command sets, until the audio thread has taken it.
    expected: (f64, bool),
    song: Option<Arc<Song>>,
    speed: f64,
    reverb: f64,
}

impl Player {
    pub fn start() -> Player {
        let (commands, received) = channel();
        let wake = Arc::new(Event::new());
        let shared = Arc::new(Shared::default());
        shared.rate.store(FALLBACK_RATE, Ordering::Relaxed);
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn({
                let (wake, shared) = (wake.clone(), shared.clone());
                move || run(Engine::new(received, shared), wake)
            })
            .expect("couldn't start the audio thread");
        Player {
            commands,
            wake,
            shared,
            thread: Some(thread),
            sent: 0,
            expected: (0.0, false),
            song: None,
            speed: 1.0,
            reverb: 0.0,
        }
    }

    fn send(&mut self, command: Command) {
        self.sent += 1;
        let _ = self.commands.send((self.sent, command));
        self.wake.set();
    }

    fn settled(&self) -> bool {
        self.shared.applied.load(Ordering::Acquire) >= self.sent
    }

    /// The output's sample rate: what an export renders at.
    pub fn rate(&self) -> u32 {
        self.shared.rate.load(Ordering::Relaxed)
    }

    pub fn song(&self) -> Option<&Arc<Song>> {
        self.song.as_ref()
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// The song's length in song seconds.
    pub fn duration(&self) -> f64 {
        self.song.as_ref().map_or(0.0, |s| s.duration())
    }

    pub fn playing(&self) -> bool {
        if self.settled() {
            self.shared.playing.load(Ordering::Acquire)
        } else {
            self.expected.1
        }
    }

    /// Where the song is, in song seconds.
    pub fn position(&self) -> f64 {
        if self.settled() {
            f64::from_bits(self.shared.position.load(Ordering::Acquire))
        } else {
            self.expected.0
        }
    }

    /// Seconds until the sound rendered last is heard: `position`, and the spotify tab's
    /// `Ring::played`, are this far ahead of the speakers.
    pub fn delay(&self) -> f64 {
        f64::from_bits(self.shared.delay.load(Ordering::Acquire))
    }

    /// Makes `song` the current song, stopped at its start.
    pub fn load(&mut self, song: Arc<Song>) {
        self.song = Some(song.clone());
        self.expected = (0.0, false);
        self.send(Command::Load(song));
    }

    /// Plays from the position; from the start when the song is at its end.
    pub fn play(&mut self) {
        if self.song.is_none() || self.playing() {
            return;
        }
        let position = self.position();
        self.expected = (if position >= self.duration() { 0.0 } else { position }, true);
        self.send(Command::Play);
    }

    pub fn pause(&mut self) {
        self.expected = (self.position(), false);
        self.send(Command::Pause);
    }

    /// Moves to `seconds` in the song. Playing on into the very end starts it over, as before.
    pub fn seek(&mut self, seconds: f64) {
        let playing = self.playing();
        let mut position = seconds.clamp(0.0, self.duration());
        if playing && position >= self.duration() {
            position = 0.0;
        }
        self.expected = (position, playing);
        self.send(Command::Seek(position));
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.expected = (self.position(), self.playing());
        self.speed = speed;
        self.send(Command::Speed(speed));
    }

    /// `amount`: 0 (dry) to 1 (all reverb). The same reverb serves both tabs.
    pub fn set_reverb(&mut self, amount: f64) {
        self.expected = (self.position(), self.playing());
        self.reverb = amount;
        self.send(Command::Reverb(amount));
    }

    /// `amount`: 0 (none) to 1 (`BASS_MAX_DB`). The same bass boost serves both tabs.
    pub fn set_bass(&mut self, amount: f64) {
        self.expected = (self.position(), self.playing());
        self.send(Command::Bass(amount * BASS_MAX_DB));
    }

    /// The song tab's volume, 0 to 1 as the slider shows it; heard as its square, closer to how
    /// loudness feels. For listening only: an export leaves it out.
    pub fn set_volume(&mut self, level: f64) {
        self.expected = (self.position(), self.playing());
        self.send(Command::Volume(level * level));
    }

    /// The spotify tab's volume, on the same scale. It acts on the sound as it's played, so it's
    /// heard at once however far behind Spotify that sound is.
    pub fn set_live_volume(&mut self, level: f64) {
        self.expected = (self.position(), self.playing());
        self.send(Command::LiveVolume(level * level));
    }

    /// Starts playing the spotify tab's sound from `ring`.
    pub fn live_start(&mut self, ring: Arc<Ring>, speed: f64) {
        self.expected = (self.position(), self.playing());
        self.send(Command::LiveStart(ring, speed));
    }

    pub fn live_stop(&mut self) {
        self.expected = (self.position(), self.playing());
        self.send(Command::LiveStop);
    }

    pub fn live_speed(&mut self, speed: f64) {
        self.expected = (self.position(), self.playing());
        self.send(Command::LiveSpeed(speed));
    }

    /// Holds the spotify tab's sound while the user has Spotify paused.
    pub fn live_paused(&mut self, paused: bool) {
        self.expected = (self.position(), self.playing());
        self.send(Command::LivePaused(paused));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A value that glides to its target with a time constant of `MIX_SMOOTHING`, as Web Audio's
/// `setTargetAtTime` did.
struct Glide {
    value: f64,
    target: f64,
    step: f64,
}

impl Glide {
    fn new(value: f64) -> Glide {
        Glide {
            value,
            target: value,
            step: 0.0,
        }
    }

    fn set_rate(&mut self, rate: u32) {
        self.step = 1.0 - (-1.0 / (MIX_SMOOTHING * rate as f64)).exp();
    }

    fn next(&mut self) -> f32 {
        self.value += (self.target - self.value) * self.step;
        self.value as f32
    }
}

/// The audio thread's state.
struct Engine {
    commands: Receiver<(u64, Command)>,
    shared: Arc<Shared>,
    rate: u32,
    /// Seconds of rendered sound the device hasn't played yet.
    waiting: f64,
    song: Option<Arc<Song>>,
    /// In the song's own frames.
    position: f64,
    playing: bool,
    speed: f64,
    volume: Glide,
    live_volume: Glide,
    reverb: f64,
    dry: Glide,
    wet: Glide,
    /// The bass boost in dB, and the boost the shelf is set to.
    bass: Glide,
    shelf_db: f64,
    shelf: Shelf,
    limiter: Limiter,
    live: Option<Reader>,
    resampler: Resampler,
    live_resampler: Resampler,
    convolver: Option<Convolver>,
    /// Whether the convolver is running; it starts from silence each time.
    reverb_running: bool,
    /// Frames since anything but silence went into the reverb.
    quiet: usize,
    wet_left: Vec<f32>,
    wet_right: Vec<f32>,
}

enum Next {
    Reopen,
    Quit,
}

impl Engine {
    fn new(commands: Receiver<(u64, Command)>, shared: Arc<Shared>) -> Engine {
        let (dry, wet) = mix_gains(0.0);
        let mut engine = Engine {
            commands,
            shared,
            rate: 0,
            waiting: 0.0,
            song: None,
            position: 0.0,
            playing: false,
            speed: 1.0,
            volume: Glide::new(1.0),
            live_volume: Glide::new(1.0),
            reverb: 0.0,
            dry: Glide::new(dry),
            wet: Glide::new(wet),
            bass: Glide::new(0.0),
            shelf_db: 0.0,
            shelf: Shelf::new(0.0, FALLBACK_RATE),
            limiter: Limiter::new(FALLBACK_RATE),
            live: None,
            resampler: Resampler::default(),
            live_resampler: Resampler::default(),
            convolver: None,
            reverb_running: false,
            quiet: usize::MAX,
            wet_left: Vec::new(),
            wet_right: Vec::new(),
        };
        engine.set_rate(FALLBACK_RATE);
        engine
    }

    fn set_rate(&mut self, rate: u32) {
        if rate == self.rate {
            return;
        }
        self.rate = rate;
        self.shared.rate.store(rate, Ordering::Relaxed);
        for glide in [
            &mut self.volume,
            &mut self.live_volume,
            &mut self.dry,
            &mut self.wet,
            &mut self.bass,
        ] {
            glide.set_rate(rate);
        }
        self.shelf = Shelf::new(self.shelf_db, rate);
        self.limiter = Limiter::new(rate);
        self.convolver = Some(Convolver::new(rate));
        self.reverb_running = false;
    }

    /// Takes every waiting command. Returns false on `Quit`.
    fn take_commands(&mut self) -> bool {
        let mut applied = None;
        while let Ok((number, command)) = self.commands.try_recv() {
            applied = Some(number);
            match command {
                Command::Load(song) => {
                    self.song = Some(song);
                    self.position = 0.0;
                    self.playing = false;
                }
                Command::Play => {
                    if let Some(song) = &self.song {
                        if self.position >= song.frames() as f64 {
                            self.position = 0.0;
                        }
                        self.playing = true;
                    }
                }
                Command::Pause => self.playing = false,
                Command::Seek(seconds) => {
                    if let Some(song) = &self.song {
                        self.position = seconds * song.rate as f64;
                    }
                }
                Command::Speed(speed) => self.speed = speed,
                Command::Reverb(amount) => {
                    self.reverb = amount;
                    let (dry, wet) = mix_gains(amount);
                    self.dry.target = dry;
                    self.wet.target = wet;
                }
                Command::Bass(db) => self.bass.target = db,
                Command::Volume(gain) => self.volume.target = gain,
                Command::LiveVolume(gain) => self.live_volume.target = gain,
                Command::LiveStart(ring, speed) => {
                    self.live = Some(Reader::new(ring, speed));
                    self.live_volume.value = self.live_volume.target;
                }
                Command::LiveStop => self.live = None,
                Command::LiveSpeed(speed) => {
                    if let Some(live) = &mut self.live {
                        live.speed = speed;
                    }
                }
                Command::LivePaused(paused) => {
                    if let Some(live) = &mut self.live {
                        live.paused = paused;
                    }
                }
                Command::Quit => return false,
            }
        }
        if let Some(number) = applied {
            self.publish();
            self.shared.applied.store(number, Ordering::Release);
        }
        true
    }

    fn publish(&self) {
        let seconds = self.song.as_ref().map_or(0.0, |s| self.position / s.rate as f64);
        self.shared.position.store(seconds.to_bits(), Ordering::Release);
        let delay = self.waiting + self.limiter.latency() as f64 / self.rate as f64;
        self.shared.delay.store(delay.to_bits(), Ordering::Release);
        self.shared.playing.store(self.playing, Ordering::Release);
    }

    /// Whether anything can be heard: a song or Spotify playing, or the reverb's tail.
    fn busy(&self) -> bool {
        self.playing || self.live.is_some() || self.reverb_running
    }

    /// Fills `out`, interleaved stereo.
    fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        if let (true, Some(song)) = (self.playing, &self.song) {
            let frames = Slices(song.channel(0), song.channel(1));
            let end = song.frames() as f64;
            let step = self.speed * song.rate as f64 / self.rate as f64;
            for frame in out.chunks_exact_mut(2) {
                let gain = self.volume.next();
                if !self.playing {
                    continue;
                }
                let [left, right] = self.resampler.frame(&frames, self.position, step);
                frame[0] = left * gain;
                frame[1] = right * gain;
                self.position += step;
                if self.position >= end {
                    // The song ended: back to its start, stopped.
                    self.playing = false;
                    self.position = 0.0;
                }
            }
        } else {
            for _ in 0..out.len() / 2 {
                self.volume.next();
            }
        }
        if let Some(live) = &mut self.live {
            // The song tab's song is paused by now, so all of this is Spotify's sound.
            live.play(out, self.rate, &mut self.live_resampler);
            for frame in out.chunks_exact_mut(2) {
                let gain = self.live_volume.next();
                frame[0] *= gain;
                frame[1] *= gain;
            }
        }
        self.boost_bass(out);
        self.mix(out);
        self.limiter.process(out);
    }

    /// The bass boost, gliding to its target. At 0 the shelf is skipped, so the sound is untouched.
    fn boost_bass(&mut self, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            if self.bass.target == 0.0 && self.bass.value < SILENT_BASS {
                if self.shelf_db != 0.0 || self.bass.value != 0.0 {
                    self.bass.value = 0.0;
                    self.shelf_db = 0.0;
                    self.shelf.set(0.0, self.rate);
                    self.shelf.clear();
                }
                return;
            }
            let db = self.bass.next() as f64;
            if (db - self.shelf_db).abs() >= BASS_STEP {
                self.shelf_db = db;
                self.shelf.set(db, self.rate);
            }
            [frame[0], frame[1]] = self.shelf.frame([frame[0], frame[1]]);
        }
    }

    /// The dry and reverb paths, mixed.
    fn mix(&mut self, out: &mut [f32]) {
        let frames = out.len() / 2;
        let silent = out.iter().all(|v| *v == 0.0);
        self.quiet = if silent { self.quiet.saturating_add(frames) } else { 0 };
        let tail = (REVERB_LENGTH * self.rate as f64) as usize;
        // The convolver runs while the reverb is on, and while its gain or its tail fades out.
        let wanted = (self.reverb > 0.0 || self.wet.value > SILENT_GAIN) && self.quiet < tail + frames;
        if wanted && !self.reverb_running {
            if let Some(convolver) = &mut self.convolver {
                convolver.clear();
            }
        }
        self.reverb_running = wanted;
        if !wanted {
            for frame in out.chunks_exact_mut(2) {
                let (dry, _) = (self.dry.next(), self.wet.next());
                frame[0] *= dry;
                frame[1] *= dry;
            }
            return;
        }
        self.wet_left.resize(frames, 0.0);
        self.wet_right.resize(frames, 0.0);
        // At 0 the reverb's input is cut, as the old window disconnected it; its tail plays out.
        let input = self.reverb > 0.0;
        for (i, frame) in out.chunks_exact(2).enumerate() {
            self.wet_left[i] = if input { frame[0] } else { 0.0 };
            self.wet_right[i] = if input { frame[1] } else { 0.0 };
        }
        if let Some(convolver) = &mut self.convolver {
            convolver.process(&mut self.wet_left, &mut self.wet_right);
        }
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let (dry, wet) = (self.dry.next(), self.wet.next());
            frame[0] = frame[0] * dry + self.wet_left[i] * wet;
            frame[1] = frame[1] * dry + self.wet_right[i] * wet;
        }
    }
}

/// Raises the default device's change to a flag and a wake-up.
#[implement(IMMNotificationClient)]
struct DeviceWatch {
    changed: Arc<AtomicBool>,
    wake: Arc<Event>,
}

impl IMMNotificationClient_Impl for DeviceWatch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            self.changed.store(true, Ordering::SeqCst);
            self.wake.set();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

/// An open stream on the default output device.
struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    event: HANDLE,
    rate: u32,
    frames: u32,
}

impl Output {
    fn open(enumerator: &IMMDeviceEnumerator) -> windows::core::Result<Output> {
        unsafe {
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let rate = (*mix).nSamplesPerSec;
            CoTaskMemFree(Some(mix as *const _));
            // Stereo float at the device's own rate: Windows maps the two channels to its speakers.
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
                nChannels: 2,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION,
                0,
                &format,
                None,
            )?;
            let output = Output {
                render: client.GetService()?,
                clock: client.GetService()?,
                frames: client.GetBufferSize()?,
                event: CreateEventW(None, false, false, None)?,
                client,
                rate,
            };
            output.client.SetEventHandle(output.event)?;
            Ok(output)
        }
    }

    /// Fills what the stream has room for.
    fn fill(&self, engine: &mut Engine, scratch: &mut Vec<f32>) -> windows::core::Result<usize> {
        unsafe {
            let room = (self.frames - self.client.GetCurrentPadding()?) as usize;
            if room == 0 {
                return Ok(0);
            }
            scratch.resize(room * 2, 0.0);
            engine.render(scratch);
            let data = self.render.GetBuffer(room as u32)?;
            std::ptr::copy_nonoverlapping(scratch.as_ptr(), data as *mut f32, room * 2);
            self.render.ReleaseBuffer(room as u32, 0)?;
            Ok(room)
        }
    }

    /// Seconds until the last of the `written` frames is heard, by the device's own clock: what
    /// waits in the buffer, in Windows' mixer and in the device.
    fn waiting(&self, written: usize) -> windows::core::Result<f64> {
        unsafe {
            let mut heard = 0;
            self.clock.GetPosition(&mut heard, None)?;
            let heard = heard as f64 / self.clock.GetFrequency()? as f64;
            Ok((written as f64 / self.rate as f64 - heard).max(0.0))
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}

/// The audio thread.
fn run(mut engine: Engine, wake: Arc<Event>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut task = 0;
        let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task);
    }
    let Ok(enumerator) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return without_devices(&mut engine, &wake);
    };
    let changed = Arc::new(AtomicBool::new(false));
    let watch: IMMNotificationClient = DeviceWatch {
        changed: changed.clone(),
        wake: wake.clone(),
    }
    .into();
    let _ = unsafe { enumerator.RegisterEndpointNotificationCallback(&watch) };
    let mut scratch = Vec::new();
    loop {
        changed.store(false, Ordering::SeqCst);
        let next = match Output::open(&enumerator) {
            Ok(output) => {
                engine.set_rate(output.rate);
                play(&mut engine, &output, &wake, &changed, &mut scratch)
            }
            Err(_) => no_device(&mut engine, &wake, &mut scratch, Some(NO_DEVICE_RETRY)),
        };
        if let Next::Quit = next {
            break;
        }
    }
    let _ = unsafe { enumerator.UnregisterEndpointNotificationCallback(&watch) };
}

/// Plays into `output` until the device changes or goes, or the player quits.
fn play(engine: &mut Engine, output: &Output, wake: &Event, changed: &AtomicBool, scratch: &mut Vec<f32>) -> Next {
    let mut running = false;
    // Frames since the stream started, as its clock counts them.
    let mut written = 0;
    let mut idle_since: Option<Instant> = None;
    loop {
        unsafe {
            if running {
                let handles = [output.event, wake.0];
                let _ = WaitForMultipleObjects(&handles, false, 200);
            } else {
                let _ = WaitForSingleObject(wake.0, 1000);
            }
        }
        if !engine.take_commands() {
            return Next::Quit;
        }
        if changed.load(Ordering::SeqCst) {
            return Next::Reopen;
        }
        let busy = engine.busy();
        if busy && !running {
            unsafe {
                if output.client.Reset().and_then(|()| output.client.Start()).is_err() {
                    return Next::Reopen;
                }
            }
            running = true;
            written = 0;
        }
        if running {
            let Ok(frames) = output.fill(engine, scratch) else {
                return Next::Reopen;
            };
            written += frames;
            // A clock that doesn't answer stops no sound: the delay stays as it was.
            engine.waiting = output.waiting(written).unwrap_or(engine.waiting);
            // Stopped after a while of silence, so the device can sleep.
            if engine.busy() {
                idle_since = None;
            } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= IDLE_STOP {
                let _ = unsafe { output.client.Stop() };
                running = false;
                idle_since = None;
            }
        }
        engine.publish();
    }
}

/// With no output device: keeps time by rendering into nothing, so a song plays on unheard, until
/// `retry` has passed (then the caller looks for a device again).
fn no_device(engine: &mut Engine, wake: &Event, scratch: &mut Vec<f32>, retry: Option<Duration>) -> Next {
    let started = Instant::now();
    let mut last = Instant::now();
    engine.waiting = 0.0;
    loop {
        unsafe { WaitForSingleObject(wake.0, NO_DEVICE_TICK.as_millis() as u32) };
        if !engine.take_commands() {
            return Next::Quit;
        }
        let frames = (last.elapsed().as_secs_f64() * engine.rate as f64) as usize;
        if frames > 0 {
            last += Duration::from_secs_f64(frames as f64 / engine.rate as f64);
            scratch.resize(frames * 2, 0.0);
            engine.render(scratch);
        }
        engine.publish();
        if retry.is_some_and(|r| started.elapsed() >= r) {
            return Next::Reopen;
        }
    }
}

/// Windows' device list couldn't be opened at all: keeps time with no sound until the player quits.
fn without_devices(engine: &mut Engine, wake: &Event) {
    let mut scratch = Vec::new();
    no_device(engine, wake, &mut scratch, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> (Sender<(u64, Command)>, Engine) {
        let (commands, received) = channel();
        let shared = Arc::new(Shared::default());
        (commands, Engine::new(received, shared))
    }

    fn song(frames: usize, rate: u32) -> Arc<Song> {
        let tone = (0..frames).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect::<Vec<_>>();
        Arc::new(Song {
            rate,
            channels: vec![tone],
        })
    }

    #[test]
    fn plays_a_song_to_its_end_and_stops_at_its_start() {
        let (commands, mut engine) = engine();
        commands.send((1, Command::Load(song(48000, 48000)))).unwrap();
        commands.send((2, Command::Play)).unwrap();
        assert!(engine.take_commands());
        assert!(engine.playing);
        assert_eq!(engine.shared.applied.load(Ordering::Relaxed), 2);
        let mut out = vec![0.0; 2 * 30000];
        engine.render(&mut out);
        assert!(out.iter().any(|v| *v != 0.0));
        // A mono song plays on both sides.
        assert_eq!(out[2000], out[2001]);
        engine.render(&mut out);
        assert!(!engine.playing);
        assert_eq!(engine.position, 0.0);
    }

    #[test]
    fn slows_the_song_down() {
        let (commands, mut engine) = engine();
        commands.send((1, Command::Load(song(48000, 44100)))).unwrap();
        commands.send((2, Command::Speed(0.8))).unwrap();
        commands.send((3, Command::Play)).unwrap();
        engine.take_commands();
        let mut out = vec![0.0; 2 * 4800];
        engine.render(&mut out);
        // 0.1 s heard is 0.08 s of song.
        assert!((engine.position / 44100.0 - 0.08).abs() < 1e-9);
    }

    #[test]
    fn tells_how_late_its_sound_is_heard() {
        let (commands, mut engine) = engine();
        commands.send((1, Command::Load(song(48000, 48000)))).unwrap();
        engine.waiting = 0.065;
        engine.take_commands();
        // What the device still holds, and what the limiter does.
        let delay = f64::from_bits(engine.shared.delay.load(Ordering::Relaxed));
        let limiter = engine.limiter.latency() as f64 / FALLBACK_RATE as f64;
        assert!(limiter > 0.0 && (delay - 0.065 - limiter).abs() < 1e-9, "{delay}");
    }

    /// The real audio thread on the default output device, at volume 0 so nothing is heard:
    /// `cargo test plays_on_the_device -- --ignored`.
    #[test]
    #[ignore]
    fn plays_on_the_device_in_real_time() {
        let mut player = Player::start();
        player.set_volume(0.0);
        player.load(song(48000 * 3, 44100));
        assert_eq!(player.position(), 0.0);
        player.play();
        assert!(player.playing());
        std::thread::sleep(Duration::from_millis(1000));
        let position = player.position();
        assert!((position - 1.0).abs() < 0.1, "{position}");
        // At least the buffer it keeps full.
        let delay = player.delay();
        assert!(delay > BUFFER_DURATION as f64 / 1e7 && delay < 0.5, "{delay}");
        player.set_speed(0.5);
        std::thread::sleep(Duration::from_millis(1000));
        let slowed = player.position() - position;
        assert!((slowed - 0.5).abs() < 0.1, "{slowed}");
        player.pause();
        let paused = player.position();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!player.playing());
        assert_eq!(player.position(), paused);
        player.seek(3.0 * 48000.0 / 44100.0 - 0.2);
        player.set_speed(1.0);
        player.play();
        std::thread::sleep(Duration::from_millis(600));
        // It played to its end and stopped at its start.
        assert!(!player.playing());
        assert_eq!(player.position(), 0.0);
        println!("output rate {}", player.rate());
    }

    /// A loud bass tone boosted all the way: playback stays under the ceiling and, once the boost
    /// has glided in, sounds as export renders it.
    #[test]
    fn boosts_the_bass_as_export_does() {
        use super::super::limiter::LIMIT_CEILING;
        use super::super::render::{render, Effects};
        let frames = 96000;
        let tone = (0..frames)
            .map(|i| (std::f32::consts::TAU * 60.0 * i as f32 / 48000.0).sin() * 0.9)
            .collect::<Vec<_>>();
        let song = Arc::new(Song {
            rate: 48000,
            channels: vec![tone],
        });
        let (commands, mut engine) = engine();
        commands.send((1, Command::Load(song.clone()))).unwrap();
        commands.send((2, Command::Bass(BASS_MAX_DB))).unwrap();
        commands.send((3, Command::Play)).unwrap();
        engine.take_commands();
        let mut out = vec![0.0; 2 * frames];
        engine.render(&mut out);
        let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= LIMIT_CEILING + 1e-6, "{peak}");
        let effects = Effects {
            speed: 1.0,
            reverb: 0.0,
            bass: 1.0,
        };
        let rendered = render(&song, &effects, 48000, &|_| {});
        let latency = engine.limiter.latency();
        for i in 60000..frames {
            let expected = rendered.channels[0][i - latency];
            assert!((out[2 * i] - expected).abs() < 1e-3, "{i}: {} {expected}", out[2 * i]);
        }
        // Back at 0, the shelf stops; the limiter has let go of the loud part.
        commands.send((4, Command::Bass(0.0))).unwrap();
        commands.send((5, Command::Play)).unwrap();
        engine.take_commands();
        engine.render(&mut out);
        assert_eq!(engine.shelf_db, 0.0);
        let dry = song.channel(0);
        for i in 60000..frames {
            assert!((out[2 * i] - dry[i - latency]).abs() < 1e-5);
        }
    }

    #[test]
    fn glides_into_the_reverb_and_lets_its_tail_ring() {
        let (commands, mut engine) = engine();
        commands.send((1, Command::Load(song(48000, 48000)))).unwrap();
        commands.send((2, Command::Reverb(1.0))).unwrap();
        commands.send((3, Command::Play)).unwrap();
        engine.take_commands();
        let mut out = vec![0.0; 2 * 48000];
        engine.render(&mut out);
        assert!(engine.reverb_running);
        // The song is over: its tail still rings for a while.
        engine.render(&mut out);
        assert!(out[..20000].iter().any(|v| v.abs() > 1e-4));
        assert!(engine.busy());
        // Four seconds of silence later the reverb has stopped.
        for _ in 0..5 {
            engine.render(&mut out);
        }
        assert!(!engine.busy());
    }
}
