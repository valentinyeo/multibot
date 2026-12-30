use multibot_core::voice::{VoiceTurnPace, audio_level};
use multibot_core::voice_call::{
    CallUtteranceTracker, EchoCoupling, NoiseFloor, ONSET_BARGE_IN_MS, ONSET_SPEECH_MS,
    OnsetDetector, PreRoll, SPEAKER_REF_ACTIVE_RMS, barge_in_threshold,
};

const FRAME_BYTES: usize = 640; // 20 ms of 16 kHz mono PCM16.
const FRAME_MS: u32 = 20;
const PRE_ROLL_MS: u32 = 400;
/// 200 ms: longer than the delay from the speaker through the room to the microphone.
const ECHO_WINDOW_FRAMES: usize = 10;
/// Playback needed before echo is measured, so its delayed start is not mistaken for silence.
const ECHO_SETTLE_FRAMES: u32 = 16;
/// Quiet speaker frames inside a word that do not restart that wait.
const ECHO_SETTLE_GAP_FRAMES: u32 = 3;

#[derive(Debug, Clone)]
pub(crate) enum CallAudioEvent {
    Level(f32),
    BargeIn,
    /// The microphone picked up speech (`true`) or that speech ended (`false`).
    SpeechActive(bool),
    Utterance(String),
    SpeakingStarted,
    SpeakingFinished,
    Error(String),
    Closed,
}

pub(crate) enum CallAudioCommand {
    SetMuted(bool),
    SetTurnPace(VoiceTurnPace),
    /// Opens a spoken reply. Its audio follows as `StreamPcmChunk`s while it downloads.
    StartStreamPlayback,
    /// Whole 16-bit samples of the open reply, played as soon as they arrive.
    StreamPcmChunk(Vec<u8>),
    /// The reply has fully downloaded; `SpeakingFinished` follows once it has played out.
    FinishStreamPlayback,
    StopSpeaking,
    NoteKeyPress,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DuplexSignal {
    Level(f32),
    BargeIn,
    SpeechActive(bool),
    UtteranceReady(Vec<u8>),
}

/// The last 200 ms of a reply as played and as heard. Peaks over the window line up a
/// syllable with its delayed echo, which single frames cannot.
#[derive(Default)]
struct EchoWindow {
    speaker: [f32; ECHO_WINDOW_FRAMES],
    mic: [f32; ECHO_WINDOW_FRAMES],
    pos: usize,
    playing_frames: u32,
    quiet_frames: u32,
}

impl EchoWindow {
    fn push(&mut self, mic_rms: f32, speaker_rms: f32) {
        self.speaker[self.pos] = speaker_rms.max(0.0);
        self.mic[self.pos] = mic_rms;
        self.pos = (self.pos + 1) % ECHO_WINDOW_FRAMES;
        if speaker_rms >= SPEAKER_REF_ACTIVE_RMS {
            self.quiet_frames = 0;
        } else {
            self.quiet_frames = self.quiet_frames.saturating_add(1);
        }
        self.playing_frames = if self.quiet_frames > ECHO_SETTLE_GAP_FRAMES {
            0
        } else {
            self.playing_frames.saturating_add(1)
        };
    }

    fn speaker_peak(&self) -> f32 {
        self.speaker.iter().copied().fold(0.0, f32::max)
    }

    fn mic_peak(&self) -> f32 {
        self.mic.iter().copied().fold(0.0, f32::max)
    }

    fn is_settled(&self) -> bool {
        self.playing_frames >= ECHO_SETTLE_FRAMES
    }
}

pub(crate) struct DuplexProcessor {
    noise_floor: NoiseFloor,
    echo: EchoCoupling,
    echo_window: EchoWindow,
    onset: OnsetDetector,
    preroll: PreRoll,
    tracker: CallUtteranceTracker,
    turn_pace: VoiceTurnPace,
    muted: bool,
    speaking: bool,
    ms_into_reply: u32,
    ms_since_key: u32,
    active_pcm: Vec<u8>,
    last_level: f32,
    pending: Vec<u8>,
}

impl DuplexProcessor {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_pace(VoiceTurnPace::default())
    }

    pub(crate) fn with_pace(turn_pace: VoiceTurnPace) -> Self {
        Self {
            noise_floor: NoiseFloor::new(),
            echo: EchoCoupling::default(),
            echo_window: EchoWindow::default(),
            onset: OnsetDetector::default(),
            preroll: PreRoll::default(),
            tracker: CallUtteranceTracker::default(),
            turn_pace,
            muted: false,
            speaking: false,
            ms_into_reply: 0,
            ms_since_key: u32::MAX,
            active_pcm: Vec::new(),
            last_level: 0.0,
            pending: Vec::new(),
        }
    }

