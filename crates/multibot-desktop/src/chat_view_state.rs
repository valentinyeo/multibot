use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DraftPicker {
    Harness,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftSession {
    pub agent: AgentKind,
    /// Program a Shell draft opens on `This PC`; ignored for every other harness and host.
    pub windows_shell: multibot_proto::LocalWindowsShell,
    /// None selects the general projects directory rather than a specific repository.
    pub cwd: Option<String>,
    pub host: String,
    /// Real workspace the draft was started in, so the spawned chat lands there.
    pub workspace_id: Option<String>,
    pub return_session: Option<SessionSummary>,
    /// Ctrl+K's previous item before the draft replaced it with the chat or room the draft
    /// left; Esc puts it back once it returns to that chat.
    pub previous_before_draft: Option<String>,
    pub open_picker: Option<DraftPicker>,
    /// Server asked to create or clone a project folder for this draft; its reply binds the draft.
    pub pending_project_dir_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FailedSend {
    pub message_id: String,
    pub text: String,
    pub reason: String,
    /// Set when a newer turn reached the agent while this send never did.
    pub skipped: Option<SkippedSend>,
}

/// Where a skipped send stays shown: just above the newer user message that overtook it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkippedSend {
    pub session_key: String,
    pub before_message_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReplyQuote {
    pub message_id: String,
    pub preview: String,
    pub full_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueuedTrayRow {
    pub message_id: String,
    pub preview: String,
    pub full_text: String,
}

/// One row of the queued messages tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueuedTrayItem {
    /// Waiting in the daemon's queue.
    Server(QueuedTrayRow),
    /// Waiting in this app's outbox.
    Local(multibot_core::outbox::OutboxEntry),
}

impl QueuedTrayItem {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Server(row) => &row.message_id,
            Self::Local(entry) => &entry.id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GalleryItem {
    Image {
        key: String,
        local_path: Option<PathBuf>,
        remote_file: Option<UploadedRemoteFile>,
        url: Option<String>,
        alt: String,
    },
    File {
        key: String,
        remote_file: Option<UploadedRemoteFile>,
        file_name: String,
        local_path: Option<PathBuf>,
        extension: String,
    },
}

impl GalleryItem {
    pub(crate) fn from_local_file(path: PathBuf) -> Self {
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "attachment".to_string());
        let extension = file_extension_badge(&file_name);
        Self::File {
            key: path.display().to_string(),
            remote_file: None,
            file_name,
            local_path: Some(path),
            extension,
        }
    }

    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Image { key, .. } | Self::File { key, .. } => key,
        }
    }

    pub(crate) fn local_path(&self) -> Option<&PathBuf> {
        match self {
            Self::Image { local_path, .. } | Self::File { local_path, .. } => local_path.as_ref(),
        }
    }

    pub(crate) fn remote_file(&self) -> Option<&UploadedRemoteFile> {
        match self {
            Self::Image { remote_file, .. } | Self::File { remote_file, .. } => {
                remote_file.as_ref()
            }
        }
    }

    pub(crate) fn url(&self) -> Option<&str> {
        match self {
            Self::Image { url, .. } => url.as_deref(),
            Self::File { .. } => None,
        }
    }

    pub(crate) fn alt(&self) -> &str {
        match self {
            Self::Image { alt, .. } => alt,
            Self::File { file_name, .. } => file_name,
        }
    }

    pub(crate) fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    pub(crate) fn set_local_path(&mut self, path: PathBuf) {
        match self {
            Self::Image { local_path, .. } | Self::File { local_path, .. } => {
                *local_path = Some(path);
            }
        }
    }
}

/// Disk facts about the current gallery file, read when the item or its local copy changes
/// so the open modal never touches the disk while it repaints.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GalleryFileInfo {
    pub size_bytes: Option<u64>,
    pub text_preview: Option<String>,
}

