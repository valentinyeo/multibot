use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

pub const COHERE_TRANSCRIBE_URL: &str = "https://api.cohere.com/v2/audio/transcriptions";
const COHERE_TRANSCRIBE_MODEL: &str = "cohere-transcribe-2.0";
const COHERE_MULTIPART_BOUNDARY: &str = "multibot-cohere-boundary-7d3f1a9b";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    #[default]
    Deepgram,
    Cohere,
}

impl VoiceProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Deepgram => "Deepgram",
            Self::Cohere => "Cohere Transcribe 2",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSpeed {
    #[default]
    S100,
    S125,
    S140,
    S150,
}

impl VoiceSpeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::S100 => "1x",
            Self::S125 => "1.25x",
            Self::S140 => "1.4x",
            Self::S150 => "1.5x",
        }
    }

    pub fn query_value(self) -> &'static str {
        match self {
            Self::S100 => "1.0",
            Self::S125 => "1.25",
            Self::S140 => "1.4",
            Self::S150 => "1.5",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::S100 => Self::S125,
            Self::S125 => Self::S140,
            Self::S140 => Self::S150,
            Self::S150 => Self::S100,
        }
    }
}

/// How long a live call waits through a pause before it treats the turn as finished.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTurnPace {
    Snappy,
    #[default]
    Balanced,
    Patient,
}

impl VoiceTurnPace {
    pub fn label(self) -> &'static str {
        match self {
            Self::Snappy => "Snappy",
            Self::Balanced => "Balanced",
            Self::Patient => "Patient",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Snappy => Self::Balanced,
            Self::Balanced => Self::Patient,
            Self::Patient => Self::Snappy,
        }
    }
}

/// The model that answers live voice calls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAgentModel {
    #[default]
    OpusMedium,
    SonnetLow,
}

impl VoiceAgentModel {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpusMedium => "Opus 5.6 Medium",
            Self::SonnetLow => "Sonnet 5.6 Low",
        }
    }

    pub fn model_flag(self) -> &'static str {
        match self {
            Self::OpusMedium => "opus",
            Self::SonnetLow => "sonnet",
        }
    }

    pub fn effort_flag(self) -> &'static str {
        match self {
            Self::OpusMedium => "medium",
            Self::SonnetLow => "low",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::OpusMedium => Self::SonnetLow,
            Self::SonnetLow => Self::OpusMedium,
        }
    }
}

const COHERE_LANGUAGE_CODES: [&str; 14] = [
    "en", "fr", "de", "es", "pt", "it", "nl", "pl", "el", "ar", "ko", "ja", "vi", "zh",
];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub provider: VoiceProvider,
    pub api_key: String,
    pub cohere_api_key: String,
    pub language: String,
    #[serde(default)]
    pub speed: VoiceSpeed,
    #[serde(default)]
    pub turn_pace: VoiceTurnPace,
    #[serde(default)]
    pub agent_model: VoiceAgentModel,
}

impl std::fmt::Debug for VoiceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceSettings")
            .field("provider", &self.provider)
            .field("api_key", &"[redacted]")
            .field("cohere_api_key", &"[redacted]")
            .field("language", &self.language)
            .field("speed", &self.speed)
            .field("turn_pace", &self.turn_pace)
            .field("agent_model", &self.agent_model)
            .finish()
    }
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            provider: VoiceProvider::Deepgram,
            api_key: String::new(),
            cohere_api_key: String::new(),
            language: "multi".into(),
            speed: VoiceSpeed::S100,
            turn_pace: VoiceTurnPace::Balanced,
            agent_model: VoiceAgentModel::OpusMedium,
        }
    }
}

impl VoiceSettings {
    pub fn validate(&self) -> Result<()> {
        match self.provider {
            VoiceProvider::Deepgram => self.validate_deepgram(),
            VoiceProvider::Cohere => self.validate_cohere(),
        }
    }