    /// A reply that starts while the user is mid-utterance is interrupted on the next frame.
    pub(crate) fn set_speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
        self.ms_into_reply = 0;
        self.echo_window = EchoWindow::default();
        if speaking {
            self.onset = OnsetDetector::default();
        }
    }

    fn barge_in(&mut self, signals: &mut Vec<DuplexSignal>) {
        self.set_speaking(false);
        signals.push(DuplexSignal::BargeIn);
    }

    fn speech_threshold(&self) -> f32 {
        barge_in_threshold(
            self.noise_floor.value,
            self.echo.expected_echo(self.echo_window.speaker_peak()),
            self.speaking,
            self.echo.is_calibrated(),
            self.ms_into_reply,
        )
    }

    pub(crate) fn set_turn_pace(&mut self, pace: VoiceTurnPace) {
        self.turn_pace = pace;
    }

    pub(crate) fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if muted {
            self.reset_capture();
        }
    }

    pub(crate) fn note_key_press(&mut self) {
        self.ms_since_key = 0;
        self.onset = OnsetDetector::default();
    }

    fn reset_capture(&mut self) {
        self.onset = OnsetDetector::default();
        self.tracker = CallUtteranceTracker::default();
        self.echo_window = EchoWindow::default();
        self.active_pcm.clear();
    }

    /// Steps with a loud speaker while a reply plays and a silent one otherwise.
    #[cfg(test)]
    pub(crate) fn step_frame(&mut self, frame_pcm: &[u8]) -> Vec<DuplexSignal> {
        let speaker_rms = if self.speaking { 4000.0 } else { 0.0 };
        self.step_frame_with_speaker(frame_pcm, speaker_rms)
    }

    /// `speaker_rms` is the loudness of the reply audio playing right now.
    pub(crate) fn step_frame_with_speaker(
        &mut self,
        frame_pcm: &[u8],
        speaker_rms: f32,
    ) -> Vec<DuplexSignal> {
        self.pending.extend_from_slice(frame_pcm);
        let mut signals = Vec::new();
        let mut offset = 0;
        while self.pending.len() - offset >= FRAME_BYTES {
            let frame = self.pending[offset..offset + FRAME_BYTES].to_vec();
            offset += FRAME_BYTES;
            self.step_one(&frame, speaker_rms, &mut signals);
        }
        if offset > 0 {
            let _ = self.pending.drain(..offset);
        }
        signals
    }

    fn step_one(&mut self, frame: &[u8], speaker_rms: f32, signals: &mut Vec<DuplexSignal>) {
        if self.muted {
            self.reset_capture();
            self.ms_since_key = self.ms_since_key.saturating_add(FRAME_MS);
            if self.speaking {
                self.ms_into_reply = self.ms_into_reply.saturating_add(FRAME_MS);
            }
            if self.last_level > 0.0 {
                self.last_level = 0.0;
                signals.push(DuplexSignal::Level(0.0));
            }
            return;
        }
        // The speaker never talks over an open utterance.
        if self.speaking && self.tracker.is_open() {
            self.barge_in(signals);
        }

        let samples: Vec<i16> = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        self.preroll.append(&samples);

        let rms = pcm_rms(frame);
        let level = audio_level(frame);
        self.last_level = level;
        signals.push(DuplexSignal::Level(level));

        self.ms_since_key = self.ms_since_key.saturating_add(FRAME_MS);
        if self.speaking {
            self.ms_into_reply = self.ms_into_reply.saturating_add(FRAME_MS);
        }

        if self.speaking {
            self.echo_window.push(rms, speaker_rms);
            if self.echo_window.is_settled() {
                let threshold = self.speech_threshold();
                self.echo.step(
                    self.echo_window.mic_peak(),
                    self.noise_floor.value,
                    self.echo_window.speaker_peak(),
                    threshold,
                    self.onset.is_active(),
                );
            }
        } else {
            self.noise_floor.step(rms);
        }
        let threshold = self.speech_threshold();

        if !self.tracker.is_open()
            && self
                .onset
                .step(rms, FRAME_MS, threshold, self.ms_since_key, self.speaking)
        {
            self.tracker.open();
            self.active_pcm.clear();
            self.active_pcm
                .extend_from_slice(&self.preroll.copy_last_pcm_bytes(PRE_ROLL_MS));
            // Seed the utterance with the speech the onset already confirmed, so short
            // utterances are not rejected after opening.
            let confirmed_ms = if self.speaking {
                ONSET_BARGE_IN_MS
            } else {
                ONSET_SPEECH_MS
            };
            let _ = self
                .tracker
                .step_with_pace(rms, threshold, confirmed_ms, self.turn_pace);
            signals.push(DuplexSignal::SpeechActive(true));
            if self.speaking {
                self.barge_in(signals);
                // If echo caused this, for example after headphones were unplugged, what was
                // learned is wrong and would cut every later reply too.
                self.echo = EchoCoupling::default();
            }
        } else if self.tracker.is_open() {
            self.active_pcm.extend_from_slice(frame);
            match self
                .tracker
                .step_with_pace(rms, threshold, FRAME_MS, self.turn_pace)
            {
                Some(true) => {
                    signals.push(DuplexSignal::SpeechActive(false));
                    signals
                        .push(DuplexSignal::UtteranceReady(std::mem::take(&mut self.active_pcm)));
                }
                Some(false) => {
                    signals.push(DuplexSignal::SpeechActive(false));
                    self.active_pcm.clear();
                }
                None => {}
            }
        }
    }
}

/// Bytes handed to the speaker per buffer: 40 ms at 24 kHz, so the loudness shared with the
/// microphone follows single syllables.
#[cfg(any(target_os = "windows", test))]
const PLAY_SLICE_BYTES: usize = 1920;

/// Speech audio of the open reply that the speaker has not taken yet. Full slices leave as soon
/// as they exist; a shorter tail leaves only when the speaker is about to run dry or the reply
/// has finished downloading, so the first syllable plays without waiting for a full slice.
#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
struct StreamQueue {
    bytes: std::collections::VecDeque<u8>,
    finished: bool,
}

#[cfg(any(target_os = "windows", test))]
impl StreamQueue {
    fn push(&mut self, pcm: &[u8]) {
        self.bytes.extend(pcm);
    }

    fn finish(&mut self) {
        self.finished = true;
    }

    /// The next buffer for the speaker. `running_low` means the speaker has under two
    /// buffers queued.
    fn next_slice(&mut self, running_low: bool) -> Option<Vec<u8>> {
        let whole = self.bytes.len() & !1;
        let take = if whole >= PLAY_SLICE_BYTES {
            PLAY_SLICE_BYTES
        } else if whole > 0 && (running_low || self.finished) {
            whole
        } else {
            return None;
        };
        Some(self.bytes.drain(..take).collect())
    }

    /// The reply finished downloading and every whole sample has gone to the speaker.
    fn drained(&self) -> bool {
        self.finished && self.bytes.len() < 2
    }
}

fn pcm_rms(pcm: &[u8]) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for pair in pcm.as_chunks::<2>().0 {
        let sample = f64::from(i16::from_le_bytes(*pair));
        sum += sample * sample;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64).sqrt() as f32
    }
}