impl GalleryFileInfo {
    pub(crate) fn read(path: &Path) -> Self {
        Self {
            size_bytes: std::fs::metadata(path)
                .ok()
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len()),
            text_preview: read_inline_text_preview(path),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ImageViewerState {
    pub items: Vec<GalleryItem>,
    pub current_index: usize,
    pub local_path: Option<PathBuf>,
    pub file_info: GalleryFileInfo,
    pub url: Option<String>,
    pub alt: String,
    pub zoom: ImageZoom,
    /// Pointer position and pan offset when the current drag-to-pan started.
    pub pan_drag: Option<((f32, f32), (f32, f32))>,
    /// The last press moved the image, so its release must not count as a backdrop click.
    pub panned: bool,
    /// Top-left corner of the open right-click menu, in window coordinates.
    pub context_menu_position: Option<Point<Pixels>>,
}

impl ImageViewerState {
    pub(crate) fn new(local_path: Option<PathBuf>, url: Option<String>, alt: String) -> Self {
        let key = url
            .clone()
            .or_else(|| local_path.as_ref().map(|p| p.display().to_string()))
            .unwrap_or_else(|| alt.clone());
        Self::from_gallery(
            vec![GalleryItem::Image {
                key,
                local_path,
                remote_file: None,
                url,
                alt,
            }],
            0,
        )
    }

    pub(crate) fn from_gallery(items: Vec<GalleryItem>, index: usize) -> Self {
        let current_index = if items.is_empty() {
            0
        } else {
            index.min(items.len() - 1)
        };
        let mut state = Self {
            items,
            current_index,
            local_path: None,
            file_info: GalleryFileInfo::default(),
            url: None,
            alt: String::new(),
            zoom: ImageZoom::default(),
            pan_drag: None,
            panned: false,
            context_menu_position: None,
        };
        state.sync_current_fields();
        state
    }

    pub(crate) fn sync_current_fields(&mut self) {
        if let Some(item) = self.items.get(self.current_index) {
            self.local_path = item.local_path().cloned();
            self.url = item.url().map(str::to_string);
            self.alt = item.alt().to_string();
            self.file_info = match (item.is_image(), self.local_path.as_deref()) {
                (false, Some(path)) => GalleryFileInfo::read(path),
                _ => GalleryFileInfo::default(),
            };
        } else {
            self.local_path = None;
            self.url = None;
            self.alt.clear();
            self.file_info = GalleryFileInfo::default();
        }
    }

    pub(crate) fn current_item(&self) -> Option<&GalleryItem> {
        self.items.get(self.current_index)
    }

    pub(crate) fn step(&mut self, delta: isize) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let next = (self.current_index as isize + delta)
            .clamp(0, self.items.len() as isize - 1) as usize;
        if next == self.current_index {
            return false;
        }
        self.current_index = next;
        self.zoom = ImageZoom::default();
        self.pan_drag = None;
        self.panned = false;
        self.sync_current_fields();
        true
    }

    pub(crate) fn counter_label(&self) -> Option<String> {
        (self.items.len() > 1)
            .then(|| format!("{} / {}", self.current_index + 1, self.items.len()))
    }

    pub(crate) fn update_item_local_path(&mut self, target_key: &str, path: PathBuf) {
        let upload_key = canonical_upload_key(target_key);
        for item in &mut self.items {
            if item.key() == target_key
                || upload_key.as_ref() == Some(&gallery_item_identity(item))
            {
                item.set_local_path(path.clone());
            }
        }
        self.sync_current_fields();
    }
}

pub(crate) const IMAGE_ZOOM_MIN: f32 = 1.0;
pub(crate) const IMAGE_ZOOM_MAX: f32 = 4.0;
pub(crate) const IMAGE_ZOOM_STEP: f32 = 0.25;
pub(crate) const IMAGE_ZOOM_TOGGLE: f32 = 2.0;
/// Zoom factor per wheel line; Windows sends three lines per notch by default.
pub(crate) const IMAGE_ZOOM_WHEEL_BASE: f32 = 1.06;
const IMAGE_ZOOM_EPSILON: f32 = 0.001;

/// The fit-to-window image size and the largest frame a zoomed image may fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImageViewBounds {
    pub fit: (f32, f32),
    pub max_frame: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageZoomCommand {
    In,
    Out,
    Fit,
    Toggle,
}

impl ImageZoomCommand {
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "+" | "=" => Some(Self::In),
            "-" => Some(Self::Out),
            "0" => Some(Self::Fit),
            _ => None,
        }
    }
}

/// Zoom scale (1.0 = fit) and pan offset of the image from the frame center, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImageZoom {
    pub scale: f32,
    pub pan: (f32, f32),
}

impl Default for ImageZoom {
    fn default() -> Self {
        Self {
            scale: IMAGE_ZOOM_MIN,
            pan: (0.0, 0.0),
        }
    }
}

impl ImageZoom {
    pub(crate) fn is_zoomed(&self) -> bool {
        self.scale > IMAGE_ZOOM_MIN
    }

    pub(crate) fn percent_label(&self) -> String {
        format!("{}%", (self.scale * 100.0).round() as i32)
    }

    pub(crate) fn image_size(&self, bounds: ImageViewBounds) -> (f32, f32) {
        (bounds.fit.0 * self.scale, bounds.fit.1 * self.scale)
    }

    /// The visible frame grows with the image until it fills the window's viewer area.
    pub(crate) fn frame_size(&self, bounds: ImageViewBounds) -> (f32, f32) {
        let (width, height) = self.image_size(bounds);
        (
            width.min(bounds.max_frame.0.max(bounds.fit.0)),
            height.min(bounds.max_frame.1.max(bounds.fit.1)),
        )
    }

    pub(crate) fn max_pan(&self, bounds: ImageViewBounds) -> (f32, f32) {
        let (image_w, image_h) = self.image_size(bounds);
        let (frame_w, frame_h) = self.frame_size(bounds);
        (
            ((image_w - frame_w) / 2.0).max(0.0),
            ((image_h - frame_h) / 2.0).max(0.0),
        )
    }