    pub(crate) fn validate_deepgram_key(&self) -> Result<()> {
        let key = self.api_key.trim();
        if key.is_empty() {
            bail!("Set your Deepgram API key in Settings → Voice.");
        }
        if !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            bail!("Deepgram API key must contain only the key, without a Token prefix.");
        }
        Ok(())
    }

    fn validate_deepgram(&self) -> Result<()> {
        self.validate_deepgram_key()?;
        if self.language.is_empty()
            || self.language.len() > 32
            || !self
                .language
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            bail!("Use a Deepgram language code, such as en, de, or en-US.");
        }
        Ok(())
    }

    fn validate_cohere(&self) -> Result<()> {
        let key = self.cohere_api_key.trim();
        if key.is_empty() {
            bail!("Set your Cohere API key in Settings → Voice.");
        }
        if !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            bail!("Cohere API key must contain only the key, without a Bearer prefix.");
        }
        self.cohere_language()?;
        Ok(())
    }

    /// Cohere Transcribe 2 language code: `auto` for auto-detect, or a supported
    /// ISO-639-1 primary subtag.
    pub fn cohere_language(&self) -> Result<&'static str> {
        let language = self.language.trim().to_ascii_lowercase();
        if language == "multi" || language == "auto" {
            return Ok("auto");
        }
        let primary = language.split('-').next().unwrap_or_default();
        COHERE_LANGUAGE_CODES
            .iter()
            .copied()
            .find(|code| *code == primary)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Use a Cohere language code: auto, multi, en, de, fr, es, pt, it, nl, pl, el, ar, ko, ja, vi, or zh."
                )
            })
    }

    pub fn listen_url(&self) -> Result<String> {
        self.validate_deepgram()?;
        Ok(format!(
            "https://api.eu.deepgram.com/v1/listen?model=nova-3&smart_format=true&punctuate=true&paragraphs=true&filler_words=false&encoding=linear16&sample_rate=16000&channels=1&mip_opt_out=true&language={}",
            self.language
        ))
    }

    // Resolve at use time: synced keys can change while Multibot is running.
    // Keep detected keys out of saved settings and the manual-override input.
    pub fn resolved(&self, account_key: Option<&str>) -> (Self, Option<VoiceKeySource>) {
        self.resolved_with_accounts(account_key, None)
    }

    /// Each provider reads only its own account key, so a Deepgram account key can
    /// never be sent to Cohere and the reverse.
    pub fn resolved_with_accounts(
        &self,
        deepgram_account_key: Option<&str>,
        cohere_account_key: Option<&str>,
    ) -> (Self, Option<VoiceKeySource>) {
        match self.provider {
            VoiceProvider::Deepgram => self.resolved_deepgram(deepgram_account_key),
            VoiceProvider::Cohere => self.resolved_cohere(cohere_account_key),
        }
    }

    /// Deepgram key resolution, independent of the active provider, so the
    /// Multibot Account sync keeps working while Cohere is selected.
    pub fn resolved_deepgram(&self, account_key: Option<&str>) -> (Self, Option<VoiceKeySource>) {
        self.resolve_with_sources(
            account_key,
            || std::env::var("DEEPGRAM_API_KEY").ok(),
            || {
                #[cfg(target_os = "windows")]
                {
                    windows_environment_key("DEEPGRAM_API_KEY")
                }
                #[cfg(not(target_os = "windows"))]
                {
                    None
                }
            },
            || legacy_config_key(&crate::zigshel_import::legacy_zigshel_dir()),
        )
    }

    /// Cohere never reads the Deepgram account key or the legacy ZigShell config.
    pub fn resolved_cohere(&self, account_key: Option<&str>) -> (Self, Option<VoiceKeySource>) {
        self.resolve_cohere_with_sources(
            account_key,
            || std::env::var("COHERE_API_KEY").ok(),
            || {
                #[cfg(target_os = "windows")]
                {
                    windows_environment_key("COHERE_API_KEY")
                }
                #[cfg(not(target_os = "windows"))]
                {
                    None
                }
            },
        )
    }

    fn resolve_cohere_with_sources(
        &self,
        account_key: Option<&str>,
        process_environment: impl FnOnce() -> Option<String>,
        windows_environment: impl FnOnce() -> Option<String>,
    ) -> (Self, Option<VoiceKeySource>) {
        let mut resolved = self.clone();
        resolved.cohere_api_key = normalize_cohere_api_key(&self.cohere_api_key);
        if !resolved.cohere_api_key.is_empty() {
            return (resolved, Some(VoiceKeySource::Manual));
        }
        let candidate = |key: Option<String>, source| {
            key.map(|key| normalize_cohere_api_key(&key))
                .filter(|key| !key.is_empty())
                .map(|key| (key, source))
        };
        let detected = candidate(account_key.map(str::to_owned), VoiceKeySource::Account)
            .or_else(|| candidate(process_environment(), VoiceKeySource::ProcessEnvironment))
            .or_else(|| candidate(windows_environment(), VoiceKeySource::WindowsEnvironment));
        if let Some((key, source)) = detected {
            resolved.cohere_api_key = key;
            return (resolved, Some(source));
        }
        (resolved, None)
    }

    fn resolve_with_sources(
        &self,
        account_key: Option<&str>,
        process_environment: impl FnOnce() -> Option<String>,
        windows_environment: impl FnOnce() -> Option<String>,
        legacy_config: impl FnOnce() -> Option<String>,
    ) -> (Self, Option<VoiceKeySource>) {
        let mut resolved = self.clone();
        resolved.api_key = normalize_api_key(&self.api_key);
        if !resolved.api_key.is_empty() {
            return (resolved, Some(VoiceKeySource::Manual));
        }
        let candidate = |key: Option<String>, source| {
            key.map(|key| normalize_api_key(&key))
                .filter(|key| !key.is_empty())
                .map(|key| (key, source))
        };
        let detected = candidate(account_key.map(str::to_owned), VoiceKeySource::Account)
            .or_else(|| candidate(process_environment(), VoiceKeySource::ProcessEnvironment))
            .or_else(|| candidate(windows_environment(), VoiceKeySource::WindowsEnvironment))
            .or_else(|| candidate(legacy_config(), VoiceKeySource::LegacyConfig));
        if let Some((key, source)) = detected {
            resolved.api_key = key;
            return (resolved, Some(source));
        }
        (resolved, None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKeySource {
    Manual,
    Account,
    ProcessEnvironment,
    WindowsEnvironment,
    LegacyConfig,
}

impl VoiceKeySource {
    pub fn hint(self) -> &'static str {
        self.hint_for(VoiceProvider::Deepgram)
    }

    pub fn hint_for(self, provider: VoiceProvider) -> &'static str {
        match (provider, self) {
            (VoiceProvider::Deepgram, Self::Manual) => "Using your Multibot API key override",
            (VoiceProvider::Deepgram, Self::Account) => {
                "Using the Deepgram key synced from your Multibot account"
            }
            (VoiceProvider::Deepgram, Self::ProcessEnvironment) => {
                "Using DEEPGRAM_API_KEY from the process environment"
            }
            (VoiceProvider::Deepgram, Self::WindowsEnvironment) => {
                "Using synced DEEPGRAM_API_KEY from Windows environment"
            }
            (VoiceProvider::Deepgram, Self::LegacyConfig) => {
                "Using the legacy ZigShell API key (read-only)"
            }
            (VoiceProvider::Cohere, Self::Manual) => {
                "Using your Multibot Cohere API key override"
            }
            (VoiceProvider::Cohere, Self::Account) => {
                "Using the Cohere key synced from your Multibot account"
            }
            (VoiceProvider::Cohere, Self::WindowsEnvironment) => {
                "Using synced COHERE_API_KEY from Windows environment"
            }
            (VoiceProvider::Cohere, _) => {
                "Using COHERE_API_KEY from the process environment"
            }
        }
    }
}

pub fn normalize_api_key(raw: &str) -> String {
    let bytes = raw.as_bytes();
    // Legacy deepgram_key.zig accepts a bounded 40-digit hex key in pasted text.
    for (i, key) in bytes.windows(40).enumerate() {
        if key.iter().all(u8::is_ascii_hexdigit)
            && (i == 0 || !bytes[i - 1].is_ascii_hexdigit())
            && (i + 40 == bytes.len() || !bytes[i + 40].is_ascii_hexdigit())
        {
            return raw[i..i + 40].to_ascii_lowercase();
        }
    }
    raw.trim_matches(|c: char| !c.is_ascii_graphic() || matches!(c, '\'' | '"'))
        .to_owned()
}

/// Cohere keys are opaque, so trim wrapping whitespace and quotes only. Never
/// run the Deepgram bounded-hex extractor on them.
pub fn normalize_cohere_api_key(raw: &str) -> String {
    raw.trim_matches(|c: char| !c.is_ascii_graphic() || matches!(c, '\'' | '"'))
        .to_owned()
}

fn legacy_config_key(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("deepgram_api_key")?.as_str().map(str::to_owned)
}

