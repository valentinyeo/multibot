use crate::app::MultibotView;
use crate::chat_view::{
    ImageFetchState, canonical_upload_key, canonical_upload_key_for, fetch_remote_image,
    image_cache_path, image_ext_from_url, message_image_urls, message_uploaded_files,
    read_image_dimensions, remote_image_url_allowed,
};
use crate::voice_audio::{CallAudioCommand, CallAudioEvent, VoiceCallAudio};
use gpui_kit::{Context, ScrollHandle, Task};
use multibot_core::cache::CacheKey;
use multibot_core::voice_call::{
    MAX_VOICE_IMAGE_RAW_BYTES, MAX_VOICE_IMAGE_TOTAL_RAW_BYTES, MAX_VOICE_TURN_IMAGES,
    VoiceCallAction, VoiceCallPhase, VoiceCallTurn, VoiceSessionContext, VoiceTurnRole,
    build_voice_agent_prompt, encode_voice_turn_image, format_call_handoff,
    is_pure_filler_utterance, looks_incomplete_utterance, parse_voice_agent_reply, speak_url,
    stitch_utterances, strip_echo_prefix, synthesize_speech_streaming,
    transcript_echoes_spoken_text,
};
use multibot_core::workspaces::canonical_session_key;
use multibot_proto::{
    AgentKind, ChatMessage, ClientRequest, MessageBlock, MessageRole, SessionSummary,
    VoiceTranscriptEntry, VoiceTurnImage,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub(crate) const CALL_LEVEL_DOTS: usize = 8;
const RECENT_MESSAGES: usize = 6;
const RECENT_MESSAGE_CHARS: usize = 400;
const OTHER_SESSIONS: usize = 12;
const PROMPT_HISTORY_TURNS: usize = 20;
/// How long an unfinished fragment waits for more speech before it is sent as it is.
const HOLD_FLUSH: Duration = Duration::from_millis(2_200);
/// How long a spoken turn waits for its screenshots before it goes out with those that loaded.
const IMAGE_LOAD_BUDGET: Duration = Duration::from_secs(4);
/// Claude rejects the whole turn when an image is larger than this on either side.
const MAX_IMAGE_SIDE_PX: u32 = 8_000;

// Every window sees every daemon reply, so request ids are unique across windows.
static NEXT_VOICE_REQUEST: AtomicU64 = AtomicU64::new(1);

/// One live voice call per window. It follows no session switch on its own: the call keeps
/// talking to its pinned target until the user or the voice agent moves it.
pub(crate) struct VoiceCallState {
    pub phase: VoiceCallPhase,
    pub muted: bool,
    pub drawer_open: bool,
    pub settings_open: bool,
    pub target_session_id: Option<String>,
    pub target_session_title: String,
    pub target_host: Option<String>,
    pub turns: Vec<VoiceCallTurn>,
    pub drawer_scroll: ScrollHandle,
    pub drawer_scroll_to_bottom: bool,
    pub last_spoken: String,
    pub pending_request_id: Option<String>,
    pub request_seq: u64,
    pub levels: [f32; CALL_LEVEL_DOTS],
    pub error: Option<String>,
    pub summary_posted: bool,
    /// An unfinished thought, already shown as the last user turn, that the user's next
    /// words are stitched onto.
    pub buffered_utterance: Option<String>,
    /// Bumped whenever the hold changes, so a stale hold timer does nothing.
    pub hold_seq: u64,
    /// Sends the buffered fragment if the user stays silent. A thought held by the voice
    /// agent's `[[WAIT]]` has no timer: the agent has already seen it.
    pub hold_task: Option<Task<()>>,
    /// The microphone hears speech that has not been transcribed yet.
    pub speech_active: bool,
    audio: Option<VoiceCallAudio>,
    audio_task: Option<Task<()>>,
    tts_task: Option<Task<()>>,
    /// Set to stop the speech download of the reply in flight at its next chunk.
    tts_cancel: Option<Arc<AtomicBool>>,
}

/// A screenshot the voice agent may look at.
struct VoiceImageCandidate {
    label: String,
    /// The local copy, or where the download of `url` is cached.
    path: PathBuf,
    url: Option<String>,
    /// The upload this is a copy of. One upload can have copies at several paths.
    upload_key: Option<String>,
}

/// One voice turn, captured when the user spoke so that nothing changes under it while its
/// screenshots load.
struct OutgoingVoiceTurn {
    host: String,
    cwd: Option<String>,
    model: &'static str,
    effort: &'static str,
    context: VoiceSessionContext,
    others: Vec<VoiceSessionContext>,
    history: Vec<VoiceCallTurn>,
    utterance: String,
}

fn message_shows_image(message: &ChatMessage) -> bool {
    message
        .blocks
        .iter()
        .any(|block| matches!(block, MessageBlock::Image { .. }))
        || !message_image_urls(message).is_empty()
        || message_uploaded_files(message)
            .iter()
            .any(|file| file.is_image)
}

/// Reads one screenshot, downloading it into the image cache first when needed. Blocking.
fn load_voice_image(candidate: VoiceImageCandidate) -> Option<VoiceTurnImage> {
    if !candidate.path.is_file() {
        fetch_remote_image(candidate.url.as_deref()?, &candidate.path).ok()?;
    }
    let size = std::fs::metadata(&candidate.path).ok()?.len();
    if size > MAX_VOICE_IMAGE_RAW_BYTES as u64 {
        return None;
    }
    if read_image_dimensions(&candidate.path)
        .is_some_and(|(width, height)| width.max(height) > MAX_IMAGE_SIDE_PX)
    {
        return None;
    }
    let bytes = std::fs::read(&candidate.path).ok()?;
    encode_voice_turn_image(&bytes, Some(candidate.label))
}

/// Puts loaded screenshots back in candidate order and drops those over the total size.
fn fit_voice_images(mut loaded: Vec<(usize, VoiceTurnImage)>) -> Vec<VoiceTurnImage> {
    loaded.sort_by_key(|(index, _)| *index);
    let mut total = 0;
    loaded
        .into_iter()
        .filter_map(|(_, image)| {
            // The padded size, so the daemon's base64 limit accepts whatever passes here.
            let size = image.data_base64.len() / 4 * 3;
            if total + size > MAX_VOICE_IMAGE_TOTAL_RAW_BYTES {
                return None;
            }
            total += size;
            Some(image)
        })
        .collect()
}

/// What the speech download hands the call, one message per chunk.
pub(crate) enum SpeechStream {
    Chunk(Vec<u8>),
    Done(anyhow::Result<()>),
}

impl Default for VoiceCallState {
    fn default() -> Self {
        Self {
            phase: VoiceCallPhase::Off,
            muted: false,
            drawer_open: false,
            settings_open: false,
            target_session_id: None,
            target_session_title: String::new(),
            target_host: None,
            turns: Vec::new(),
            drawer_scroll: ScrollHandle::new(),
            drawer_scroll_to_bottom: false,
            last_spoken: String::new(),
            pending_request_id: None,
            request_seq: 0,
            levels: [0.0; CALL_LEVEL_DOTS],
            error: None,
            summary_posted: false,
            buffered_utterance: None,
            hold_seq: 0,
            hold_task: None,
            speech_active: false,
            audio: None,
            audio_task: None,
            tts_task: None,
            tts_cancel: None,
        }
    }
}

impl VoiceCallState {
    fn request_drawer_scroll_to_bottom(&mut self) {
        self.drawer_scroll_to_bottom = true;
        self.drawer_scroll.scroll_to_bottom();
    }

    fn send_audio(&self, command: CallAudioCommand) {
        if let Some(audio) = &self.audio {
            audio.send(command);
        }
    }

    pub fn push_level(&mut self, level: f32) -> bool {
        let level = if level.is_finite() && level > 0.01 {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if level == 0.0 && self.levels.iter().all(|&v| v == 0.0) {
            return false;
        }
        self.levels.rotate_left(1);
        self.levels[CALL_LEVEL_DOTS - 1] = level;
        true
    }

    /// Typing near the mic must not read as speech; the duplex gate widens briefly.
    pub fn note_key_press(&self) {
        if self.phase.is_active() {
            self.send_audio(CallAudioCommand::NoteKeyPress);
        }
    }

    fn cancel_speech_download(&mut self) {
        if let Some(cancel) = self.tts_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    /// Drops any reply still on its way and silences playback.
    fn cancel_reply(&mut self) {
        self.pending_request_id = None;
        // Screenshots or speech still loading for the cancelled turn no longer match.
        self.request_seq = self.request_seq.wrapping_add(1);
        self.cancel_speech_download();
        if self.tts_task.take().is_some() || self.phase == VoiceCallPhase::Speaking {
            self.send_audio(CallAudioCommand::StopSpeaking);
        }
        if self.phase.is_active() {
            self.phase = VoiceCallPhase::Listening;
        }
    }

    fn push_turn(&mut self, role: VoiceTurnRole, text: String) {
        let session_title = Some(self.target_session_title.clone());
        self.turns.push(VoiceCallTurn {
            role,
            text,
            session_title,
        });
        self.request_drawer_scroll_to_bottom();
    }

    fn cancel_hold_timer(&mut self) {
        self.hold_seq += 1;
        self.hold_task = None;
    }

    fn clear_hold(&mut self) {
        self.cancel_hold_timer();
        self.buffered_utterance = None;
    }

    fn last_user_turn(&self) -> Option<usize> {
        self.turns
            .iter()
            .rposition(|turn| turn.role == VoiceTurnRole::User)
    }

    pub fn has_user_turns(&self) -> bool {
        self.turns
            .iter()
            .any(|turn| turn.role == VoiceTurnRole::User)
    }

    pub fn hang_up(&mut self) {
        self.cancel_speech_download();
        self.clear_hold();
        self.speech_active = false;
        self.send_audio(CallAudioCommand::Stop);
        self.audio = None;
        self.audio_task = None;
        self.tts_task = None;
        self.pending_request_id = None;
        self.levels = [0.0; CALL_LEVEL_DOTS];
        self.muted = false;
        self.drawer_open = false;
        self.settings_open = false;
        self.drawer_scroll_to_bottom = false;
        self.phase.end();
    }

    pub fn phase_text(&self) -> &'static str {
        if self.muted {
            return "Muted";
        }
        match self.phase {
            VoiceCallPhase::Off => "",
            VoiceCallPhase::Listening => "Listening",
            VoiceCallPhase::Thinking => "Thinking…",
            VoiceCallPhase::Speaking => "Speaking",
        }
    }
}

impl Drop for VoiceCallState {
    fn drop(&mut self) {
        self.hang_up();
    }
}

impl MultibotView {
    pub(crate) fn toggle_voice_call(&mut self, cx: &mut Context<Self>) {
        if self.voice_call.phase.is_active() {
            self.end_voice_call(cx);
        } else {
            self.start_voice_call(cx);
        }
    }

    pub(crate) fn start_voice_call(&mut self, cx: &mut Context<Self>) {
        let account = &cx.global::<crate::state::SharedAppStore>().account;
        let (config, _) = self.settings.voice.resolved_with_accounts(
            account.deepgram_key.as_deref(),
            account.cohere_key.as_deref(),
        );
        if let Err(err) = config.validate() {
            self.fail_voice_call_start(err.to_string(), cx);
            return;
        }
        let Some((host, target)) = self.default_voice_call_target() else {
            self.fail_voice_call_start("Open a session to start a voice call.".into(), cx);
            return;
        };
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let audio = match VoiceCallAudio::start(config, events_tx) {
            Ok(audio) => audio,
            Err(err) => {
                self.fail_voice_call_start(err.to_string(), cx);
                return;
            }
        };
        self.open_voice_call(host, &target, cx);
        self.voice_call.audio = Some(audio);
        self.voice_call.audio_task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events_rx.recv().await {
                let closed = matches!(event, CallAudioEvent::Closed);
                let alive = this
                    .update(cx, |view, cx| view.handle_voice_call_audio_event(event, cx))
                    .is_ok();
                if closed || !alive {
                    break;
                }
            }
        }));
    }

    fn fail_voice_call_start(&mut self, message: String, cx: &mut Context<Self>) {
        self.voice_call.error = Some(message.clone());
        self.notice = Some(message);
        cx.notify();
    }

    /// Puts the call on screen without touching audio, so the state machine is the same
    /// whether a microphone is attached or not.
    pub(crate) fn open_voice_call(
        &mut self,
        host: String,
        target: &SessionSummary,
        cx: &mut Context<Self>,
    ) {
        self.voice.cancel();
        let call = &mut self.voice_call;
        call.hang_up();
        call.turns.clear();
        call.last_spoken.clear();
        call.error = None;
        call.summary_posted = false;
        self.pin_voice_call_target(host, target);
        self.voice_call.phase.start();
        self.notice = None;
        cx.notify();
    }

    pub(crate) fn toggle_voice_call_drawer(&mut self, cx: &mut Context<Self>) {
        let call = &mut self.voice_call;
        call.drawer_open = !call.drawer_open;
        if call.drawer_open {
            call.request_drawer_scroll_to_bottom();
        }
        cx.notify();
    }

    pub(crate) fn end_voice_call(&mut self, cx: &mut Context<Self>) {
        self.save_voice_call_transcript();
        self.voice_call.hang_up();
        cx.notify();
    }

    /// Hands the finished call to its session's host, which archives it and holds it for the
    /// user's next message. It is not a prompt, so the agent never replies to it.
    pub(crate) fn save_voice_call_transcript(&mut self) {
        let call = &self.voice_call;
        if call.summary_posted || !call.has_user_turns() {
            return;
        }
        let Some(session_id) = call.target_session_id.clone() else {
            return;
        };
        let host = call
            .target_host
            .clone()
            .unwrap_or_else(|| self.current_host_label().to_string());
        let request = ClientRequest::SaveVoiceTranscript {
            session_id,
            session_title: call.target_session_title.clone(),
            turns: call
                .turns
                .iter()
                .map(|turn| VoiceTranscriptEntry {
                    role: match turn.role {
                        VoiceTurnRole::User => "user",
                        VoiceTurnRole::Agent => "assistant",
                        VoiceTurnRole::System => "system",
                    }
                    .into(),
                    text: turn.text.clone(),
                    session_title: turn.session_title.clone(),
                })
                .collect(),
        };
        if self
            .tx_for_host(&host)
            .is_some_and(|tx| tx.send(request).is_ok())
        {
            self.voice_call.summary_posted = true;
        } else {
            self.notice = Some(format!(
                "Could not save the voice call transcript: not connected to {host}."
            ));
        }
    }

    pub(crate) fn on_voice_transcript_saved(
        &mut self,
        host: &str,
        session_id: String,
        turn_count: usize,
        cx: &mut Context<Self>,
    ) {
        self.chat_state
            .voice_transcript_receipts
            .insert((host.to_string(), session_id), turn_count);
        cx.notify();
    }

    fn default_voice_call_target(&self) -> Option<(String, SessionSummary)> {
        if let Some(session) = self
            .selection
            .selected_session
            .as_ref()
            .filter(|session| session.agent != AgentKind::Shell)
        {
            return Some((self.active_session_host().to_string(), session.clone()));
        }
        self.session_inputs()
            .into_iter()
            .find(|input| input.summary.agent != AgentKind::Shell && !input.summary.archived)
            .map(|input| (input.host.to_string(), input.summary.clone()))
    }

    fn pin_voice_call_target(&mut self, host: String, session: &SessionSummary) {
        self.voice_call.target_session_id = Some(session.id.clone());
        self.voice_call.target_session_title = session.title.clone();
        self.voice_call.target_host = Some(host);
    }

    /// Finds a session the voice agent named, preferring the call's own host.
    fn find_voice_call_session(
        &self,
        preferred_host: &str,
        id: &str,
    ) -> Option<(String, SessionSummary)> {
        let inputs = self.session_inputs();
        inputs
            .iter()
            .find(|input| input.host == preferred_host && input.summary.id == id)
            .or_else(|| {
                inputs
                    .iter()
                    .find(|input| input.summary.id == id || input.key == id)
            })
            .map(|input| (input.host.to_string(), input.summary.clone()))
            .or_else(|| {
                self.selection
                    .selected_session
                    .as_ref()
                    .filter(|session| session.id == id)
                    .map(|session| (self.active_session_host().to_string(), session.clone()))
            })
    }

    pub(crate) fn voice_call_target(&self) -> Option<(String, SessionSummary)> {
        let id = self.voice_call.target_session_id.as_deref()?;
        let host = self
            .voice_call
            .target_host
            .as_deref()
            .unwrap_or_else(|| self.current_host_label());
        self.find_voice_call_session(host, id)
    }

    pub(crate) fn handle_voice_call_audio_event(
        &mut self,
        event: CallAudioEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.voice_call.phase.is_active() {
            return;
        }
        match event {
            CallAudioEvent::Level(level) => {
                if !self.voice_call.muted && self.voice_call.push_level(level) {
                    cx.notify();
                }
            }
            CallAudioEvent::BargeIn => self.handle_voice_call_barge_in(cx),
            CallAudioEvent::SpeechActive(active) => {
                // Muting drops the open utterance, so its end is never reported.
                self.voice_call.speech_active = active && !self.voice_call.muted;
                // The words just spoken still need transcribing, so the wait starts over.
                if !active {
                    self.restart_voice_hold_timer(cx);
                }
            }
            CallAudioEvent::Utterance(text) => self.handle_voice_call_utterance(&text, cx),
            CallAudioEvent::SpeakingStarted => {}
            CallAudioEvent::SpeakingFinished => {
                self.voice_call.phase.finish_speaking();
                cx.notify();
            }
            CallAudioEvent::Error(error) => {
                self.voice_call.error = Some(error.clone());
                self.notice = Some(error);
                cx.notify();
            }
            CallAudioEvent::Closed => self.end_voice_call(cx),
        }
    }

    pub(crate) fn handle_voice_call_barge_in(&mut self, cx: &mut Context<Self>) {
        if !self.voice_call.phase.is_active() {
            return;
        }
        self.voice_call.phase.barge_in();
        self.voice_call.cancel_reply();
        cx.notify();
    }

    pub(crate) fn handle_voice_call_utterance(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.voice_call.phase.is_active() {
            return;
        }
        let spoken = self.voice_call.last_spoken.as_str();
        if transcript_echoes_spoken_text(text, spoken) {
            return;
        }
        let text = strip_echo_prefix(text, spoken).trim().to_string();
        if text.is_empty() {
            return;
        }
        // A lone "um" says nothing new: it must not cancel a reply, only extend a hold.
        if is_pure_filler_utterance(&text) {
            self.restart_voice_hold_timer(cx);
            return;
        }
        let call = &mut self.voice_call;
        // The user turn these words continue: a held thought, or one the agent has not
        // answered yet.
        let continued = if call.buffered_utterance.take().is_some() {
            call.last_user_turn()
        } else if call.phase == VoiceCallPhase::Thinking {
            call.turns
                .len()
                .checked_sub(1)
                .filter(|&last| call.turns[last].role == VoiceTurnRole::User)
        } else {
            None
        };
        call.cancel_hold_timer();
        // A new utterance replaces any reply still on its way.
        call.cancel_reply();
        let utterance = if let Some(index) = continued {
            let turn = &mut call.turns[index];
            turn.text = stitch_utterances(&turn.text, &text);
            let stitched = turn.text.clone();
            call.request_drawer_scroll_to_bottom();
            stitched
        } else {
            call.push_turn(VoiceTurnRole::User, text.clone());
            text
        };
        if looks_incomplete_utterance(&utterance) {
            call.buffered_utterance = Some(utterance);
            self.start_voice_hold_timer(cx);
            cx.notify();
            return;
        }
        self.submit_last_user_turn(cx);
    }

    fn start_voice_hold_timer(&mut self, cx: &mut Context<Self>) {
        self.voice_call.cancel_hold_timer();
        let seq = self.voice_call.hold_seq;
        let timer = cx.background_executor().timer(HOLD_FLUSH);
        self.voice_call.hold_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| view.flush_buffered_voice_utterance(seq, cx));
        }));
    }

    fn restart_voice_hold_timer(&mut self, cx: &mut Context<Self>) {
        if self.voice_call.hold_task.is_some() {
            self.start_voice_hold_timer(cx);
        }
    }

    /// Sends a held fragment as it is once the user has stayed silent.
    pub(crate) fn flush_buffered_voice_utterance(&mut self, seq: u64, cx: &mut Context<Self>) {
        if self.voice_call.hold_seq != seq || !self.voice_call.phase.is_active() {
            return;
        }
        // The user is mid-sentence again; their words will be stitched on when they land.
        if self.voice_call.speech_active {
            self.start_voice_hold_timer(cx);
            return;
        }
        self.voice_call.hold_task = None;
        if self.voice_call.buffered_utterance.take().is_some() {
            self.submit_last_user_turn(cx);
        }
    }

    /// Asks the voice agent to answer the newest user turn, which is already in the drawer.
    fn submit_last_user_turn(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self.voice_call.target_session_id.clone() else {
            return;
        };
        let Some(turn_index) = self.voice_call.last_user_turn() else {
            return;
        };
        let target = self.voice_call_target();
        let host = target.as_ref().map_or_else(
            || {
                self.voice_call
                    .target_host
                    .clone()
                    .unwrap_or_else(|| self.current_host_label().to_string())
            },
            |(host, _)| host.clone(),
        );
        let context = match &target {
            Some((host, session)) => self.voice_session_context(host, session),
            None => VoiceSessionContext {
                id: target_id.clone(),
                title: self.voice_call.target_session_title.clone(),
                working: false,
                unread: false,
                recent_messages: Vec::new(),
                attached_images: Vec::new(),
            },
        };
        let candidates = target.as_ref().map_or_else(Vec::new, |(host, session)| {
            self.voice_image_candidates(host, session)
        });
        let others = self.voice_other_sessions(&host, &target_id);
        let turns = &self.voice_call.turns;
        let agent_model = self.settings.voice.agent_model;
        let turn = OutgoingVoiceTurn {
            host,
            cwd: target.and_then(|(_, session)| session.cwd),
            model: agent_model.model_flag(),
            effort: agent_model.effort_flag(),
            context,
            others,
            history: turns[turn_index.saturating_sub(PROMPT_HISTORY_TURNS)..turn_index].to_vec(),
            utterance: turns[turn_index].text.clone(),
        };
        self.voice_call.request_seq += 1;
        if candidates.is_empty() {
            self.send_voice_turn(turn, Vec::new(), cx);
        } else {
            self.load_images_then_send_voice_turn(turn, candidates, cx);
        }
    }

    /// Loads screenshots off the UI thread, then sends the turn unless the user hung up,
    /// barged in, or said something newer meanwhile.
    fn load_images_then_send_voice_turn(
        &mut self,
        turn: OutgoingVoiceTurn,
        candidates: Vec<VoiceImageCandidate>,
        cx: &mut Context<Self>,
    ) {
        let seq = self.voice_call.request_seq;
        self.voice_call.phase.start_thinking();
        cx.notify();
        let (image_tx, mut image_rx) = tokio::sync::mpsc::unbounded_channel();
        let loads: Vec<Task<()>> = candidates
            .into_iter()
            .enumerate()
            .map(|(index, candidate)| {
                let image_tx = image_tx.clone();
                cx.background_executor().spawn(async move {
                    if let Some(image) = load_voice_image(candidate) {
                        let _ = image_tx.send((index, image));
                    }
                })
            })
            .collect();
        // The channel closes once every load is done.
        drop(image_tx);
        let deadline = cx.background_executor().timer(IMAGE_LOAD_BUDGET);
        cx.spawn(async move |this, cx| {
            let _loads = loads;
            let mut loaded = Vec::new();
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    biased;
                    image = image_rx.recv() => match image {
                        Some(image) => loaded.push(image),
                        None => break,
                    },
                    _ = &mut deadline => break,
                }
            }
            let images = fit_voice_images(loaded);
            let _ = this.update(cx, |view, cx| {
                if view.voice_call.request_seq == seq
                    && view.voice_call.phase == VoiceCallPhase::Thinking
                {
                    view.send_voice_turn(turn, images, cx);
                }
            });
        })
        .detach();
    }

    fn send_voice_turn(
        &mut self,
        mut turn: OutgoingVoiceTurn,
        images: Vec<VoiceTurnImage>,
        cx: &mut Context<Self>,
    ) {
        turn.context.attached_images = images
            .iter()
            .filter_map(|image| image.label.clone())
            .collect();
        let prompt =
            build_voice_agent_prompt(&turn.context, &turn.others, &turn.history, &turn.utterance);
        let request_id = format!(
            "voice-{}",
            NEXT_VOICE_REQUEST.fetch_add(1, Ordering::Relaxed)
        );
        let sent = self.tx_for_host(&turn.host).is_some_and(|tx| {
            tx.send(ClientRequest::VoiceTurn {
                request_id: request_id.clone(),
                target_session_id: turn.context.id,
                prompt,
                cwd: turn.cwd,
                model: Some(turn.model.to_string()),
                effort: Some(turn.effort.to_string()),
                images,
            })
            .is_ok()
        });
        let call = &mut self.voice_call;
        if sent {
            call.pending_request_id = Some(request_id);
            call.phase.start_thinking();
        } else {
            call.push_turn(
                VoiceTurnRole::System,
                format!("Not connected to {}.", turn.host),
            );
            // A turn that waited for its screenshots is already shown as thinking.
            if call.phase == VoiceCallPhase::Thinking {
                call.phase = VoiceCallPhase::Listening;
            }
        }
        cx.notify();
    }

    pub(crate) fn handle_voice_turn_reply(
        &mut self,
        request_id: &str,
        reply: &str,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.voice_call.pending_request_id.as_deref() != Some(request_id) {
            return;
        }
        self.voice_call.pending_request_id = None;
        if let Some(error) = error.map(str::trim).filter(|error| !error.is_empty()) {
            self.voice_call.push_turn(
                VoiceTurnRole::System,
                format!("Voice reply failed: {error}"),
            );
            self.voice_call.phase = VoiceCallPhase::Listening;
            cx.notify();
            return;
        }
        let parsed = parse_voice_agent_reply(reply);
        if parsed.wait_for_user && parsed.spoken.is_empty() && parsed.actions.is_empty() {
            let call = &mut self.voice_call;
            call.buffered_utterance = call
                .last_user_turn()
                .map(|index| call.turns[index].text.clone());
            call.phase = VoiceCallPhase::Listening;
            cx.notify();
            return;
        }
        if !parsed.spoken.is_empty() {
            self.voice_call
                .push_turn(VoiceTurnRole::Agent, parsed.spoken.clone());
        }
        for action in parsed.actions {
            self.run_voice_call_action(action, cx);
        }
        self.speak_voice_call_reply(parsed.spoken, cx);
        cx.notify();
    }

    fn run_voice_call_action(&mut self, action: VoiceCallAction, cx: &mut Context<Self>) {
        let preferred_host = self
            .voice_call
            .target_host
            .clone()
            .unwrap_or_else(|| self.current_host_label().to_string());
        let note = match action {
            VoiceCallAction::SendToSession { session_id, text } => {
                match self.find_voice_call_session(&preferred_host, &session_id) {
                    Some((host, session)) => {
                        let title = session.title.clone();
                        self.dispatch_text_prompt_for_session(
                            &host, session, text, None, false, cx,
                        );
                        format!("Sent to {title}")
                    }
                    None => format!("Could not find session {session_id}"),
                }
            }
            VoiceCallAction::SwitchSession { session_id } => {
                match self.find_voice_call_session(&preferred_host, &session_id) {
                    Some((host, session)) => {
                        self.pin_voice_call_target(host, &session);
                        format!("Switched call to {}", session.title)
                    }
                    None => format!("Could not find session {session_id}"),
                }
            }
            VoiceCallAction::HandoffToMain { summary } => match self.voice_call_target() {
                Some((host, session)) => {
                    let title = session.title.clone();
                    self.dispatch_text_prompt_for_session(
                        &host,
                        session,
                        format!("From our call: {summary}"),
                        None,
                        false,
                        cx,
                    );
                    self.voice_call.summary_posted = true;
                    format!("Sent summary to {title}")
                }
                None => "Could not find the call's session".to_string(),
            },
        };
        self.voice_call.push_turn(VoiceTurnRole::System, note);
    }

    /// Speaks the reply through Deepgram. Without a Deepgram key or a live speaker the
    /// reply stays readable in the drawer and the call goes straight back to listening.
    fn speak_voice_call_reply(&mut self, spoken: String, cx: &mut Context<Self>) {
        // The user is talking over this reply: it stays readable in the drawer, unspoken. It
        // is not `last_spoken`, so words they share with it are not dropped as echo.
        if self.voice_call.speech_active {
            self.voice_call.phase = VoiceCallPhase::Listening;
            return;
        }
        self.voice_call.last_spoken = spoken.clone();
        let account = &cx.global::<crate::state::SharedAppStore>().account;
        let (config, _) = self
            .settings
            .voice
            .resolved_deepgram(account.deepgram_key.as_deref());
        if spoken.is_empty() || self.voice_call.audio.is_none() || speak_url(&config).is_err() {
            self.voice_call.phase = VoiceCallPhase::Listening;
            return;
        }
        let seq = self.voice_call.request_seq;
        self.voice_call.cancel_speech_download();
        let cancel = Arc::new(AtomicBool::new(false));
        self.voice_call.tts_cancel = Some(Arc::clone(&cancel));
        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel();
        // Chunks go to the speaker the moment they download, so the reply starts playing
        // after the first syllable instead of after the whole paragraph.
        let download = cx.background_executor().spawn(async move {
            let result = synthesize_speech_streaming(&config, &spoken, |chunk| {
                !cancel.load(Ordering::Acquire) && chunk_tx.send(SpeechStream::Chunk(chunk)).is_ok()
            });
            let _ = chunk_tx.send(SpeechStream::Done(result));
        });
        self.voice_call.tts_task = Some(cx.spawn(async move |this, cx| {
            let _download = download;
            while let Some(message) = chunk_rx.recv().await {
                let more = this
                    .update(cx, |view, cx| view.play_voice_call_speech(seq, message, cx))
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        }));
    }

    /// Routes one piece of the reply's speech to the speaker. Returns `false` once the reply
    /// is over or no longer current.
    pub(crate) fn play_voice_call_speech(
        &mut self,
        seq: u64,
        message: SpeechStream,
        cx: &mut Context<Self>,
    ) -> bool {
        let call = &mut self.voice_call;
        if call.request_seq != seq
            || !matches!(
                call.phase,
                VoiceCallPhase::Thinking | VoiceCallPhase::Speaking
            )
        {
            return false;
        }
        match message {
            SpeechStream::Chunk(pcm) => {
                if call.phase == VoiceCallPhase::Thinking {
                    call.phase.start_speaking();
                    call.send_audio(CallAudioCommand::StartStreamPlayback);
                    cx.notify();
                }
                call.send_audio(CallAudioCommand::StreamPcmChunk(pcm));
                true
            }
            SpeechStream::Done(result) => {
                // Whatever already arrived plays out; the speaker reports when it is done.
                if call.phase == VoiceCallPhase::Speaking {
                    call.send_audio(CallAudioCommand::FinishStreamPlayback);
                } else {
                    call.phase = VoiceCallPhase::Listening;
                }
                if let Err(err) = result {
                    call.error = Some(err.to_string());
                }
                call.tts_cancel = None;
                cx.notify();
                false
            }
        }
    }

    fn is_selected_chat(&self, host: &str, session: &SessionSummary) -> bool {
        self.selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s.id == session.id && self.active_session_host() == host)
    }

    /// The last few things the user and the agent said or showed in a chat, newest first.
    fn voice_recent_messages(&self, host: &str, session: &SessionSummary) -> Vec<&ChatMessage> {
        let messages = if self.is_selected_chat(host, session) {
            self.history.messages.as_slice()
        } else {
            self.history
                .chat_cache
                .get(&CacheKey::new(host, session.agent, session.id.clone()))
                .map_or(&[][..], |cached| cached.messages.as_slice())
        };
        messages
            .iter()
            .rev()
            .filter(|message| {
                matches!(message.role, MessageRole::User | MessageRole::Assistant)
                    && (!message.text.trim().is_empty() || message_shows_image(message))
            })
            .take(RECENT_MESSAGES)
            .collect()
    }

    /// The newest screenshots in the composer and the recent messages of the call's chat.
    fn voice_image_candidates(
        &self,
        host: &str,
        session: &SessionSummary,
    ) -> Vec<VoiceImageCandidate> {
        let mut found: Vec<VoiceImageCandidate> = Vec::new();
        if self.is_selected_chat(host, session) {
            let staged = self.chat_state.pending_attachments.iter().rev();
            found.extend(staged.filter(|staged| staged.is_image).map(|staged| {
                VoiceImageCandidate {
                    label: "screenshot pasted in composer".into(),
                    path: staged.path.clone(),
                    url: None,
                    upload_key: None,
                }
            }));
        }
        for message in self.voice_recent_messages(host, session) {
            let label = match message.role {
                MessageRole::User => "screenshot from a recent user message",
                _ => "screenshot from a recent assistant message",
            };
            for block in &message.blocks {
                let MessageBlock::Image {
                    url, local_path, ..
                } = block
                else {
                    continue;
                };
                let local = local_path
                    .as_deref()
                    .and_then(|path| self.cached_explicit_image_path(path));
                found.extend(match local {
                    Some(path) => Some(VoiceImageCandidate {
                        label: label.into(),
                        path,
                        url: None,
                        upload_key: local_path.as_deref().and_then(canonical_upload_key),
                    }),
                    None => url
                        .as_deref()
                        .and_then(|url| self.remote_voice_image(url, label)),
                });
            }
            found.extend(
                message_image_urls(message)
                    .iter()
                    .filter_map(|url| self.remote_voice_image(url, label)),
            );
            found.extend(
                message_uploaded_files(message)
                    .iter()
                    .filter(|file| file.is_image)
                    .filter_map(|file| {
                        Some(VoiceImageCandidate {
                            label: label.into(),
                            path: self.cached_uploaded_file(file)?.local_path,
                            url: None,
                            upload_key: Some(canonical_upload_key_for(file)),
                        })
                    }),
            );
        }
        let mut seen_paths = HashSet::new();
        let mut seen_uploads = HashSet::new();
        found.retain(|candidate| {
            seen_paths.insert(candidate.path.clone())
                && candidate
                    .upload_key
                    .as_ref()
                    .is_none_or(|key| seen_uploads.insert(key.clone()))
        });
        found.truncate(MAX_VOICE_TURN_IMAGES);
        found
    }

    /// A linked image, unless it is not cached and may not or could not be downloaded.
    fn remote_voice_image(&self, url: &str, label: &str) -> Option<VoiceImageCandidate> {
        let failed = self.chat_state.image_fetch_state.get(url) == Some(&ImageFetchState::Failed);
        let path = match self.cached_remote_image_path(url) {
            Some(path) => path,
            None if remote_image_url_allowed(url) && !failed => {
                image_cache_path(url, image_ext_from_url(url))
            }
            None => return None,
        };
        Some(VoiceImageCandidate {
            label: label.into(),
            path,
            url: Some(url.to_string()),
            upload_key: None,
        })
    }

    fn voice_session_context(&self, host: &str, session: &SessionSummary) -> VoiceSessionContext {
        let key = canonical_session_key(host, session.agent, &session.id);
        let mut recent_messages: Vec<(String, String)> = self
            .voice_recent_messages(host, session)
            .into_iter()
            .map(|message| {
                let role = match message.role {
                    MessageRole::User => "user",
                    _ => "assistant",
                };
                let text = if message.text.trim().is_empty() {
                    "[screenshot]".to_string()
                } else {
                    message.text.chars().take(RECENT_MESSAGE_CHARS).collect()
                };
                (role.to_string(), text)
            })
            .collect();
        recent_messages.reverse();
        if recent_messages.is_empty()
            && let Some(preview) = session
                .last_assistant_preview
                .as_ref()
                .filter(|p| !p.trim().is_empty())
        {
            recent_messages.push(("assistant".into(), preview.clone()));
        }
        VoiceSessionContext {
            id: session.id.clone(),
            title: session.title.clone(),
            working: self.is_session_turn_busy(&key, session, host),
            unread: self
                .sidebar_state
                .workspace_store
                .is_session_unread(&key, session),
            recent_messages,
            attached_images: Vec::new(),
        }
    }

    /// Live and unread sessions first, then the most recent, so the agent can resolve a
    /// spoken session name without the prompt growing with every open chat.
    fn voice_other_sessions(&self, host: &str, target_id: &str) -> Vec<VoiceSessionContext> {
        let store = &self.sidebar_state.workspace_store;
        let mut others: Vec<_> = self
            .session_inputs()
            .into_iter()
            .filter(|input| {
                !(input.host == host && input.summary.id == target_id)
                    && !input.summary.archived
                    && input.summary.agent != AgentKind::Shell
            })
            .map(|input| {
                let unread = store.is_session_unread(&input.key, input.summary);
                let context = VoiceSessionContext {
                    id: input.summary.id.clone(),
                    title: input.summary.title.clone(),
                    working: input.summary.working,
                    unread,
                    recent_messages: Vec::new(),
                    attached_images: Vec::new(),
                };
                (input.summary.updated_at_ms, context)
            })
            .collect();
        others.sort_by(|(a_ms, a), (b_ms, b)| {
            (b.working || b.unread)
                .cmp(&(a.working || a.unread))
                .then(b_ms.cmp(a_ms))
        });
        others
            .into_iter()
            .take(OTHER_SESSIONS)
            .map(|(_, context)| context)
            .collect()
    }

    pub(crate) fn toggle_voice_call_mute(&mut self, cx: &mut Context<Self>) {
        let call = &mut self.voice_call;
        call.muted = !call.muted;
        call.send_audio(CallAudioCommand::SetMuted(call.muted));
        if call.muted {
            call.levels = [0.0; CALL_LEVEL_DOTS];
            call.speech_active = false;
        }
        cx.notify();
    }

    pub(crate) fn cycle_voice_call_speed(&mut self, cx: &mut Context<Self>) {
        self.settings.voice.speed = self.settings.voice.speed.next();
        self.save_voice_call_settings(cx);
    }

    pub(crate) fn cycle_voice_call_pace(&mut self, cx: &mut Context<Self>) {
        let pace = self.settings.voice.turn_pace.next();
        self.settings.voice.turn_pace = pace;
        self.voice_call
            .send_audio(CallAudioCommand::SetTurnPace(pace));
        self.save_voice_call_settings(cx);
    }

    pub(crate) fn cycle_voice_call_model(&mut self, cx: &mut Context<Self>) {
        self.settings.voice.agent_model = self.settings.voice.agent_model.next();
        self.save_voice_call_settings(cx);
    }

    fn save_voice_call_settings(&mut self, cx: &mut Context<Self>) {
        self.sync_settings_to_shared(cx);
        let saved = match self.update_ui.settings_path_override.as_deref() {
            Some(path) => self.settings.save_to(path),
            None if self.is_disk_persistence_enabled(cx) => self.settings.save(),
            None => Ok(()),
        };
        if let Err(err) = saved {
            self.notice = Some(format!("Failed to save settings: {err}"));
        }
        cx.notify();
    }

    pub(crate) fn follow_current_session_in_call(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self
            .selection
            .selected_session
            .clone()
            .filter(|session| session.agent != AgentKind::Shell)
        {
            let host = self.active_session_host().to_string();
            self.pin_voice_call_target(host, &session);
            self.voice_call.push_turn(
                VoiceTurnRole::System,
                format!("Switched call to {}", session.title),
            );
        }
        self.voice_call.settings_open = false;
        cx.notify();
    }

    pub(crate) fn post_voice_call_summary(&mut self, cx: &mut Context<Self>) {
        let Some((host, session)) = self.voice_call_target() else {
            return;
        };
        let Some(summary) = format_call_handoff(&session.title, &self.voice_call.turns) else {
            return;
        };
        let title = session.title.clone();
        self.dispatch_text_prompt_for_session(&host, session, summary, None, false, cx);
        self.voice_call.summary_posted = true;
        self.voice_call
            .push_turn(VoiceTurnRole::System, format!("Sent summary to {title}"));
        cx.notify();
    }
}