    /// Top-left corner of the image inside its frame.
    pub(crate) fn image_offset(&self, bounds: ImageViewBounds) -> (f32, f32) {
        let (image_w, image_h) = self.image_size(bounds);
        let (frame_w, frame_h) = self.frame_size(bounds);
        (
            (frame_w - image_w) / 2.0 + self.pan.0,
            (frame_h - image_h) / 2.0 + self.pan.1,
        )
    }

    /// Clamps to 100%..=400% and keeps the same image point centered; back at fit, pan resets.
    pub(crate) fn set_scale(&mut self, scale: f32, bounds: ImageViewBounds) {
        let next = scale.clamp(IMAGE_ZOOM_MIN, IMAGE_ZOOM_MAX);
        if next - IMAGE_ZOOM_MIN < IMAGE_ZOOM_EPSILON {
            *self = Self::default();
            return;
        }
        let ratio = next / self.scale;
        self.scale = next;
        self.pan = (self.pan.0 * ratio, self.pan.1 * ratio);
        self.clamp_pan(bounds);
    }

    pub(crate) fn pan_to(&mut self, pan: (f32, f32), bounds: ImageViewBounds) {
        if !self.is_zoomed() {
            return;
        }
        self.pan = pan;
        self.clamp_pan(bounds);
    }

    pub(crate) fn zoom_by_wheel(&mut self, lines: f32, bounds: ImageViewBounds) {
        self.set_scale(self.scale * IMAGE_ZOOM_WHEEL_BASE.powf(lines), bounds);
    }

    pub(crate) fn apply(&mut self, command: ImageZoomCommand, bounds: ImageViewBounds) {
        let steps = self.scale / IMAGE_ZOOM_STEP;
        match command {
            ImageZoomCommand::In => self.set_scale(
                ((steps + IMAGE_ZOOM_EPSILON).floor() + 1.0) * IMAGE_ZOOM_STEP,
                bounds,
            ),
            ImageZoomCommand::Out => self.set_scale(
                ((steps - IMAGE_ZOOM_EPSILON).ceil() - 1.0) * IMAGE_ZOOM_STEP,
                bounds,
            ),
            ImageZoomCommand::Fit => *self = Self::default(),
            ImageZoomCommand::Toggle if self.is_zoomed() => *self = Self::default(),
            ImageZoomCommand::Toggle => self.set_scale(IMAGE_ZOOM_TOGGLE, bounds),
        }
    }