#[cfg(target_os = "windows")]
fn windows_environment_key(var_name: &str) -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }
    let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
    let name: Vec<u16> = var_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buffer = [0u16; 513];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // HKEY_CURRENT_USER is a sign-extended predefined handle on Win64.
    let result = unsafe {
        RegGetValueW(
            0x8000_0001u32 as i32 as isize as *mut c_void,
            subkey.as_ptr(),
            name.as_ptr(),
            2,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if result != 0 {
        return None;
    }
    let end = buffer.iter().position(|&c| c == 0)?;
    let key = String::from_utf16(&buffer[..end]).ok()?;
    Some(key.trim().to_owned())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DictationPhase {
    #[default]
    Off,
    Listening,
    Finishing,
}

impl DictationPhase {
    pub fn start(&mut self) {
        *self = Self::Listening;
    }
    pub fn stop(&mut self) {
        if *self == Self::Listening {
            *self = Self::Finishing;
        }
    }
    pub fn finish(&mut self) {
        *self = Self::Off;
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "",
            Self::Listening => "● Listening",
            Self::Finishing => "Transcribing…",
        }
    }
}

pub fn parse_transcript(status: u16, body: &str) -> Result<String> {
    match status {
        200..=299 => {}
        401 | 403 => bail!("Deepgram rejected the API key. Check Settings → Voice."),
        429 => bail!("Deepgram is rate limited. Try dictation again shortly."),
        _ => bail!("Deepgram request failed (HTTP {status})."),
    }
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| anyhow::anyhow!("Deepgram returned an invalid response."))?;
    let alternative = value.pointer("/results/channels/0/alternatives/0");
    alternative
        .and_then(|v| v.pointer("/paragraphs/transcript"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            alternative
                .and_then(|v| v.get("transcript"))
                .and_then(|v| v.as_str())
        })
        .map(|s| s.trim().to_owned())
        .ok_or_else(|| anyhow::anyhow!("Deepgram response contained no transcript."))
}

pub fn append_transcript(current: &str, transcript: &str) -> String {
    let transcript = transcript.trim();
    if transcript.is_empty() {
        return current.to_owned();
    }
    let separator = if current.is_empty() || current.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{current}{separator}{transcript}")
}

/// One HTTP client for every Deepgram and Cohere voice request. Reusing it keeps TLS sessions
/// and keep-alive sockets warm across dictation and call turns, so only the first request pays
/// the TCP and TLS handshake.
pub(crate) fn shared_voice_http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30)))
                .build(),
        )
    })
}

pub fn transcribe_pcm(config: &VoiceSettings, pcm: &[u8]) -> Result<String> {
    match config.provider {
        VoiceProvider::Deepgram => transcribe_at(config, pcm, &config.listen_url()?),
        VoiceProvider::Cohere => transcribe_cohere_at(config, pcm, COHERE_TRANSCRIBE_URL),
    }
}

fn transcribe_at(config: &VoiceSettings, pcm: &[u8], url: &str) -> Result<String> {
    config.validate()?;
    if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
        bail!("Microphone returned no valid 16-bit audio.");
    }
    let mut response = shared_voice_http_agent()
        .post(url)
        .header("Authorization", format!("Token {}", config.api_key.trim()))
        .header("Content-Type", "audio/raw")
        .send(pcm)
        .map_err(|_| {
            anyhow::anyhow!("Cannot reach Deepgram. Check your connection and try again.")
        })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return parse_transcript(status, "");
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_to_string()
        .map_err(|_| anyhow::anyhow!("Could not read the Deepgram response."))?;
    parse_transcript(status, &body)
}

/// Wraps 16-bit PCM in a 44-byte RIFF/WAVE header for Cohere.
pub fn encode_pcm16_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Result<Vec<u8>> {
    if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
        bail!("Microphone returned no valid 16-bit audio.");
    }
    let data_len = u32::try_from(pcm.len())
        .map_err(|_| anyhow::anyhow!("Dictation audio is too long to encode."))?;
    let riff_len = data_len
        .checked_add(36)
        .ok_or_else(|| anyhow::anyhow!("Dictation audio is too long to encode."))?;
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    Ok(wav)
}

/// Cohere requires `model` and `language` before the `file` part.
fn build_cohere_multipart(boundary: &str, model: &str, language: &str, wav: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512);
    for (name, value) in [("model", model), ("language", language)] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

pub fn parse_cohere_transcript(status: u16, body: &str) -> Result<String> {
    match status {
        200..=299 => {}
        401 | 403 => bail!("Cohere rejected the API key. Check Settings → Voice."),
        429 => bail!(
            "Cohere is rate limited (trial keys allow 20 req/min, 1,000/month). Try again shortly or switch back to Deepgram."
        ),
        _ => bail!("Cohere request failed (HTTP {status})."),
    }
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| anyhow::anyhow!("Cohere returned an invalid response."))?;
    value
        .get("text")
        .and_then(|value| value.as_str())
        .map(|text| text.trim().to_owned())
        .ok_or_else(|| anyhow::anyhow!("Cohere response contained no transcript."))
}

fn transcribe_cohere_at(config: &VoiceSettings, pcm: &[u8], url: &str) -> Result<String> {
    config.validate()?;
    let wav = encode_pcm16_wav(pcm, 16_000, 1)?;
    let language = config.cohere_language()?;
    let body = build_cohere_multipart(
        COHERE_MULTIPART_BOUNDARY,
        COHERE_TRANSCRIBE_MODEL,
        language,
        &wav,
    );
    let mut response = shared_voice_http_agent()
        .post(url)
        .header(
            "Authorization",
            format!("Bearer {}", config.cohere_api_key.trim()),
        )
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={COHERE_MULTIPART_BOUNDARY}"),
        )
        .header("Accept", "application/json")
        .send(body.as_slice())
        .map_err(|_| {
            anyhow::anyhow!("Cannot reach Cohere. Check your connection and try again.")
        })?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_to_string()
        .unwrap_or_default();
    parse_cohere_transcript(status, &text)
}

// 16 kHz mono PCM16, inspected in 20 ms frames.
const FRAME_BYTES: usize = 640;
const MIN_SEGMENT_BYTES: usize = 3 * 32_000;
const MAX_SEGMENT_BYTES: usize = 14 * 32_000;
const QUIET_FRAMES: usize = 30;
const SPEECH_RMS: f64 = 400.0;

fn frame_rms(frame: &[u8]) -> f64 {
    let (sum, count) = frame
        .as_chunks::<2>()
        .0
        .iter()
        .fold((0.0, 0), |(sum, count), sample| {
            let sample = f64::from(i16::from_le_bytes([sample[0], sample[1]]));
            (sum + sample * sample, count + 1)
        });
    if count == 0 {
        0.0
    } else {
        (sum / f64::from(count)).sqrt()
    }
}

pub const WAVEFORM_BARS: usize = 5;

pub fn audio_level(pcm: &[u8]) -> f32 {
    let rms = frame_rms(pcm);
    if pcm.len() < 2 || rms < 180.0 {
        return 0.0;
    }
    ((rms - 180.0) / 3820.0)
        .clamp(0.0, 1.0)
        .sqrt()
        .clamp(0.08, 1.0) as f32
}

pub fn waveform_bar_heights(levels: &[f32; WAVEFORM_BARS]) -> [f32; WAVEFORM_BARS] {
    levels.map(|lv| {
        if lv <= 0.01 {
            2.5
        } else {
            2.5 + lv.clamp(0.0, 1.0) * 11.5
        }
    })
}

pub fn has_speech(pcm: &[u8]) -> bool {
    pcm.chunks(FRAME_BYTES)
        .any(|frame| frame_rms(frame) >= SPEECH_RMS)
}