#[cfg(target_os = "windows")]
#[allow(unused_imports)]
pub(crate) use windows_audio::VoiceCallAudio;

#[cfg(not(target_os = "windows"))]
#[allow(unused_imports)]
pub(crate) use stub_audio::VoiceCallAudio;

#[cfg(not(target_os = "windows"))]
mod stub_audio {
    use super::{CallAudioCommand, CallAudioEvent};
    use anyhow::{Result, bail};
    use multibot_core::voice::VoiceSettings;
    use tokio::sync::mpsc::UnboundedSender;

    pub(crate) struct VoiceCallAudio;

    impl VoiceCallAudio {
        pub(crate) fn start(
            _config: VoiceSettings,
            _events: UnboundedSender<CallAudioEvent>,
        ) -> Result<Self> {
            bail!("Live voice call audio is available on Windows only.")
        }

        pub(crate) fn send(&self, _command: CallAudioCommand) {}
    }

    impl Drop for VoiceCallAudio {
        fn drop(&mut self) {}
    }
}

#[cfg(target_os = "windows")]
mod windows_audio {
    use super::{CallAudioCommand, CallAudioEvent, DuplexProcessor, DuplexSignal, StreamQueue};
    use anyhow::{Result, bail};
    use multibot_core::voice::{VoiceSettings, VoiceTurnPace, transcribe_pcm};
    use multibot_core::voice_call::DEEPGRAM_TTS_SAMPLE_RATE;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    };
    use std::thread::JoinHandle;
    use tokio::sync::mpsc::UnboundedSender;

    type Handle = *mut c_void;

    const INPUT_RATE: u32 = 16_000;
    const INPUT_FRAME_BYTES: usize = 640; // 20 ms of 16 kHz mono PCM16.
    const INPUT_BUFFERS: usize = 8;
    const MAX_PENDING_BUFFERS: usize = 4;
    const HEADER_BYTES: u32 = std::mem::size_of::<WaveHeader>() as u32;
    const CALLBACK_EVENT: u32 = 0x0005_0000;
    const WHDR_DONE: u32 = 0x0001;
    const WAVE_MAPPER: u32 = u32::MAX;

    #[repr(C, packed(1))]
    struct WaveFormat {
        tag: u16,
        channels: u16,
        samples_per_sec: u32,
        bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        extra_size: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct WaveHeader {
        data: *mut u8,
        buffer_length: u32,
        bytes_recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut WaveHeader,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveInOpen(
            input: *mut Handle,
            device: u32,
            format: *const WaveFormat,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveInPrepareHeader(input: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInUnprepareHeader(input: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInAddBuffer(input: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInStart(input: Handle) -> u32;
        fn waveInStop(input: Handle) -> u32;
        fn waveInReset(input: Handle) -> u32;
        fn waveInClose(input: Handle) -> u32;
        fn waveOutOpen(
            output: *mut Handle,
            device: u32,
            format: *const WaveFormat,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveOutPrepareHeader(output: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutUnprepareHeader(output: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutWrite(output: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveOutReset(output: Handle) -> u32;
        fn waveOutClose(output: Handle) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(
            attributes: *const c_void,
            manual_reset: i32,
            initial: i32,
            name: *const u16,
        ) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn WaitForMultipleObjects(
            count: u32,
            handles: *const Handle,
            all: i32,
            timeout: u32,
        ) -> u32;
    }

    enum MicCommand {
        SetMuted(bool),
        SetTurnPace(VoiceTurnPace),
        NoteKeyPress,
        SetSpeaking(bool),
        Stop,
    }

    enum TtsCommand {
        Start,
        Chunk(Vec<u8>),
        Finish,
        StopSpeaking,
        Stop,
    }

    /// The microphone thread's side of the speaker thread.
    struct SpeakerLink {
        wake: Handle,
        commands: Sender<TtsCommand>,
        /// Loudness of the audio playing now, as `f32` bits.
        rms: Arc<AtomicU32>,
    }

    pub(crate) struct VoiceCallAudio {
        mic_tx: Sender<MicCommand>,
        tts_tx: Sender<TtsCommand>,
        stop: usize,
        wake: usize,
        stopped: Arc<AtomicBool>,
        mic_thread: Option<JoinHandle<()>>,
        tts_thread: Option<JoinHandle<()>>,
    }

    impl VoiceCallAudio {
        pub(crate) fn start(
            config: VoiceSettings,
            events: UnboundedSender<CallAudioEvent>,
        ) -> Result<Self> {
            let stop = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if stop.is_null() {
                bail!("Could not create the voice call stop event.");
            }
            let wake = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
            if wake.is_null() {
                unsafe {
                    CloseHandle(stop);
                }
                bail!("Could not create the voice call speaker event.");
            }
            let stopped = Arc::new(AtomicBool::new(false));
            let (mic_tx, mic_rx) = mpsc::channel::<MicCommand>();
            let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
            let (stt_tx, stt_rx) = mpsc::sync_channel::<Vec<u8>>(4);

            let turn_pace = config.turn_pace;
            let stt_events = events.clone();
            let stt_stopped = stopped.clone();
            // The transcription worker is detached: it can be inside a network request,
            // so shutdown never blocks waiting for it to finish.
            let stt_spawn = std::thread::Builder::new()
                .name("voice-call-stt".into())
                .spawn(move || stt_loop(config, stt_rx, &stt_events, &stt_stopped));
            if stt_spawn.is_err() {
                unsafe {
                    CloseHandle(stop);
                    CloseHandle(wake);
                }
                bail!("Could not start the voice call transcription worker.");
            }

            let tts_stop = stop as usize;
            let tts_wake = wake as usize;
            let tts_events = events.clone();
            let tts_mic = mic_tx.clone();
            let tts_stopped = stopped.clone();
            let speaker_rms = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
            let tts_rms = speaker_rms.clone();
            let tts_spawn = std::thread::Builder::new()
                .name("voice-call-tts".into())
                .spawn(move || {
                    tts_loop(
                        tts_stop as Handle,
                        tts_wake as Handle,
                        tts_rx,
                        &tts_events,
                        &tts_mic,
                        &tts_stopped,
                        &tts_rms,
                    );
                });
            let tts_thread = match tts_spawn {
                Ok(thread) => thread,
                Err(_) => {
                    drop(stt_tx);
                    unsafe {
                        CloseHandle(stop);
                        CloseHandle(wake);
                    }
                    bail!("Could not start the voice call speaker worker.");
                }
            };

            let mic_stop = stop as usize;
            let mic_wake = wake as usize;
            let mic_events = events.clone();
            let mic_tts = tts_tx.clone();
            let mic_spawn = std::thread::Builder::new()
                .name("voice-call-mic".into())
                .spawn(move || {
                    mic_loop(
                        mic_stop as Handle,
                        &SpeakerLink {
                            wake: mic_wake as Handle,
                            commands: mic_tts,
                            rms: speaker_rms,
                        },
                        mic_rx,
                        stt_tx,
                        &mic_events,
                        turn_pace,
                    );
                });
            match mic_spawn {
                Ok(mic_thread) => Ok(Self {
                    mic_tx,
                    tts_tx,
                    stop: stop as usize,
                    wake: wake as usize,
                    stopped,
                    mic_thread: Some(mic_thread),
                    tts_thread: Some(tts_thread),
                }),
                Err(_) => {
                    stopped.store(true, Ordering::Release);
                    let _ = tts_tx.send(TtsCommand::Stop);
                    unsafe {
                        SetEvent(stop);
                        SetEvent(wake);
                    }
                    let _ = tts_thread.join();
                    unsafe {
                        CloseHandle(stop);
                        CloseHandle(wake);
                    }
                    bail!("Could not start the voice call microphone worker.");
                }
            }
        }

        pub(crate) fn send(&self, command: CallAudioCommand) {
            match command {
                CallAudioCommand::SetMuted(muted) => {
                    let _ = self.mic_tx.send(MicCommand::SetMuted(muted));
                }
                CallAudioCommand::SetTurnPace(pace) => {
                    let _ = self.mic_tx.send(MicCommand::SetTurnPace(pace));
                }
                CallAudioCommand::StartStreamPlayback => self.send_tts(TtsCommand::Start),
                CallAudioCommand::StreamPcmChunk(pcm) => self.send_tts(TtsCommand::Chunk(pcm)),
                CallAudioCommand::FinishStreamPlayback => self.send_tts(TtsCommand::Finish),
                CallAudioCommand::StopSpeaking => self.send_tts(TtsCommand::StopSpeaking),
                CallAudioCommand::NoteKeyPress => {
                    let _ = self.mic_tx.send(MicCommand::NoteKeyPress);
                }
                CallAudioCommand::Stop => {
                    self.stopped.store(true, Ordering::Release);
                    let _ = self.mic_tx.send(MicCommand::Stop);
                    let _ = self.tts_tx.send(TtsCommand::Stop);
                    unsafe {
                        SetEvent(self.stop as Handle);
                        SetEvent(self.wake as Handle);
                    }
                }
            }
        }

        fn send_tts(&self, command: TtsCommand) {
            if self.tts_tx.send(command).is_ok() {
                unsafe {
                    SetEvent(self.wake as Handle);
                }
            }
        }
    }

    impl Drop for VoiceCallAudio {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.mic_tx.send(MicCommand::Stop);
            let _ = self.tts_tx.send(TtsCommand::Stop);
            unsafe {
                SetEvent(self.stop as Handle);
                SetEvent(self.wake as Handle);
            }
            if let Some(thread) = self.mic_thread.take() {
                let _ = thread.join();
            }
            if let Some(thread) = self.tts_thread.take() {
                let _ = thread.join();
            }
            unsafe {
                CloseHandle(self.stop as Handle);
                CloseHandle(self.wake as Handle);
            }
        }
    }

    fn stt_loop(
        config: VoiceSettings,
        rx: Receiver<Vec<u8>>,
        events: &UnboundedSender<CallAudioEvent>,
        stopped: &AtomicBool,
    ) {
        while let Ok(pcm) = rx.recv() {
            if stopped.load(Ordering::Acquire) || events.is_closed() {
                break;
            }
            match transcribe_pcm(&config, &pcm) {
                Ok(text) => {
                    if events.send(CallAudioEvent::Utterance(text)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = events.send(CallAudioEvent::Error(err.to_string()));
                }
            }
        }
    }

    fn mic_loop(
        stop: Handle,
        speaker: &SpeakerLink,
        mic_rx: Receiver<MicCommand>,
        stt_tx: SyncSender<Vec<u8>>,
        events: &UnboundedSender<CallAudioEvent>,
        turn_pace: VoiceTurnPace,
    ) {
        if let Err(err) = record(stop, speaker, &mic_rx, &stt_tx, events, turn_pace) {
            let _ = events.send(CallAudioEvent::Error(err.to_string()));
        }
        let _ = events.send(CallAudioEvent::Closed);
    }

    struct InputDevice {
        input: Handle,
        event: Handle,
        headers: Box<[WaveHeader; INPUT_BUFFERS]>,
        buffers: Box<[[u8; INPUT_FRAME_BYTES]; INPUT_BUFFERS]>,
        prepared: usize,
    }

    impl Drop for InputDevice {
        fn drop(&mut self) {
            unsafe {
                if !self.input.is_null() {
                    waveInStop(self.input);
                    waveInReset(self.input);
                    for header in &mut self.headers[..self.prepared] {
                        waveInUnprepareHeader(self.input, header, HEADER_BYTES);
                    }
                    waveInClose(self.input);
                }
                CloseHandle(self.event);
            }
        }
    }

    fn record(
        stop: Handle,
        speaker: &SpeakerLink,
        mic_rx: &Receiver<MicCommand>,
        stt_tx: &SyncSender<Vec<u8>>,
        events: &UnboundedSender<CallAudioEvent>,
        turn_pace: VoiceTurnPace,
    ) -> Result<()> {
        let audio_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if audio_event.is_null() {
            bail!("Could not create the voice call microphone event.");
        }
        let mut device = InputDevice {
            input: null_mut(),
            event: audio_event,
            headers: Box::new(std::array::from_fn(|_| WaveHeader::default())),
            buffers: Box::new([[0u8; INPUT_FRAME_BYTES]; INPUT_BUFFERS]),
            prepared: 0,
        };
        let format = WaveFormat {
            tag: 1,
            channels: 1,
            samples_per_sec: INPUT_RATE,
            bytes_per_sec: INPUT_RATE * 2,
            block_align: 2,
            bits_per_sample: 16,
            extra_size: 0,
        };
        let mut processor = DuplexProcessor::with_pace(turn_pace);
        let mut next = 0usize;
        let handles = [stop, audio_event];
        unsafe {
            if waveInOpen(
                &mut device.input,
                WAVE_MAPPER,
                &format,
                audio_event as usize,
                0,
                CALLBACK_EVENT,
            ) != 0
            {
                bail!(
                    "Cannot open the microphone at 16 kHz. Check your Windows microphone and privacy settings."
                );
            }
            for i in 0..INPUT_BUFFERS {
                device.headers[i].data = device.buffers[i].as_mut_ptr();
                device.headers[i].buffer_length = INPUT_FRAME_BYTES as u32;
                if waveInPrepareHeader(device.input, &mut device.headers[i], HEADER_BYTES) != 0 {
                    bail!("Could not prepare the voice call microphone buffer.");
                }
                device.prepared += 1;
                if waveInAddBuffer(device.input, &mut device.headers[i], HEADER_BYTES) != 0 {
                    bail!("Could not queue the voice call microphone buffer.");
                }
            }
            if waveInStart(device.input) != 0 {
                bail!("Could not start the voice call microphone.");
            }
            loop {
                while let Ok(command) = mic_rx.try_recv() {
                    match command {
                        MicCommand::SetMuted(muted) => processor.set_muted(muted),
                        MicCommand::SetTurnPace(pace) => processor.set_turn_pace(pace),
                        MicCommand::NoteKeyPress => processor.note_key_press(),
                        MicCommand::SetSpeaking(speaking) => processor.set_speaking(speaking),
                        MicCommand::Stop => return Ok(()),
                    }
                }
                let result = WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX);
                if result == 0 {
                    waveInStop(device.input);
                    waveInReset(device.input);
                    return Ok(());
                }
                if result != 1 {
                    bail!("The voice call microphone stopped responding.");
                }
                for _ in 0..INPUT_BUFFERS {
                    let header = &mut device.headers[next];
                    if std::ptr::read_volatile(&header.flags) & WHDR_DONE == 0 {
                        break;
                    }
                    let count = header.bytes_recorded as usize;
                    let chunk = &device.buffers[next][..count.min(INPUT_FRAME_BYTES)];
                    if count > 0 {
                        let speaker_rms = f32::from_bits(speaker.rms.load(Ordering::Relaxed));
                        for signal in processor.step_frame_with_speaker(chunk, speaker_rms) {
                            match signal {
                                DuplexSignal::Level(level) => {
                                    let _ = events.send(CallAudioEvent::Level(level));
                                }
                                DuplexSignal::BargeIn => {
                                    let _ = events.send(CallAudioEvent::BargeIn);
                                    let _ = speaker.commands.send(TtsCommand::StopSpeaking);
                                    SetEvent(speaker.wake);
                                }
                                DuplexSignal::SpeechActive(active) => {
                                    let _ = events.send(CallAudioEvent::SpeechActive(active));
                                }
                                DuplexSignal::UtteranceReady(pcm) => {
                                    let _ = stt_tx.try_send(pcm);
                                }
                            }
                        }
                    }
                    if waveInAddBuffer(device.input, header, HEADER_BYTES) != 0 {
                        bail!("Could not requeue the voice call microphone buffer.");
                    }
                    next = (next + 1) % INPUT_BUFFERS;
                }
            }
        }
    }

    struct PlayBuffer {
        header: Box<WaveHeader>,
        _pcm: Vec<u8>,
        rms: f32,
    }

    struct WaveOut {
        output: Handle,
        pending: VecDeque<PlayBuffer>,
    }

    impl WaveOut {
        fn open(event: Handle) -> Result<Self> {
            let format = WaveFormat {
                tag: 1,
                channels: 1,
                samples_per_sec: DEEPGRAM_TTS_SAMPLE_RATE,
                bytes_per_sec: DEEPGRAM_TTS_SAMPLE_RATE * 2,
                block_align: 2,
                bits_per_sample: 16,
                extra_size: 0,
            };
            let mut output: Handle = null_mut();
            let rc = unsafe {
                waveOutOpen(
                    &mut output,
                    WAVE_MAPPER,
                    &format,
                    event as usize,
                    0,
                    CALLBACK_EVENT,
                )
            };
            if rc != 0 || output.is_null() {
                bail!(
                    "Cannot open the speaker for voice call audio. Check your Windows audio output."
                );
            }
            Ok(Self {
                output,
                pending: VecDeque::new(),
            })
        }

        fn submit(&mut self, pcm: &[u8]) -> Result<()> {
            let mut data = pcm.to_vec();
            let mut header: Box<WaveHeader> = Box::default();
            header.data = data.as_mut_ptr();
            header.buffer_length = data.len() as u32;
            let rc = unsafe { waveOutPrepareHeader(self.output, &mut *header, HEADER_BYTES) };
            if rc != 0 {
                bail!("Could not prepare the voice call speaker buffer.");
            }
            let rc = unsafe { waveOutWrite(self.output, &mut *header, HEADER_BYTES) };
            if rc != 0 {
                unsafe {
                    waveOutUnprepareHeader(self.output, &mut *header, HEADER_BYTES);
                }
                bail!("Could not queue the voice call speaker buffer.");
            }
            self.pending.push_back(PlayBuffer {
                header,
                _pcm: data,
                rms: super::pcm_rms(pcm),
            });
            Ok(())
        }

        /// Loudness of the buffer playing now, or 0 when the speaker is idle.
        fn current_rms(&self) -> f32 {
            self.pending.front().map_or(0.0, |buffer| buffer.rms)
        }

        fn reap(&mut self) {
            while let Some(front) = self.pending.front() {
                let flags = unsafe { std::ptr::read_volatile(&front.header.flags) };
                if flags & WHDR_DONE == 0 {
                    break;
                }
                if let Some(mut done) = self.pending.pop_front() {
                    unsafe {
                        waveOutUnprepareHeader(self.output, &mut *done.header, HEADER_BYTES);
                    }
                }
            }
        }

        fn stop(&mut self) {
            unsafe {
                waveOutReset(self.output);
            }
            while let Some(mut buffer) = self.pending.pop_front() {
                unsafe {
                    waveOutUnprepareHeader(self.output, &mut *buffer.header, HEADER_BYTES);
                }
            }
        }
    }

    impl Drop for WaveOut {
        fn drop(&mut self) {
            self.stop();
            unsafe {
                waveOutClose(self.output);
            }
        }
    }

    fn tts_loop(
        stop: Handle,
        wake: Handle,
        rx: Receiver<TtsCommand>,
        events: &UnboundedSender<CallAudioEvent>,
        mic_tx: &Sender<MicCommand>,
        stopped: &AtomicBool,
        speaker_rms: &AtomicU32,
    ) {
        let silence = || speaker_rms.store(0.0_f32.to_bits(), Ordering::Relaxed);
        let play_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if play_event.is_null() {
            let _ = events.send(CallAudioEvent::Error(
                "Could not create the voice call speaker event.".into(),
            ));
            return;
        }
        let mut out = match WaveOut::open(play_event) {
            Ok(out) => out,
            Err(err) => {
                let _ = events.send(CallAudioEvent::Error(err.to_string()));
                unsafe {
                    CloseHandle(play_event);
                }
                return;
            }
        };
        'replies: loop {
            // Idle: sleep on the channel. Chunks of a reply that was already stopped, for
            // example by a barge-in, land here and are dropped.
            loop {
                match rx.recv() {
                    Ok(TtsCommand::Start) => break,
                    Ok(TtsCommand::Chunk(_) | TtsCommand::Finish | TtsCommand::StopSpeaking) => {}
                    Ok(TtsCommand::Stop) | Err(_) => break 'replies,
                }
            }
            if stopped.load(Ordering::Acquire) {
                break;
            }
            let _ = events.send(CallAudioEvent::SpeakingStarted);
            let _ = mic_tx.send(MicCommand::SetSpeaking(true));
            let mut queue = StreamQueue::default();
            let mut exit = false;
            'play: loop {
                // `wake` auto-resets, so one signal can stand for many commands: drain them all.
                while let Ok(command) = rx.try_recv() {
                    match command {
                        TtsCommand::Start => {
                            out.stop();
                            silence();
                            queue = StreamQueue::default();
                        }
                        TtsCommand::Chunk(pcm) => queue.push(&pcm),
                        TtsCommand::Finish => queue.finish(),
                        TtsCommand::StopSpeaking => break 'play,
                        TtsCommand::Stop => {
                            exit = true;
                            break 'play;
                        }
                    }
                }
                out.reap();
                while out.pending.len() < MAX_PENDING_BUFFERS {
                    let Some(slice) = queue.next_slice(out.pending.len() < 2) else {
                        break;
                    };
                    if let Err(err) = out.submit(&slice) {
                        let _ = events.send(CallAudioEvent::Error(err.to_string()));
                        break 'play;
                    }
                }
                speaker_rms.store(out.current_rms().to_bits(), Ordering::Relaxed);
                // A download stall can empty the speaker mid-reply; only the end of the
                // download plus an empty speaker ends playback.
                if queue.drained() && out.pending.is_empty() {
                    break 'play;
                }
                let handles = [play_event, wake, stop];
                let result = unsafe { WaitForMultipleObjects(3, handles.as_ptr(), 0, u32::MAX) };
                match result {
                    0 | 1 => {}
                    2 => {
                        exit = true;
                        break 'play;
                    }
                    _ => {
                        let _ = events.send(CallAudioEvent::Error(
                            "The voice call speaker stopped responding.".into(),
                        ));
                        break 'play;
                    }
                }
            }
            out.stop();
            silence();
            let _ = events.send(CallAudioEvent::SpeakingFinished);
            let _ = mic_tx.send(MicCommand::SetSpeaking(false));
            if exit {
                break;
            }
        }
        drop(out);
        unsafe {
            CloseHandle(play_event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use multibot_core::voice_call::CALL_SILENCE_END_MS;

    /// Quiet frames that end a short turn at the default pace.
    const END_FRAMES: usize = (CALL_SILENCE_END_MS / FRAME_MS) as usize;

    fn uttered(signals: &[DuplexSignal]) -> bool {
        signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_)))
    }

    fn frame(amplitude: i16) -> Vec<u8> {
        amplitude.to_le_bytes().repeat(FRAME_BYTES / 2)
    }

    fn feed(processor: &mut DuplexProcessor, amplitude: i16, frames: usize) -> Vec<DuplexSignal> {
        let pcm = frame(amplitude);
        let mut signals = Vec::new();
        for _ in 0..frames {
            signals.extend(processor.step_frame(&pcm));
        }
        signals
    }

    #[test]
    fn barge_in_fires_during_playback_and_keeps_preroll() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let echo_signals = feed(&mut processor, 500, 30);
        assert!(!echo_signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::BargeIn)));

        let mut barge_in = false;
        let loud = frame(6000);
        for _ in 0..12 {
            let signals = processor.step_frame(&loud);
            if signals
                .iter()
                .any(|s| matches!(s, DuplexSignal::BargeIn))
            {
                barge_in = true;
            }
        }
        assert!(barge_in, "loud speech during TTS playback must barge in");

        let mut uttered = None;
        for _ in 0..END_FRAMES {
            let signals = processor.step_frame(&frame(0));
            if let Some(pcm) = signals.into_iter().find_map(|signal| match signal {
                DuplexSignal::UtteranceReady(pcm) => Some(pcm),
                _ => None,
            }) {
                uttered = Some(pcm);
            }
        }
        let pcm = uttered.expect("barge-in speech must be transcribed");
        assert_eq!(i16::from_le_bytes([pcm[0], pcm[1]]), 500);
        assert!(pcm
            .as_chunks::<2>()
            .0
            .iter()
            .any(|pair| i16::from_le_bytes(*pair) == 6000));
    }

    fn barged(signals: &[DuplexSignal]) -> bool {
        signals.iter().any(|s| matches!(s, DuplexSignal::BargeIn))
    }

    /// Feeds one microphone and speaker loudness per 20 ms frame and returns how many frames
    /// it took to interrupt the reply.
    fn frames_to_barge_in(
        processor: &mut DuplexProcessor,
        frames: impl IntoIterator<Item = (i16, f32)>,
    ) -> Option<usize> {
        frames
            .into_iter()
            .position(|(mic, speaker)| {
                barged(&processor.step_frame_with_speaker(&frame(mic), speaker))
            })
            .map(|index| index + 1)
    }

    const LOUD_REPLY: f32 = 4000.0;

    /// A word with a 20 ms consonant dip down to the echo level, spoken over a loud reply.
    fn word(voice: i16, echo: i16) -> impl Iterator<Item = (i16, f32)> {
        [voice, voice, voice, echo, voice, voice, voice, voice]
            .into_iter()
            .map(|mic| (mic, LOUD_REPLY))
    }

    #[test]
    fn a_word_interrupts_on_headphones_within_160ms() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let echo = [(120, LOUD_REPLY); 30];
        assert_eq!(frames_to_barge_in(&mut processor, echo), None);
        let frames = frames_to_barge_in(&mut processor, word(1200, 120));
        assert!(frames.is_some_and(|n| n <= 8), "{frames:?}");
    }

    #[test]
    fn a_word_interrupts_over_laptop_speakers_and_is_captured() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let echo = [(900, LOUD_REPLY); 100];
        assert_eq!(frames_to_barge_in(&mut processor, echo), None);
        let frames = frames_to_barge_in(&mut processor, word(2200, 900));
        assert!(frames.is_some_and(|n| n <= 8), "{frames:?}");

        let _ = feed(&mut processor, 2200, 10);
        assert!(uttered(&feed(&mut processor, 0, END_FRAMES)));
    }

    #[test]
    fn delayed_syllables_of_the_reply_never_interrupt_it() {
        // Syllables of 160 ms with 60 ms gaps, heard back 160 ms after they are played.
        let playing = |index: usize| index % 11 < 8;
        let echo = (0..250usize).map(|index| {
            let heard = index.checked_sub(8).is_some_and(playing);
            (
                if heard { 900 } else { 100 },
                if playing(index) { LOUD_REPLY } else { 0.0 },
            )
        });
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        assert_eq!(frames_to_barge_in(&mut processor, echo), None);
    }

    #[test]
    fn a_soft_voice_interrupts_while_the_reply_pauses() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let reply_then_pause = [(900, LOUD_REPLY); 40]
            .into_iter()
            .chain([(100, 0.0); 10]);
        assert_eq!(frames_to_barge_in(&mut processor, reply_then_pause), None);
        assert_eq!(
            frames_to_barge_in(&mut processor, [(800, 0.0); 10]),
            Some(6)
        );
    }

    #[test]
    fn a_reply_that_starts_over_the_user_stops_on_the_next_frame() {
        let mut processor = DuplexProcessor::new();
        let _ = feed(&mut processor, 4000, 15);
        processor.set_speaking(true);
        assert!(barged(&processor.step_frame(&frame(4000))));
        assert!(!barged(&feed(&mut processor, 4000, 10)), "one signal is enough");
        assert!(uttered(&feed(&mut processor, 0, END_FRAMES)));
    }

    #[test]
    fn soft_attempts_never_push_the_gate_out_of_reach() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        assert_eq!(
            frames_to_barge_in(&mut processor, [(900, LOUD_REPLY); 40]),
            None
        );
        for _ in 0..20 {
            let attempt = [(1200, LOUD_REPLY); 4]
                .into_iter()
                .chain([(900, LOUD_REPLY); 6]);
            assert_eq!(frames_to_barge_in(&mut processor, attempt), None);
        }
        let frames = frames_to_barge_in(&mut processor, word(2200, 900));
        assert!(frames.is_some_and(|n| n <= 8), "{frames:?}");
    }

    #[test]
    fn switching_from_headphones_to_speakers_cuts_at_most_one_reply() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let headphones = [(120, LOUD_REPLY); 40];
        assert_eq!(frames_to_barge_in(&mut processor, headphones), None);
        let speakers = [(900, LOUD_REPLY); 100];
        assert!(frames_to_barge_in(&mut processor, speakers).is_some());

        let _ = feed(&mut processor, 0, END_FRAMES);
        processor.set_speaking(true);
        assert_eq!(frames_to_barge_in(&mut processor, speakers), None);
    }

    #[test]
    fn quiet_room_noise_and_tts_echo_do_not_trigger() {
        let mut processor = DuplexProcessor::new();
        processor.set_speaking(true);
        let mut signals = feed(&mut processor, 300, 30);
        signals.extend(feed(&mut processor, 120, 30));
        signals.extend(feed(&mut processor, 0, 60));
        assert!(!signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::BargeIn | DuplexSignal::UtteranceReady(_))));
    }

    #[test]
    fn key_press_suppresses_onset_for_400ms() {
        let mut processor = DuplexProcessor::new();
        processor.note_key_press();
        let _ = feed(&mut processor, 4000, 19);
        let signals = feed(&mut processor, 0, 60);
        assert!(!signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));

        let _ = feed(&mut processor, 4000, 24);
        let signals = feed(&mut processor, 0, END_FRAMES);
        assert!(signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));
    }

    #[test]
    fn utterance_needs_the_full_silence_window_and_discards_short_clicks() {
        let mut processor = DuplexProcessor::new();
        let _ = feed(&mut processor, 4000, 12);
        let mut signals = Vec::new();
        // 59 quiet 20 ms frames (1,180 ms) keep the turn open; the 60th (1,200 ms) ends it.
        for _ in 0..END_FRAMES - 1 {
            signals.extend(processor.step_frame(&frame(0)));
            assert!(!signals
                .iter()
                .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));
        }
        let last = processor.step_frame(&frame(0));
        assert!(last
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));

        let mut short = DuplexProcessor::new();
        let _ = feed(&mut short, 4000, 11);
        let short_signals = feed(&mut short, 0, END_FRAMES + 10);
        assert!(!short_signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));

        let mut click = DuplexProcessor::new();
        let _ = feed(&mut click, 4000, 5);
        let click_signals = feed(&mut click, 0, END_FRAMES + 10);
        assert!(!click_signals
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_))));
    }

    #[test]
    fn balanced_pace_keeps_the_turn_open_through_thinking_pauses() {
        let mut processor = DuplexProcessor::new();
        let _ = feed(&mut processor, 4000, 20);
        assert!(!uttered(&feed(&mut processor, 0, 45)), "900 ms pause");
        assert!(!uttered(&feed(&mut processor, 4000, 20)));
        assert!(uttered(&feed(&mut processor, 0, END_FRAMES)));

        // 3.2 s of speech earns the longer window: 1,400 ms stays open, 1,660 ms ends it.
        let mut long = DuplexProcessor::new();
        assert!(!uttered(&feed(&mut long, 4000, 160)));
        assert!(!uttered(&feed(&mut long, 0, 70)), "1,400 ms pause");
        assert!(uttered(&feed(&mut long, 0, 13)));
    }

    #[test]
    fn turn_pace_changes_apply_to_the_live_call() {
        let mut processor = DuplexProcessor::with_pace(VoiceTurnPace::Snappy);
        let _ = feed(&mut processor, 4000, 20);
        assert!(uttered(&feed(&mut processor, 0, 38)), "Snappy ends at 750 ms");

        processor.set_turn_pace(VoiceTurnPace::Patient);
        let _ = feed(&mut processor, 4000, 20);
        assert!(!uttered(&feed(&mut processor, 0, 84)), "1,680 ms stays open");
        assert!(uttered(&feed(&mut processor, 0, 1)));
    }

    #[test]
    fn speech_activity_brackets_every_turn_even_discarded_ones() {
        let activity = |signals: Vec<DuplexSignal>| -> Vec<bool> {
            signals
                .into_iter()
                .filter_map(|signal| match signal {
                    DuplexSignal::SpeechActive(active) => Some(active),
                    _ => None,
                })
                .collect()
        };
        // 20 loud frames are a real turn; 11 are too short and get discarded.
        for loud_frames in [20, 11] {
            let mut processor = DuplexProcessor::new();
            assert_eq!(
                activity(feed(&mut processor, 4000, loud_frames)),
                [true]
            );
            assert_eq!(activity(feed(&mut processor, 0, END_FRAMES)), [false]);
        }
    }

    #[test]
    fn stream_queue_plays_the_first_syllable_at_once_then_full_slices() {
        let mut queue = StreamQueue::default();
        assert_eq!(queue.next_slice(true), None);
        queue.push(&[1, 0, 2, 0, 3]);
        assert_eq!(queue.next_slice(false), None, "a short tail waits while audio plays");
        assert_eq!(queue.next_slice(true), Some(vec![1, 0, 2, 0]));
        assert!(!queue.drained());

        queue.push(&[0u8; PLAY_SLICE_BYTES + 1]);
        let slice = queue.next_slice(false).expect("a full slice leaves at once");
        assert_eq!(slice.len(), PLAY_SLICE_BYTES);
        assert_eq!(slice[0], 3, "the held odd byte leads the next slice");
        assert_eq!(queue.next_slice(false), None);
        assert!(!queue.drained());

        queue.finish();
        assert_eq!(queue.next_slice(false), Some(vec![0, 0]));
        assert!(queue.drained());
        assert_eq!(queue.next_slice(true), None);
    }

    #[test]
    fn stream_queue_is_drained_only_after_finish() {
        let mut queue = StreamQueue::default();
        assert!(!queue.drained(), "a stalled download is not the end of the reply");
        queue.finish();
        assert!(queue.drained());
        let mut odd = StreamQueue::default();
        odd.push(&[9]);
        odd.finish();
        assert_eq!(odd.next_slice(true), None);
        assert!(odd.drained(), "a lone trailing byte is never played");
    }

    #[test]
    fn muting_stops_capture_until_unmuted() {
        let mut processor = DuplexProcessor::new();
        let _ = feed(&mut processor, 4000, 10);
        let active = processor.step_frame(&frame(4000));
        assert!(active
            .iter()
            .any(|s| matches!(s, DuplexSignal::Level(level) if *level > 0.0)));
        processor.set_muted(true);
        let muted = processor.step_frame(&frame(4000));
        assert_eq!(muted, vec![DuplexSignal::Level(0.0)]);
        assert!(processor.step_frame(&frame(4000)).is_empty());
        assert!(feed(&mut processor, 4000, 60).is_empty());
        let silence = feed(&mut processor, 0, 60);
        assert!(!silence
            .iter()
            .any(|s| matches!(s, DuplexSignal::UtteranceReady(_) | DuplexSignal::BargeIn)));

        let mut speaking = DuplexProcessor::new();
        speaking.set_speaking(true);
        speaking.set_muted(true);
        assert!(feed(&mut speaking, 6000, 30).is_empty());
    }
}