    fn clamp_pan(&mut self, bounds: ImageViewBounds) {
        let (max_x, max_y) = self.max_pan(bounds);
        self.pan = (
            self.pan.0.clamp(-max_x, max_x),
            self.pan.1.clamp(-max_y, max_y),
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionDraft {
    pub content: InputContent,
    pub reply_quote: Option<ReplyQuote>,
    pub quoted_snippets: Vec<QuotedSnippet>,
    pub pending_attachments: Vec<StagedAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuotedSnippet {
    pub id: u64,
    pub preview: String,
    pub full_text: String,
}

pub(crate) const QUOTE_TOKEN_PREFIX: &str = "quote:";

impl Default for SessionDraft {
    fn default() -> Self {
        Self {
            content: InputContent::new(""),
            reply_quote: None,
            quoted_snippets: Vec::new(),
            pending_attachments: Vec::new(),
        }
    }
}

impl QuotedSnippet {
    pub(crate) fn token_id(&self) -> String {
        format!("{QUOTE_TOKEN_PREFIX}{}", self.id)
    }

    pub(crate) fn inline_label(&self) -> String {
        let collapsed = normalize_ws_collapse(&self.full_text);
        let clean: String = collapsed
            .chars()
            .filter(|ch| !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}'))
            .collect();
        let mut label: String = clean.chars().take(32).collect();
        if clean.chars().count() > 32 {
            label = label.trim_end().to_string();
            label.push('…');
        }
        format!("“{label}”")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SelectionQuotePopover {
    pub text: String,
    pub position: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ReactionEmoji {
    Like,
    Dislike,
    Heart,
}

impl ReactionEmoji {
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Like => "👍",
            Self::Dislike => "👎",
            Self::Heart => "❤️",
        }
    }

    pub(crate) fn bit(self) -> u8 {
        match self {
            Self::Like => 1 << 0,
            Self::Dislike => 1 << 1,
            Self::Heart => 1 << 2,
        }
    }

    pub(crate) fn all() -> [Self; 3] {
        [Self::Like, Self::Dislike, Self::Heart]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedReaction {
    pub emoji: ReactionEmoji,
    pub quote: String,
    pub reference: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedAttachment {
    pub path: PathBuf,
    pub is_image: bool,
    pub size_bytes: u64,
    pub inserted_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachmentCandidate {
    pub path: PathBuf,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AttachmentClassification {
    pub images: Vec<AttachmentCandidate>,
    pub files: Vec<AttachmentCandidate>,
    pub rejected_oversize: Vec<(PathBuf, String)>,
    pub rejected_too_many: usize,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImageInsertion {
    pub text: String,
    pub caret_byte: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    Added,
    Removed,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProseOption {
    pub label: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedQuotedMessage {
    pub preview: String,
    pub source: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageMenuAction {
    Reply,
    Copy,
    Quote,
    React(ReactionEmoji),
    EditWaiting,
    CancelWaiting,
    Rewind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageNavOutcome {
    Ignored,
    FocusMoved(Option<usize>),
    MenuOpened(usize),
    MenuSelectionMoved(usize),
    ExecuteAction {
        message_idx: usize,
        action: MessageMenuAction,
    },
    CancelWaiting(usize),
    DismissedQuote,
    ReturnedToComposer,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReloadScrollAnchor {
    pub anchor_msg_id: Option<String>,
    pub item_top_offset: Pixels,
    pub fallback_distance_from_bottom: Pixels,
}

#[derive(Debug)]
pub(crate) struct ChatViewState {
    pub pending_permissions: HashMap<String, Vec<PermissionPrompt>>,
    pub deny_note_inputs: HashMap<(String, String), gpui_kit::Entity<input::InputState>>,
    pub scroll_handle: ScrollHandle,
    pub viewport_size: gpui_kit::Size<Pixels>,
    pub scroll_content_height: Pixels,
    pub scroll: ChatScrollTracker,
    pub prepend_scroll_anchor: Option<(Pixels, Point<Pixels>)>,
    pub reload_scroll_anchor: Option<ReloadScrollAnchor>,
    pub live_activity_expanded: bool,
    pub busy_dots: Option<gpui_kit::Entity<BusyDotsView>>,
    pub busy_timer_key: Option<String>,
    pub last_composer_keystroke_at: Option<Instant>,
    pub sidebar_notify_timer: Option<gpui_kit::Task<()>>,
    pub markdown_cache: std::cell::RefCell<blocks::MarkdownCache>,
    pub messages_footer_height: Option<Pixels>,
    #[cfg(test)]
    pub(crate) messages_render_count: usize,
    #[cfg(test)]
    pub render_count: usize,
    #[cfg(test)]
    pub markdown_parse_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub awaiting_reply_sessions: HashMap<String, AwaitingReply>,
    pub turn_notices: HashMap<String, String>,
    /// Turns in the voice call transcript a session received, keyed by host and session id.
    /// Kept until the user's next message there, which carries the transcript to the agent.
    pub voice_transcript_receipts: HashMap<(String, String), usize>,
    pub image_fetch_state: HashMap<String, ImageFetchState>,
    pub file_fetch_state: HashMap<String, ImageFetchState>,
    /// Fingerprint of `history.messages` at the last attachment sync; `None` forces a resync.
    pub attachment_history_sig: Option<u64>,
    /// Local copy behind each image URL or explicit image path, so frames skip the disk.
    pub cached_image_paths: std::cell::RefCell<HashMap<String, Option<PathBuf>>>,
    /// Local copy and size behind each uploaded file path, so frames skip the disk.
    pub cached_uploaded_files: std::cell::RefCell<HashMap<String, Option<CachedUploadedFile>>>,
    pub image_viewer: Option<ImageViewerState>,
    pub session_drafts: HashMap<String, SessionDraft>,
    pub pending_draft_content: Option<InputContent>,
    /// A rewound message's text, put back in the composer and focused on the next render.
    pub pending_composer_restore: Option<String>,
    pub failed_sends: HashMap<String, FailedSend>,
    pub expanded_tools: HashSet<String>,
    pub show_all_tools: HashSet<String>,
    pub tool_cluster_overrides: HashMap<(String, String), bool>,
    /// Automated incoming messages the user opened, keyed by chat and message.
    pub expanded_incoming_messages: HashSet<String>,
    /// Replies the user opened or pressed on, by message id. They stay open until collapsed.
    pub expanded_folded_updates: HashSet<String>,
    /// Old background replies that may fold, by message id, as of the last frame.
    pub foldable_updates: HashSet<String>,
    pub expanded_diffs: HashSet<String>,
    /// Mermaid blocks switched to their source, keyed by chat, view and source hash.
    pub mermaid_source_blocks: HashSet<String>,
    pub todo_drawer_open: HashMap<String, bool>,
    pub session_todos: HashMap<String, Vec<TodoItem>>,
    pub question_multi_selected: HashMap<(String, usize), u32>,
    pub answered_questions: HashMap<String, HashSet<usize>>,
    pub answered_prompts: HashSet<String>,
    pub reply_quote: Option<ReplyQuote>,
    pub quoted_snippets: Vec<QuotedSnippet>,
    pub next_quote_id: u64,
    pub selection_quote_popover: Option<SelectionQuotePopover>,
    pub interaction_session_key: Option<String>,
    pub interaction_window: Option<gpui_kit::AnyWindowHandle>,
    /// A left press began inside the chat scroll area and is still held.
    pub drag_armed: bool,
    pub drag_selecting: bool,
    pub drag_pointer: Option<Point<Pixels>>,
    pub drag_scroll_task: Option<gpui_kit::Task<()>>,
    pub drag_scroll_reproject: bool,
    pub drag_projecting: bool,
    pub drag_generation: u64,
    pub composer_height: f32,
    pub header_height: f32,
    pub panel_bounds: gpui_kit::Bounds<Pixels>,
    pub context_menu_selected_text: Option<String>,
    pub context_menu_download: Option<(PathBuf, String)>,
    pub message_context_position: Option<Point<Pixels>>,
    pub reaction_picker_open: bool,
    pub focused_message_idx: Option<usize>,
    /// Selected row of the queued messages tray. Never set together with `focused_message_idx`.
    pub focused_queued_idx: Option<usize>,
    /// Id of the selected row, so the selection follows its message when the queue shifts.
    pub focused_queued_id: Option<String>,
    pub queue_scroll_handle: ScrollHandle,
    pub message_action_menu_open: bool,
    pub message_action_index: usize,
    pub local_reactions: HashMap<String, Vec<ReactionEmoji>>,
    pub local_reaction_removals: HashMap<String, Vec<ReactionEmoji>>,
    pub pointer_down_origin: Option<(String, f32, f32, Instant)>,
    pub last_click_record: Option<(String, f32, f32, Instant)>,
    pub pending_attachments: Vec<StagedAttachment>,
    /// Secrets held back from the composer. In memory only, and gone when the chat changes.
    pub pending_secrets: Vec<PendingSecret>,
    pub secret_stage: Option<SecretStage>,
    pub next_secret_id: u64,
    pub find_open: bool,
    pub find_query: String,
    pub find_matches: Vec<usize>,
    pub find_current: usize,
    pub newest_chord: NewestChord,
    pub chord_epoch: Instant,
    pub font_size_pt: u16,
    pub slash_sync_pending: bool,
    pub composer_menu_open: bool,
    pub harness_choices: HashMap<String, Vec<multibot_proto::HarnessChoice>>,
    pub harness_models: HashMap<String, Vec<multibot_proto::ModelChoice>>,
    pub pending_harness_switch: Option<String>,
    pub pending_fork: Option<crate::chat_fork::PendingFork>,
    pub composer_options: HashMap<String, SessionOptions>,
    pub draft_session: Option<DraftSession>,
    pub draft_upload_task: Option<gpui_kit::Task<()>>,
    pub last_draft_agent: Option<AgentKind>,
    pub draft_options: SessionOptions,
    pub pending_spawn_options: Option<SessionOptions>,
    pub queued_prompts: HashMap<String, Vec<QueuedTrayRow>>,
    pub forcing_prompts: HashMap<String, HashMap<String, String>>,
    pub pruned_queued_ids: HashSet<(String, String)>,
    pub matched_queued_message_ids: HashSet<(String, String)>,
    /// Hosts whose daemon sends `PromptQueueSnapshot`.
    pub queue_snapshot_hosts: HashSet<String>,
    pub focus_handle: Option<FocusHandle>,
}

impl Default for ChatViewState {
    fn default() -> Self {
        Self {
            pending_permissions: HashMap::new(),
            deny_note_inputs: HashMap::new(),
            scroll_handle: ScrollHandle::default(),
            viewport_size: gpui_kit::Size::default(),
            scroll_content_height: px(0.0),
            scroll: ChatScrollTracker::default(),
            prepend_scroll_anchor: None,
            reload_scroll_anchor: None,
            live_activity_expanded: false,
            busy_dots: None,
            busy_timer_key: None,
            last_composer_keystroke_at: None,
            sidebar_notify_timer: None,
            markdown_cache: Default::default(),
            messages_footer_height: None,
            #[cfg(test)]
            messages_render_count: 0,
            #[cfg(test)]
            render_count: 0,
            #[cfg(test)]
            markdown_parse_count: Default::default(),
            awaiting_reply_sessions: HashMap::new(),
            turn_notices: HashMap::new(),
            voice_transcript_receipts: HashMap::new(),
            image_fetch_state: HashMap::new(),
            file_fetch_state: HashMap::new(),
            attachment_history_sig: None,
            cached_image_paths: Default::default(),
            cached_uploaded_files: Default::default(),
            image_viewer: None,
            session_drafts: HashMap::new(),
            pending_draft_content: None,
            pending_composer_restore: None,
            failed_sends: HashMap::new(),
            expanded_tools: HashSet::new(),
            show_all_tools: HashSet::new(),
            tool_cluster_overrides: HashMap::new(),
            expanded_incoming_messages: HashSet::new(),
            expanded_folded_updates: HashSet::new(),
            foldable_updates: HashSet::new(),
            expanded_diffs: HashSet::new(),
            mermaid_source_blocks: HashSet::new(),
            todo_drawer_open: HashMap::new(),
            session_todos: HashMap::new(),
            question_multi_selected: HashMap::new(),
            answered_questions: HashMap::new(),
            answered_prompts: HashSet::new(),
            reply_quote: None,
            quoted_snippets: Vec::new(),
            next_quote_id: 1,
            selection_quote_popover: None,
            interaction_session_key: None,
            interaction_window: None,
            drag_armed: false,
            drag_selecting: false,
            drag_pointer: None,
            drag_scroll_task: None,
            drag_scroll_reproject: false,
            drag_projecting: false,
            drag_generation: 0,
            composer_height: 120.0,
            header_height: 72.0,
            panel_bounds: gpui_kit::Bounds::default(),
            context_menu_selected_text: None,
            context_menu_download: None,
            message_context_position: None,
            reaction_picker_open: false,
            focused_message_idx: None,
            focused_queued_idx: None,
            focused_queued_id: None,
            queue_scroll_handle: ScrollHandle::default(),
            message_action_menu_open: false,
            message_action_index: 0,
            local_reactions: HashMap::new(),
            local_reaction_removals: HashMap::new(),
            pointer_down_origin: None,
            last_click_record: None,
            pending_attachments: Vec::new(),
            pending_secrets: Vec::new(),
            secret_stage: None,
            next_secret_id: 0,
            find_open: false,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_current: 0,
            newest_chord: NewestChord::default(),
            chord_epoch: Instant::now(),
            font_size_pt: DEFAULT_CHAT_FONT_SIZE_PT,
            slash_sync_pending: false,
            composer_menu_open: false,
            harness_choices: HashMap::new(),
            harness_models: HashMap::new(),
            pending_harness_switch: None,
            pending_fork: None,
            composer_options: HashMap::new(),
            draft_session: None,
            draft_upload_task: None,
            last_draft_agent: None,
            draft_options: SessionOptions::default(),
            pending_spawn_options: None,
            queued_prompts: HashMap::new(),
            forcing_prompts: HashMap::new(),
            pruned_queued_ids: HashSet::new(),
            matched_queued_message_ids: HashSet::new(),
            queue_snapshot_hosts: HashSet::new(),
            focus_handle: None,
        }
    }
}

impl ChatViewState {
    /// Forgets every resolved attachment path, for a chat switch.
    pub(crate) fn reset_attachment_memo(&mut self) {
        self.attachment_history_sig = None;
        self.cached_image_paths.get_mut().clear();
        self.cached_uploaded_files.get_mut().clear();
    }

    /// Returns whether a press was being tracked.
    pub(crate) fn stop_drag_selection(&mut self) -> bool {
        let was_armed = std::mem::take(&mut self.drag_armed);
        self.drag_selecting = false;
        self.drag_pointer = None;
        self.drag_scroll_task = None;
        self.drag_scroll_reproject = false;
        self.drag_generation = self.drag_generation.wrapping_add(1);
        was_armed
    }

    pub(super) fn drag_selection_viewport(&self) -> Option<gpui_kit::Bounds<Pixels>> {
        let bounds = self.scroll_handle.bounds().intersect(&self.panel_bounds);
        // Keep native selection away from its physical-edge auto-scroll zones.
        let top = bounds.top() + px(self.header_height.max(18.0));
        let bottom = bounds.bottom() - px(self.composer_height.max(18.0));
        (bottom > top && bounds.size.width > px(2.0)).then(|| {
            gpui_kit::Bounds::from_corners(
                Point {
                    x: bounds.left() + px(1.0),
                    y: top,
                },
                Point {
                    x: bounds.right() - px(1.0),
                    y: bottom,
                },
            )
        })
    }

    pub(crate) fn zoom_font(&mut self, delta: i16) -> u16 {
        let next = (self.font_size_pt as i16)
            .saturating_add(delta)
            .clamp(MIN_CHAT_FONT_SIZE_PT as i16, MAX_CHAT_FONT_SIZE_PT as i16)
            as u16;
        self.font_size_pt = next;
        next
    }

    pub(crate) fn reset_font(&mut self) -> u16 {
        self.font_size_pt = DEFAULT_CHAT_FONT_SIZE_PT;
        self.font_size_pt
    }

    pub(crate) fn clear_queued_focus(&mut self) {
        self.focused_queued_idx = None;
        self.focused_queued_id = None;
    }

    /// Whether arrow-key navigation has a message or a queued row selected.
    pub(crate) fn has_nav_focus(&self) -> bool {
        self.focused_message_idx.is_some() || self.focused_queued_idx.is_some()
    }

    pub(crate) fn clear_nav_focus(&mut self) {
        self.focused_message_idx = None;
        self.clear_queued_focus();
    }

    pub(crate) fn open_find(&mut self, messages: &[ChatMessage], show_tools: bool) {
        self.clear_queued_focus();
        self.find_open = true;
        self.recompute_find_matches(messages, show_tools);
    }

    pub(crate) fn reset_chat_interactions(&mut self, session_key: String) {
        if self.interaction_session_key.as_ref() == Some(&session_key) {
            return;
        }
        self.interaction_session_key = Some(session_key);
        self.expanded_folded_updates.clear();
        self.selection_quote_popover = None;
        self.stop_drag_selection();
        self.close_message_menu();
        self.clear_queued_focus();
    }

    pub(crate) fn close_message_menu(&mut self) {
        self.context_menu_selected_text = None;
        self.context_menu_download = None;
        self.message_action_menu_open = false;
        self.message_action_index = 0;
        self.message_context_position = None;
        self.reaction_picker_open = false;
    }

    /// Closes the menu after a mouse click and drops the message highlight with it, so the
    /// composer gets the keyboard back. Escape keeps the highlight for arrow-key navigation.
    pub(super) fn leave_message_menu(&mut self) {
        self.close_message_menu();
        self.focused_message_idx = None;
    }

    pub(crate) fn active_menu_actions(
        &self,
        is_tool_only: bool,
        is_waiting: bool,
        can_rewind: bool,
    ) -> Vec<MessageMenuAction> {
        if self.reaction_picker_open {
            ReactionEmoji::all()
                .into_iter()
                .map(MessageMenuAction::React)
                .collect()
        } else {
            Self::menu_actions_for_message(is_tool_only, is_waiting, can_rewind)
        }
    }

    pub(crate) fn close_find(&mut self) {
        self.find_open = false;
        self.find_query.clear();
        self.find_matches.clear();
        self.find_current = 0;
    }

    pub(crate) fn update_find_query(
        &mut self,
        query: impl Into<String>,
        messages: &[ChatMessage],
        show_tools: bool,
    ) {
        self.find_query = query.into();
        self.recompute_find_matches(messages, show_tools);
    }

    /// Recomputes find matches over projected visible messages (excluding hidden
    /// reaction messages and hidden lone assistant acks) storing visible list indices.
    fn recompute_find_matches(&mut self, messages: &[ChatMessage], show_tools: bool) {
        self.find_matches.clear();
        self.find_current = 0;
        let q = self.find_query.trim().to_lowercase();
        if q.is_empty() {
            return;
        }
        let visible = project_visible_messages_with_overrides(
            messages,
            &self.local_reactions,
            &self.local_reaction_removals,
            show_tools,
        );
        for (vis_idx, vis) in visible.iter().enumerate() {
            if message_matches_find(vis.message, &q) {
                self.find_matches.push(vis_idx);
            }
        }
    }

    /// Reconciles optimistic local reaction overrides once daemon echoes arrive.
    pub(crate) fn reconcile_local_reactions(&mut self, messages: &[ChatMessage]) {
        let server_masks = compute_server_reaction_masks(messages);
        self.local_reactions.retain(|msg_id, emojis| {
            let mask = server_masks.get(msg_id).copied().unwrap_or(0);
            emojis.retain(|e| (mask & e.bit()) == 0);
            !emojis.is_empty()
        });
        self.local_reaction_removals.retain(|msg_id, emojis| {
            let mask = server_masks.get(msg_id).copied().unwrap_or(0);
            emojis.retain(|e| (mask & e.bit()) != 0);
            !emojis.is_empty()
        });
    }

    pub(crate) fn find_next(&mut self) -> Option<usize> {
        if self.find_matches.is_empty() {
            return None;
        }
        self.find_current = (self.find_current + 1) % self.find_matches.len();
        self.find_matches.get(self.find_current).copied()
    }

    pub(crate) fn find_prev(&mut self) -> Option<usize> {
        if self.find_matches.is_empty() {
            return None;
        }
        let len = self.find_matches.len();
        self.find_current = (self.find_current + len - 1) % len;
        self.find_matches.get(self.find_current).copied()
    }

    pub(crate) fn active_find_message_index(&self) -> Option<usize> {
        self.find_matches.get(self.find_current).copied()
    }

    #[cfg(test)]
    pub(crate) fn menu_actions_for(
        is_tool_only: bool,
        is_waiting: bool,
    ) -> Vec<MessageMenuAction> {
        Self::menu_actions_for_message(is_tool_only, is_waiting, false)
    }

    /// The right-click actions in menu order. `can_rewind` marks a sent message of a chat
    /// whose harness can roll back to before it.
    pub(crate) fn menu_actions_for_message(
        _is_tool_only: bool,
        is_waiting: bool,
        can_rewind: bool,
    ) -> Vec<MessageMenuAction> {
        let mut actions = vec![
            MessageMenuAction::Copy,
            MessageMenuAction::Reply,
            MessageMenuAction::Quote,
        ];
        actions.push(MessageMenuAction::React(ReactionEmoji::Like));
        actions.push(MessageMenuAction::React(ReactionEmoji::Dislike));
        actions.push(MessageMenuAction::React(ReactionEmoji::Heart));
        if is_waiting {
            actions.push(MessageMenuAction::EditWaiting);
            actions.push(MessageMenuAction::CancelWaiting);
        } else if can_rewind {
            actions.push(MessageMenuAction::Rewind);
        }
        actions
    }

    /// `handle_message_nav_key` for a message without `Rewind here`.
    #[cfg(test)]
    pub(crate) fn handle_empty_composer_nav_key(
        &mut self,
        key: &str,
        composer_empty: bool,
        visible_count: usize,
        is_tool_only: bool,
        is_waiting: bool,
    ) -> MessageNavOutcome {
        self.handle_message_nav_key(
            key,
            composer_empty,
            visible_count,
            is_tool_only,
            is_waiting,
            false,
        )
    }

    /// Pure state machine for empty-composer keyboard message navigation (`Up`/`Down`/`Enter`/`Delete`/`Esc`).
    /// `can_rewind` adds `Rewind here` to the focused message's menu.
    pub(crate) fn handle_message_nav_key(
        &mut self,
        key: &str,
        composer_empty: bool,
        visible_count: usize,
        is_tool_only: bool,
        is_waiting: bool,
        can_rewind: bool,
    ) -> MessageNavOutcome {
        let key_l = key.to_ascii_lowercase();
        match key_l.as_str() {
            "escape" => {
                if self.message_action_menu_open {
                    self.close_message_menu();
                    return MessageNavOutcome::FocusMoved(self.focused_message_idx);
                }
                if self.focused_message_idx.is_some() {
                    self.focused_message_idx = None;
                    return MessageNavOutcome::ReturnedToComposer;
                }
                if self.reply_quote.is_some() {
                    self.reply_quote = None;
                    return MessageNavOutcome::DismissedQuote;
                }
                MessageNavOutcome::Ignored
            }
            "up" => {
                if self.message_action_menu_open {
                    let actions = self.active_menu_actions(is_tool_only, is_waiting, can_rewind);
                    if actions.is_empty() {
                        return MessageNavOutcome::Ignored;
                    }
                    let len = actions.len();
                    self.message_action_index = (self.message_action_index + len - 1) % len;
                    return MessageNavOutcome::MenuSelectionMoved(self.message_action_index);
                }
                if visible_count == 0 {
                    return MessageNavOutcome::Ignored;
                }
                match self.focused_message_idx {
                    None => {
                        if !composer_empty {
                            return MessageNavOutcome::Ignored;
                        }
                        self.focused_message_idx = Some(visible_count - 1);
                        MessageNavOutcome::FocusMoved(self.focused_message_idx)
                    }
                    Some(idx) => {
                        let next = idx.saturating_sub(1);
                        self.focused_message_idx = Some(next);
                        MessageNavOutcome::FocusMoved(self.focused_message_idx)
                    }
                }
            }
            "down" => {
                if self.message_action_menu_open {
                    let actions = self.active_menu_actions(is_tool_only, is_waiting, can_rewind);
                    if actions.is_empty() {
                        return MessageNavOutcome::Ignored;
                    }
                    self.message_action_index = (self.message_action_index + 1) % actions.len();
                    return MessageNavOutcome::MenuSelectionMoved(self.message_action_index);
                }
                let Some(idx) = self.focused_message_idx else {
                    return MessageNavOutcome::Ignored;
                };
                if idx + 1 >= visible_count {
                    self.focused_message_idx = None;
                    MessageNavOutcome::ReturnedToComposer
                } else {
                    self.focused_message_idx = Some(idx + 1);
                    MessageNavOutcome::FocusMoved(self.focused_message_idx)
                }
            }
            "enter" => {
                let Some(idx) = self.focused_message_idx else {
                    return MessageNavOutcome::Ignored;
                };
                if !self.message_action_menu_open {
                    return MessageNavOutcome::ExecuteAction {
                        message_idx: idx,
                        action: MessageMenuAction::Reply,
                    };
                }
                let actions = self.active_menu_actions(is_tool_only, is_waiting, can_rewind);
                let action = actions
                    .get(self.message_action_index)
                    .copied()
                    .unwrap_or(MessageMenuAction::Copy);
                self.close_message_menu();
                MessageNavOutcome::ExecuteAction {
                    message_idx: idx,
                    action,
                }
            }
            "r" if key == "r"
                && self.focused_message_idx.is_some()
                && !self.message_action_menu_open =>
            {
                self.message_action_menu_open = true;
                self.reaction_picker_open = true;
                self.message_action_index = 0;
                self.message_context_position = None;
                MessageNavOutcome::MenuOpened(self.focused_message_idx.unwrap())
            }
            "left" | "right" if self.message_action_menu_open && self.reaction_picker_open => {
                let len = ReactionEmoji::all().len();
                let delta = if key_l == "left" { len - 1 } else { 1 };
                self.message_action_index = (self.message_action_index + delta) % len;
                MessageNavOutcome::MenuSelectionMoved(self.message_action_index)
            }
            "1" | "2" | "3" if self.message_action_menu_open && self.reaction_picker_open => {
                let index = key_l.as_bytes()[0] as usize - b'1' as usize;
                let message_idx = self.focused_message_idx.unwrap();
                let action = MessageMenuAction::React(ReactionEmoji::all()[index]);
                self.close_message_menu();
                MessageNavOutcome::ExecuteAction {
                    message_idx,
                    action,
                }
            }
            "delete" => {
                let Some(idx) = self.focused_message_idx else {
                    return MessageNavOutcome::Ignored;
                };
                if is_waiting {
                    self.close_message_menu();
                    MessageNavOutcome::CancelWaiting(idx)
                } else {
                    MessageNavOutcome::Ignored
                }
            }
            _ => {
                if self.focused_message_idx.is_some()
                    && (key.chars().count() == 1 || key == "space")
                {
                    self.focused_message_idx = None;
                    self.close_message_menu();
                    return MessageNavOutcome::ReturnedToComposer;
                }
                MessageNavOutcome::Ignored
            }
        }
    }
}