/// Returns a sample-aligned utterance boundary, leaving the rest for the next request.
pub fn utterance_boundary(pcm: &[u8]) -> Option<usize> {
    let mut quiet = 0;
    for (index, frame) in pcm[..pcm.len().min(MAX_SEGMENT_BYTES)]
        .as_chunks::<FRAME_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        if frame_rms(frame) < SPEECH_RMS {
            quiet += 1;
        } else {
            quiet = 0;
        }
        let midpoint = (index + 1) * FRAME_BYTES - quiet * FRAME_BYTES / 2;
        if quiet >= QUIET_FRAMES && midpoint >= MIN_SEGMENT_BYTES {
            return Some(midpoint);
        }
    }
    if pcm.len() < MAX_SEGMENT_BYTES {
        return None;
    }
    let start = MAX_SEGMENT_BYTES - MIN_SEGMENT_BYTES;
    let mut quietest = (f64::INFINITY, MAX_SEGMENT_BYTES);
    for (index, frame) in pcm[start..MAX_SEGMENT_BYTES]
        .as_chunks::<FRAME_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        let rms = frame_rms(frame);
        if rms <= quietest.0 {
            quietest = (rms, start + index * FRAME_BYTES + FRAME_BYTES / 2);
        }
    }
    Some(quietest.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn pcm_frames(amplitude: i16, frames: usize) -> Vec<u8> {
        amplitude.to_le_bytes().repeat(frames * FRAME_BYTES / 2)
    }

    fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn audio_levels_keep_quiet_rooms_at_rest_and_respond_to_speech() {
        for amplitude in [0, 179, -179] {
            let level = audio_level(&pcm_frames(amplitude, 1));
            assert_eq!(level, 0.0);
            assert_eq!(waveform_bar_heights(&[level; WAVEFORM_BARS]), [2.5; 5]);
        }
        for amplitude in [1000, -1000, 2000, -2000] {
            let level = audio_level(&pcm_frames(amplitude, 1));
            assert!((0.4..0.95).contains(&level));
        }
        assert_eq!(audio_level(&180i16.to_le_bytes()), 0.08);
        for amplitude in [4000, -4000, i16::MAX, i16::MIN] {
            let level = audio_level(&pcm_frames(amplitude, 1));
            assert_eq!(level, 1.0);
            assert_eq!(waveform_bar_heights(&[level; WAVEFORM_BARS]), [14.0; 5]);
        }
        assert_eq!(
            waveform_bar_heights(&[-1.0, 0.01, 0.5, 1.0, 2.0]),
            [2.5, 2.5, 8.25, 14.0, 14.0]
        );
    }

    #[test]
    fn audio_levels_ignore_incomplete_pcm_samples() {
        assert_eq!(audio_level(&[]), 0.0);
        assert_eq!(audio_level(&[255]), 0.0);
        let mut pcm = pcm_frames(1000, 1);
        let expected = audio_level(&pcm);
        pcm.push(255);
        assert_eq!(audio_level(&pcm), expected);
    }

    #[test]
    fn nova3_eu_multilingual_defaults_and_language_overrides() {
        let mut config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        for language in ["multi", "en", "de", "en-US"] {
            assert_eq!(config.language, "multi");
            let override_config = VoiceSettings {
                language: language.into(),
                ..config.clone()
            };
            let url = override_config.listen_url().unwrap();
            let (base, query) = url.split_once('?').unwrap();
            assert_eq!(base, "https://api.eu.deepgram.com/v1/listen");
            let params: std::collections::HashMap<_, _> = query
                .split('&')
                .map(|p| p.split_once('=').unwrap())
                .collect();
            for (key, value) in [
                ("model", "nova-3"),
                ("smart_format", "true"),
                ("punctuate", "true"),
                ("paragraphs", "true"),
                ("filler_words", "false"),
                ("encoding", "linear16"),
                ("sample_rate", "16000"),
                ("channels", "1"),
                ("mip_opt_out", "true"),
                ("language", language),
            ] {
                assert_eq!(params.get(key), Some(&value));
            }
        }
        for invalid in ["", "de&model=other", "en US", "de\n"] {
            config.language = invalid.into();
            assert!(config.listen_url().is_err());
        }
        let older: VoiceSettings =
            serde_json::from_str(r#"{"api_key":"test-key","language":"de"}"#).unwrap();
        assert!(older.listen_url().unwrap().ends_with("language=de"));
    }

    #[test]
    fn paragraph_transcripts_are_preferred_trimmed_and_fall_back() {
        for (paragraphs, expected) in [
            (
                serde_json::json!({"transcript": "  Hello.\n\nGrüße!  "}),
                "Hello.\n\nGrüße!",
            ),
            (serde_json::json!({"transcript": " \n "}), "raw text"),
            (serde_json::json!({}), "raw text"),
            (serde_json::Value::Null, "raw text"),
        ] {
            let body = serde_json::json!({"results":{"channels":[{"alternatives":[{
                "transcript":" raw text ", "paragraphs":paragraphs
            }]}]}});
            assert_eq!(parse_transcript(200, &body.to_string()).unwrap(), expected);
        }
    }

    #[test]
    fn segmenter_keeps_continuous_speech_until_fourteen_seconds() {
        for frames in [1, 100, 150, 300, 699] {
            let pcm = pcm_frames(1000, frames);
            assert!(has_speech(&pcm));
            assert_eq!(utterance_boundary(&pcm), None);
        }
        let pcm = pcm_frames(1000, 700);
        assert_eq!(
            utterance_boundary(&pcm),
            Some(14 * 32_000 - FRAME_BYTES / 2)
        );
    }

    #[test]
    fn segmenter_waits_for_minimum_and_six_hundred_ms_then_cuts_mid_pause() {
        let mut pcm = pcm_frames(1000, 150);
        pcm.extend(pcm_frames(399, 29));
        assert_eq!(utterance_boundary(&pcm), None);
        pcm.extend(pcm_frames(399, 1));
        assert_eq!(utterance_boundary(&pcm), Some(165 * FRAME_BYTES));
        // A loud frame breaks the consecutive silence run.
        pcm[170 * FRAME_BYTES..171 * FRAME_BYTES].copy_from_slice(&pcm_frames(400, 1));
        assert_eq!(utterance_boundary(&pcm), None);
        let mut early_pause = pcm_frames(1000, 50);
        early_pause.extend(pcm_frames(0, 30));
        assert_eq!(utterance_boundary(&early_pause), None);
        early_pause.extend(pcm_frames(1000, 70));
        assert_eq!(utterance_boundary(&early_pause), None);
    }

    #[test]
    fn segmenter_force_cut_uses_quietest_frame_in_final_three_seconds() {
        let mut pcm = pcm_frames(2000, 710);
        pcm[400 * FRAME_BYTES..401 * FRAME_BYTES].fill(0); // Outside the search window.
        pcm[610 * FRAME_BYTES..611 * FRAME_BYTES].copy_from_slice(&pcm_frames(-100, 1));
        pcm[650 * FRAME_BYTES..651 * FRAME_BYTES].copy_from_slice(&pcm_frames(200, 1));
        assert_eq!(utterance_boundary(&pcm[..699 * FRAME_BYTES]), None);
        let boundary = utterance_boundary(&pcm).unwrap();
        assert_eq!(boundary, 610 * FRAME_BYTES + FRAME_BYTES / 2);
        assert_eq!(boundary % 2, 0);
        let remainder = pcm.split_off(boundary);
        assert!(has_speech(&pcm));
        assert!(has_speech(&remainder));
        assert_eq!(pcm.len() + remainder.len(), 710 * FRAME_BYTES);
    }

    #[test]
    fn silence_is_skipped_and_short_final_speech_can_be_flushed() {
        for amplitude in [0, 399, -399] {
            let silence = pcm_frames(amplitude, 700);
            let cut = utterance_boundary(&silence).unwrap();
            assert!(cut >= MIN_SEGMENT_BYTES);
            assert!(!has_speech(&silence[..cut]));
            assert!(!has_speech(&silence[cut..]));
        }
        assert!(!has_speech(&[]));
        assert!(!has_speech(&[1]));
        let final_speech = pcm_frames(-400, 20);
        assert_eq!(utterance_boundary(&final_speech), None);
        assert!(has_speech(&final_speech));
        assert!(has_speech(&1000i16.to_le_bytes()));
    }

    #[test]
    fn account_key_enables_dictation_without_legacy_and_clears_on_signout() {
        let config = VoiceSettings {
            language: "de".into(),
            ..Default::default()
        };
        let (synced, source) = config.resolve_with_sources(
            Some("account-key"),
            || panic!("account must beat the process environment"),
            || panic!("account must beat the Windows environment"),
            || panic!("account must not require legacy settings"),
        );
        assert!(synced.validate().is_ok());
        assert_eq!(source, Some(VoiceKeySource::Account));
        assert_eq!(synced.language, "de");
        assert!(config.api_key.is_empty());
        let (signed_out, source) = config.resolve_with_sources(None, || None, || None, || None);
        assert!(signed_out.validate().is_err());
        assert_eq!(source, None);
        let local = VoiceSettings {
            api_key: "local-key".into(),
            ..Default::default()
        };
        let (resolved, source) = local.resolved(Some("account-key"));
        assert_eq!(resolved.api_key, "local-key");
        assert_eq!(source, Some(VoiceKeySource::Manual));
        assert!(!format!("{synced:?}").contains("account-key"));
    }

    #[test]
    fn dictation_lifecycle_and_repeated_stop() {
        let mut phase = DictationPhase::default();
        assert_eq!(phase, DictationPhase::Off);
        phase.stop();
        assert_eq!(phase, DictationPhase::Off);
        phase.start();
        assert_eq!(phase.label(), "● Listening");
        phase.stop();
        phase.stop();
        assert_eq!(phase, DictationPhase::Finishing);
        phase.finish();
        assert_eq!(phase, DictationPhase::Off);
    }

    #[test]
    fn appends_without_clobbering_typed_text_or_unicode() {
        assert_eq!(
            append_transcript("Typed draft", " dictated words "),
            "Typed draft dictated words"
        );
        assert_eq!(
            append_transcript("日本語\n", "Grüße 🌍"),
            "日本語\nGrüße 🌍"
        );
        assert_eq!(append_transcript("", "Hello."), "Hello.");
        assert_eq!(append_transcript("keep ", "  "), "keep ");
    }

    #[test]
    fn validates_key_language_and_audio_contract() {
        let mut config = VoiceSettings::default();
        assert!(
            config
                .listen_url()
                .unwrap_err()
                .to_string()
                .contains("API key")
        );
        config.api_key = "secret".into();
        assert!(
            config
                .listen_url()
                .unwrap()
                .contains("encoding=linear16&sample_rate=16000&channels=1")
        );
        config.language = "de&key=leak".into();
        assert!(config.listen_url().is_err());
        config.language = "de".into();
        config.api_key = "secret\r\nHeader: value".into();
        assert!(config.validate().is_err());
        assert!(!format!("{config:?}").contains("secret"));
    }

    #[test]
    fn parses_silence_unicode_and_safe_errors() {
        assert_eq!(
            parse_transcript(
                200,
                r#"{"results":{"channels":[{"alternatives":[{"transcript":"Grüße!"}]}]}}"#
            )
            .unwrap(),
            "Grüße!"
        );
        assert_eq!(
            parse_transcript(
                200,
                r#"{"results":{"channels":[{"alternatives":[{"transcript":""}]}]}}"#
            )
            .unwrap(),
            ""
        );
        assert!(parse_transcript(200, "{}").is_err());
        assert!(parse_transcript(200, "not json").is_err());
        assert!(
            parse_transcript(401, "secret response")
                .unwrap_err()
                .to_string()
                .contains("API key")
        );
        assert!(
            parse_transcript(429, "")
                .unwrap_err()
                .to_string()
                .contains("rate limited")
        );
        assert!(
            !parse_transcript(500, "secret response")
                .unwrap_err()
                .to_string()
                .contains("secret")
        );
    }

    #[test]
    fn posts_pcm_with_auth_and_returns_transcript() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/listen", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let headers = String::from_utf8(request).unwrap().to_ascii_lowercase();
            assert!(headers.starts_with("post /v1/listen "));
            assert!(headers.contains("authorization: token test-key"));
            assert!(headers.contains("content-type: audio/raw"));
            let mut audio = [0; 4];
            stream.read_exact(&mut audio).unwrap();
            assert_eq!(audio, [1, 0, 2, 0]);
            let body = serde_json::json!({
                "metadata": {"padding": "x".repeat(100 * 1024)},
                "results": {"channels": [{"alternatives": [{
                    "transcript": "hello world",
                    "paragraphs": {"transcript": "Hello world."}
                }]}]}
            })
            .to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let config = VoiceSettings {
            api_key: "test-key".into(),
            ..Default::default()
        };
        assert_eq!(
            transcribe_at(&config, &[1, 0, 2, 0], &url).unwrap(),
            "Hello world."
        );
        worker.join().unwrap();
    }

    #[test]
    fn key_resolution_priority_and_empty_sources() {
        let config = VoiceSettings {
            api_key: "  'own-key'  ".into(),
            ..Default::default()
        };
        let (resolved, source) = config.resolve_with_sources(
            None,
            || panic!("manual key must win"),
            || panic!("manual key must win"),
            || panic!("manual key must win"),
        );
        assert_eq!(resolved.api_key, "own-key");
        assert_eq!(source, Some(VoiceKeySource::Manual));

        let config = VoiceSettings::default();
        let (resolved, source) = config.resolve_with_sources(
            None,
            || Some(" \"process-key\"\n".into()),
            || panic!("process environment must win"),
            || panic!("process environment must win"),
        );
        assert_eq!(resolved.api_key, "process-key");
        assert_eq!(source, Some(VoiceKeySource::ProcessEnvironment));
        let (resolved, source) = config.resolve_with_sources(
            None,
            || Some(" \"\" ".into()),
            || Some(" 'registry-key' ".into()),
            || panic!("Windows environment must beat legacy config"),
        );
        assert_eq!(resolved.api_key, "registry-key");
        assert_eq!(source, Some(VoiceKeySource::WindowsEnvironment));
        assert_eq!(
            source.unwrap().hint(),
            "Using synced DEEPGRAM_API_KEY from Windows environment"
        );
        assert!(!source.unwrap().hint().contains(&resolved.api_key));
        let (resolved, source) = config.resolve_with_sources(
            None,
            || None,
            || Some(" \t ".into()),
            || Some("legacy-key".into()),
        );
        assert_eq!(resolved.api_key, "legacy-key");
        assert_eq!(source, Some(VoiceKeySource::LegacyConfig));
        assert!(config.api_key.is_empty());
        assert!(
            !serde_json::to_string(&config)
                .unwrap()
                .contains("legacy-key")
        );
        let (resolved, source) = config.resolve_with_sources(None, || None, || None, || None);
        assert!(resolved.api_key.is_empty());
        assert_eq!(source, None);
    }

    #[test]
    fn normalizes_quotes_whitespace_and_bounded_legacy_hex_keys() {
        assert_eq!(normalize_api_key(" \t'\"opaque-key\"'\r\n"), "opaque-key");
        let upper = "ABCDEF0123456789ABCDEF0123456789ABCDEF01";
        assert_eq!(upper.len(), 40);
        assert_eq!(
            normalize_api_key(&format!("key: '{upper}'")),
            upper.to_ascii_lowercase()
        );
        let oversized = "A".repeat(41);
        assert_eq!(normalize_api_key(&oversized), oversized);
        let config = VoiceSettings {
            api_key: normalize_api_key("'not a key'"),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn voice_speed_cycles_labels_and_defaults_legacy_settings() {
        assert_eq!(VoiceSpeed::default(), VoiceSpeed::S100);
        assert_eq!(VoiceSpeed::S100.label(), "1x");
        assert_eq!(VoiceSpeed::S125.label(), "1.25x");
        assert_eq!(VoiceSpeed::S140.label(), "1.4x");
        assert_eq!(VoiceSpeed::S150.label(), "1.5x");
        assert_eq!(VoiceSpeed::S100.query_value(), "1.0");
        assert_eq!(VoiceSpeed::S125.query_value(), "1.25");
        assert_eq!(VoiceSpeed::S140.query_value(), "1.4");
        assert_eq!(VoiceSpeed::S150.query_value(), "1.5");
        assert_eq!(VoiceSpeed::S100.next(), VoiceSpeed::S125);
        assert_eq!(VoiceSpeed::S125.next(), VoiceSpeed::S140);
        assert_eq!(VoiceSpeed::S140.next(), VoiceSpeed::S150);
        assert_eq!(VoiceSpeed::S150.next(), VoiceSpeed::S100);

        let legacy: VoiceSettings =
            serde_json::from_str(r#"{"api_key":"legacy-key","language":"de"}"#).unwrap();
        assert_eq!(legacy.speed, VoiceSpeed::S100);
        let fast: VoiceSettings = serde_json::from_str(
            r#"{"api_key":"legacy-key","language":"de","speed":"s140"}"#,
        )
        .unwrap();
        assert_eq!(fast.speed, VoiceSpeed::S140);
        let round_trip: VoiceSettings =
            serde_json::from_str(&serde_json::to_string(&fast).unwrap()).unwrap();
        assert_eq!(round_trip, fast);
    }

    #[test]
    fn voice_turn_pace_cycles_labels_and_defaults_legacy_settings() {
        assert_eq!(VoiceTurnPace::default(), VoiceTurnPace::Balanced);
        assert_eq!(VoiceTurnPace::Snappy.label(), "Snappy");
        assert_eq!(VoiceTurnPace::Balanced.label(), "Balanced");
        assert_eq!(VoiceTurnPace::Patient.label(), "Patient");
        assert_eq!(VoiceTurnPace::Snappy.next(), VoiceTurnPace::Balanced);
        assert_eq!(VoiceTurnPace::Balanced.next(), VoiceTurnPace::Patient);
        assert_eq!(VoiceTurnPace::Patient.next(), VoiceTurnPace::Snappy);

        let legacy: VoiceSettings =
            serde_json::from_str(r#"{"api_key":"legacy-key","language":"de"}"#).unwrap();
        assert_eq!(legacy.turn_pace, VoiceTurnPace::Balanced);
        let patient: VoiceSettings = serde_json::from_str(r#"{"turn_pace":"patient"}"#).unwrap();
        assert_eq!(patient.turn_pace, VoiceTurnPace::Patient);
        let round_trip: VoiceSettings =
            serde_json::from_str(&serde_json::to_string(&patient).unwrap()).unwrap();
        assert_eq!(round_trip, patient);
    }

    #[test]
    fn voice_agent_model_cycles_and_defaults_legacy_settings() {
        let opus = VoiceAgentModel::OpusMedium;
        let sonnet = VoiceAgentModel::SonnetLow;
        assert_eq!(
            (opus.label(), opus.model_flag(), opus.effort_flag()),
            ("Opus 5.6 Medium", "opus", "medium")
        );
        assert_eq!(
            (sonnet.label(), sonnet.model_flag(), sonnet.effort_flag()),
            ("Sonnet 5.6 Low", "sonnet", "low")
        );
        assert_eq!(opus.next(), sonnet);
        assert_eq!(sonnet.next(), opus);

        let legacy: VoiceSettings =
            serde_json::from_str(r#"{"api_key":"legacy-key","language":"de"}"#).unwrap();
        assert_eq!(legacy.agent_model, opus);
        let saved = VoiceSettings {
            agent_model: sonnet,
            ..Default::default()
        };
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains(r#""agent_model":"sonnet_low""#), "{json}");
        assert_eq!(serde_json::from_str::<VoiceSettings>(&json).unwrap(), saved);
    }

    #[test]
    fn legacy_settings_default_to_deepgram_and_cohere_round_trips() {
        let legacy: VoiceSettings =
            serde_json::from_str(r#"{"api_key":"legacy-key","language":"de"}"#).unwrap();
        assert_eq!(legacy.provider, VoiceProvider::Deepgram);
        assert!(legacy.cohere_api_key.is_empty());
        assert_eq!(legacy.api_key, "legacy-key");

        let cohere: VoiceSettings = serde_json::from_str(
            r#"{"provider":"cohere","cohere_api_key":"cohere-key","language":"en"}"#,
        )
        .unwrap();
        assert_eq!(cohere.provider, VoiceProvider::Cohere);
        assert_eq!(cohere.provider.label(), "Cohere Transcribe 2");
        let round_trip: VoiceSettings =
            serde_json::from_str(&serde_json::to_string(&cohere).unwrap()).unwrap();
        assert_eq!(round_trip, cohere);
    }

    #[test]
    fn debug_redacts_both_dictation_keys() {
        let config = VoiceSettings {
            api_key: "deepgram-secret".into(),
            cohere_api_key: "cohere-secret".into(),
            ..Default::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("deepgram-secret"));
        assert!(!debug.contains("cohere-secret"));
        assert!(debug.contains("[redacted]"));
    }

    #[test]
    fn cohere_keys_stay_opaque_and_only_lose_quotes_and_whitespace() {
        assert_eq!(
            normalize_cohere_api_key(" \t'cohere-key_42'\r\n"),
            "cohere-key_42"
        );
        let hex = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(hex.len(), 40);
        assert_eq!(normalize_cohere_api_key(hex), hex);
        let mixed = format!("Key-{hex}-More");
        assert_eq!(normalize_cohere_api_key(&mixed), mixed);
        let upper = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        assert_eq!(normalize_cohere_api_key(upper), upper);
        let long = "k".repeat(200);
        assert_eq!(normalize_cohere_api_key(&long), long);
    }

    #[test]
    fn cohere_language_maps_multi_auto_and_primary_subtags() {
        let config = |language: &str| VoiceSettings {
            language: language.into(),
            ..Default::default()
        };
        assert_eq!(config("multi").cohere_language().unwrap(), "auto");
        assert_eq!(config(" auto ").cohere_language().unwrap(), "auto");
        assert_eq!(config("en-US").cohere_language().unwrap(), "en");
        assert_eq!(config("de-DE").cohere_language().unwrap(), "de");
        assert_eq!(config("fr").cohere_language().unwrap(), "fr");
        assert_eq!(config("ZH").cohere_language().unwrap(), "zh");
        for invalid in ["", "xx", "de&bad"] {
            assert!(config(invalid).cohere_language().is_err());
        }
        let cohere = VoiceSettings {
            provider: VoiceProvider::Cohere,
            cohere_api_key: "cohere-key".into(),
            language: "xx".into(),
            ..Default::default()
        };
        assert!(cohere.validate().is_err());
        let blank = VoiceSettings {
            provider: VoiceProvider::Cohere,
            ..Default::default()
        };
        assert!(
            blank
                .validate()
                .unwrap_err()
                .to_string()
                .contains("Cohere API key")
        );
        let bearer = VoiceSettings {
            provider: VoiceProvider::Cohere,
            cohere_api_key: "Bearer secret".into(),
            ..Default::default()
        };
        assert!(
            bearer
                .validate()
                .unwrap_err()
                .to_string()
                .contains("Bearer")
        );
    }

    #[test]
    fn encodes_pcm16_into_a_riff_wave_container() {
        let wav = encode_pcm16_wav(&[1, 0, 2, 0], 16_000, 1).unwrap();
        assert_eq!(wav.len(), 48);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 40);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 4);
        assert_eq!(&wav[44..], &[1, 0, 2, 0]);

        let stereo = encode_pcm16_wav(&[1, 0, 2, 0, 3, 0, 4, 0], 48_000, 2).unwrap();
        assert_eq!(u32::from_le_bytes(stereo[28..32].try_into().unwrap()), 192_000);
        assert_eq!(u16::from_le_bytes(stereo[32..34].try_into().unwrap()), 4);

        assert!(encode_pcm16_wav(&[], 16_000, 1).is_err());
        assert!(encode_pcm16_wav(&[1, 0, 2], 16_000, 1).is_err());
    }

    #[test]
    fn parses_cohere_transcripts_and_maps_http_errors() {
        assert_eq!(
            parse_cohere_transcript(200, r#"{"text":"  Hello Cohere.  "}"#).unwrap(),
            "Hello Cohere."
        );
        assert_eq!(parse_cohere_transcript(201, r#"{"text":""}"#).unwrap(), "");
        for status in [401, 403] {
            assert!(
                parse_cohere_transcript(status, "")
                    .unwrap_err()
                    .to_string()
                    .contains("API key")
            );
        }
        assert!(
            parse_cohere_transcript(429, "")
                .unwrap_err()
                .to_string()
                .contains("rate limited")
        );
        assert!(
            parse_cohere_transcript(429, "")
                .unwrap_err()
                .to_string()
                .contains("switch back to Deepgram")
        );
        assert!(
            parse_cohere_transcript(500, "secret response")
                .unwrap_err()
                .to_string()
                .contains("HTTP 500")
        );
        assert!(
            !parse_cohere_transcript(500, "secret response")
                .unwrap_err()
                .to_string()
                .contains("secret")
        );
        assert!(
            parse_cohere_transcript(200, "{}")
                .unwrap_err()
                .to_string()
                .contains("no transcript")
        );
        assert!(
            parse_cohere_transcript(200, "not json")
                .unwrap_err()
                .to_string()
                .contains("invalid response")
        );
    }

    #[test]
    fn cohere_resolution_uses_its_own_key_sources_only() {
        let manual = VoiceSettings {
            provider: VoiceProvider::Cohere,
            cohere_api_key: " 'manual-cohere' ".into(),
            ..Default::default()
        };
        let (resolved, source) = manual.resolved(None);
        assert_eq!(resolved.cohere_api_key, "manual-cohere");
        assert_eq!(source, Some(VoiceKeySource::Manual));

        let config = VoiceSettings {
            provider: VoiceProvider::Cohere,
            ..Default::default()
        };
        let (resolved, source) = config.resolve_cohere_with_sources(
            None,
            || Some(" \"process-cohere\"\n".into()),
            || panic!("process environment must win"),
        );
        assert_eq!(resolved.cohere_api_key, "process-cohere");
        assert_eq!(source, Some(VoiceKeySource::ProcessEnvironment));
        assert_eq!(
            source.unwrap().hint_for(VoiceProvider::Cohere),
            "Using COHERE_API_KEY from the process environment"
        );

        let (resolved, source) = config.resolve_cohere_with_sources(
            None,
            || Some(" \t ".into()),
            || Some(" 'windows-cohere' ".into()),
        );
        assert_eq!(resolved.cohere_api_key, "windows-cohere");
        assert_eq!(source, Some(VoiceKeySource::WindowsEnvironment));
        assert_eq!(
            source.unwrap().hint_for(VoiceProvider::Cohere),
            "Using synced COHERE_API_KEY from Windows environment"
        );

        let (resolved, source) = config.resolve_cohere_with_sources(None, || None, || None);
        assert!(resolved.cohere_api_key.is_empty());
        assert_eq!(source, None);

        // The Deepgram account key and the legacy ZigShell config never feed Cohere.
        let (resolved, source) = config.resolved(Some("account-deepgram-key"));
        assert_ne!(resolved.cohere_api_key, "account-deepgram-key");
        assert!(resolved.api_key.is_empty());
        assert_ne!(source, Some(VoiceKeySource::Account));
    }

    #[test]
    fn resolved_with_accounts_feeds_each_provider_only_its_own_account_key() {
        let cohere = VoiceSettings {
            provider: VoiceProvider::Cohere,
            ..Default::default()
        };
        let (resolved, source) = cohere.resolved_with_accounts(None, Some("account-cohere-key"));
        assert_eq!(resolved.provider, VoiceProvider::Cohere);
        assert_eq!(resolved.cohere_api_key, "account-cohere-key");
        assert_eq!(source, Some(VoiceKeySource::Account));
        assert_eq!(
            source.unwrap().hint_for(VoiceProvider::Cohere),
            "Using the Cohere key synced from your Multibot account"
        );

        // A manual Cohere override still beats the account key.
        let manual = VoiceSettings {
            provider: VoiceProvider::Cohere,
            cohere_api_key: "manual-cohere".into(),
            ..Default::default()
        };
        let (resolved, source) = manual.resolved_with_accounts(None, Some("account-cohere-key"));
        assert_eq!(resolved.cohere_api_key, "manual-cohere");
        assert_eq!(source, Some(VoiceKeySource::Manual));

        // The Deepgram account key never reaches Cohere.
        let (resolved, source) = cohere.resolved_with_accounts(Some("account-deepgram-key"), None);
        assert_ne!(resolved.cohere_api_key, "account-deepgram-key");
        assert_ne!(source, Some(VoiceKeySource::Account));
        let (resolved, source) = cohere.resolved(Some("account-deepgram-key"));
        assert_ne!(resolved.cohere_api_key, "account-deepgram-key");
        assert_ne!(source, Some(VoiceKeySource::Account));

        // The Cohere account key never reaches the Deepgram key.
        let deepgram = VoiceSettings::default();
        let (resolved, source) =
            deepgram.resolved_with_accounts(None, Some("account-cohere-key"));
        assert_ne!(resolved.api_key, "account-cohere-key");
        assert_ne!(source, Some(VoiceKeySource::Account));
        let (resolved, source) = deepgram.resolved_deepgram(Some("account-deepgram-key"));
        assert_eq!(resolved.api_key, "account-deepgram-key");
        assert_eq!(source, Some(VoiceKeySource::Account));
    }

    #[test]
    fn deepgram_resolution_survives_an_active_cohere_provider() {
        let config = VoiceSettings {
            provider: VoiceProvider::Cohere,
            api_key: "deepgram-own".into(),
            cohere_api_key: "cohere-own".into(),
            ..Default::default()
        };
        let (resolved, source) = config.resolved_deepgram(None);
        assert_eq!(resolved.api_key, "deepgram-own");
        assert_eq!(resolved.cohere_api_key, "cohere-own");
        assert_eq!(resolved.provider, VoiceProvider::Cohere);
        assert_eq!(source, Some(VoiceKeySource::Manual));

        let config = VoiceSettings {
            provider: VoiceProvider::Cohere,
            ..Default::default()
        };
        let (resolved, source) = config.resolved_deepgram(Some("account-deepgram"));
        assert_eq!(resolved.api_key, "account-deepgram");
        assert_eq!(source, Some(VoiceKeySource::Account));
    }

    #[test]
    fn posts_cohere_multipart_with_fields_before_the_wav_file() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/v2/audio/transcriptions",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut header_bytes = Vec::new();
            let mut byte = [0u8; 1];
            while !header_bytes.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                header_bytes.push(byte[0]);
            }
            let headers = String::from_utf8(header_bytes).unwrap();
            let lower = headers.to_ascii_lowercase();
            assert!(lower.starts_with("post /v2/audio/transcriptions "));
            assert!(lower.contains("authorization: bearer test-cohere-key"));
            assert!(lower.contains("accept: application/json"));
            assert!(lower.contains("content-type: multipart/form-data; boundary="));
            let boundary = lower
                .split("boundary=")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .unwrap()
                .trim()
                .to_owned();
            let length: usize = lower
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next())
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0u8; length];
            stream.read_exact(&mut body).unwrap();
            let find = |needle: &[u8]| {
                body.windows(needle.len())
                    .position(|window| window == needle)
                    .unwrap()
            };
            let model = find(b"name=\"model\"");
            let language = find(b"name=\"language\"");
            let file = find(b"name=\"file\"");
            assert!(model < language && language < file);
            assert!(bytes_contain(&body[model..language], b"cohere-transcribe-2.0"));
            assert!(bytes_contain(&body[language..file], b"auto"));
            assert!(bytes_contain(
                &body[file..],
                b"filename=\"dictation.wav\""
            ));
            assert!(bytes_contain(&body[file..], b"Content-Type: audio/wav"));
            assert!(bytes_contain(&body, boundary.as_bytes()));
            assert_eq!(body.last(), Some(&b'\n'));
            let wav_start = body.windows(4).position(|w| w == b"RIFF").unwrap();
            let wav = &body[wav_start..wav_start + 48];
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
            assert_eq!(&wav[44..], &[1, 0, 2, 0]);
            let response = r#"{"text":" Hello Cohere. "}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
        });
        let config = VoiceSettings {
            provider: VoiceProvider::Cohere,
            cohere_api_key: "test-cohere-key".into(),
            language: "multi".into(),
            ..Default::default()
        };
        assert_eq!(
            transcribe_cohere_at(&config, &[1, 0, 2, 0], &url).unwrap(),
            "Hello Cohere."
        );
        worker.join().unwrap();
    }

    #[test]
    fn legacy_import_is_read_only_and_never_overrides_own_key() {
        let dir = std::env::temp_dir().join(format!("multibot-voice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = r#"{"deepgram_api_key":"legacy-key"}"#;
        std::fs::write(&path, original).unwrap();
        let mut config = VoiceSettings::default();
        let (resolved, source) =
            config.resolve_with_sources(None, || None, || None, || legacy_config_key(&dir));
        assert_eq!(resolved.api_key, "legacy-key");
        assert_eq!(source, Some(VoiceKeySource::LegacyConfig));
        assert!(config.api_key.is_empty());
        config.api_key = "own-key".into();
        let (resolved, source) =
            config.resolve_with_sources(None, || None, || None, || legacy_config_key(&dir));
        assert_eq!(resolved.api_key, "own-key");
        assert_eq!(source, Some(VoiceKeySource::Manual));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
