use super::*;
use multibot_core::daemon_deploy::is_safe_upload_segment;
use multibot_core::settings::SshHostConfig;
use std::collections::hash_map::Entry;

pub(crate) const MAX_GALLERY_DOWNLOAD_BYTES: u64 = 25 * 1024 * 1024;
pub(crate) const MAX_INLINE_TEXT_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_INLINE_TEXT_PREVIEW_LINES: usize = 400;
const MAX_INLINE_TEXT_PREVIEW_DISPLAY_BYTES: usize = 48 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadedRemoteFile {
    pub raw_path: String,
    pub session_dir: String,
    pub file_name: String,
    pub is_image: bool,
}

fn is_safe_user_segment(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('.')
        && !user.contains("..")
        && !user.contains(['/', '\\'])
        && !user.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn parse_uploaded_remote_file(raw_path: &str) -> Option<UploadedRemoteFile> {
    let rest = if let Some(rest) = raw_path.strip_prefix("~/.multibot/uploads/") {
        rest
    } else if let Some(rest) = raw_path.strip_prefix("/root/.multibot/uploads/") {
        rest
    } else {
        let after_prefix = raw_path
            .strip_prefix("/home/")
            .or_else(|| raw_path.strip_prefix("/Users/"))?;
        let (user, rest) = after_prefix.split_once("/.multibot/uploads/")?;
        if !is_safe_user_segment(user) {
            return None;
        }
        rest
    };

    let (session_dir, file_name) = rest.split_once('/')?;
    if !is_safe_upload_segment(session_dir) || !is_safe_upload_segment(file_name) {
        return None;
    }

    Some(UploadedRemoteFile {
        raw_path: raw_path.to_string(),
        session_dir: session_dir.to_string(),
        file_name: file_name.to_string(),
        is_image: is_supported_image_ext(file_name),
    })
}

/// One upload has one key however its path spells the home folder (`~` or `/home/<user>`).
pub(crate) fn canonical_upload_key_for(file: &UploadedRemoteFile) -> String {
    format!("{}/{}", file.session_dir, file.file_name)
}

pub(crate) fn canonical_upload_key(raw_path: &str) -> Option<String> {
    parse_uploaded_remote_file(raw_path).map(|file| canonical_upload_key_for(&file))
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Whether an image block repeats an upload that the message already shows as a card.
pub(crate) fn is_image_block_covered_by_uploaded_files(
    url: Option<&str>,
    local_path: Option<&str>,
    uploaded_files: &[UploadedRemoteFile],
) -> bool {
    if url.is_some_and(is_web_url) {
        return false;
    }
    let Some(path) = local_path.filter(|path| !path.trim().is_empty()) else {
        return false;
    };
    let key = canonical_upload_key(path);
    uploaded_files.iter().any(|file| {
        file.raw_path == path || key.as_ref() == Some(&canonical_upload_key_for(file))
    })
}

/// The key that makes two gallery items the same attachment.
pub(crate) fn gallery_item_identity(item: &GalleryItem) -> String {
    if let Some(file) = item.remote_file() {
        return canonical_upload_key_for(file);
    }
    if let GalleryItem::Image {
        key,
        local_path,
        url,
        ..
    } = item
        && !url.as_deref().is_some_and(is_web_url)
        && let Some(upload_key) = canonical_upload_key(key).or_else(|| {
            local_path
                .as_deref()
                .and_then(Path::to_str)
                .and_then(canonical_upload_key)
        })
    {
        return upload_key;
    }
    item.key().to_string()
}

/// Adds an item once per attachment. A real upload replaces a bare image block for the same
/// file, and a known local copy is never lost.
fn push_gallery_item(
    items: &mut Vec<GalleryItem>,
    index_by_identity: &mut HashMap<String, usize>,
    item: GalleryItem,
) {
    match index_by_identity.entry(gallery_item_identity(&item)) {
        Entry::Vacant(slot) => {
            slot.insert(items.len());
            items.push(item);
        }
        Entry::Occupied(slot) => {
            let existing = &mut items[*slot.get()];
            let local_path = existing.local_path().or(item.local_path()).cloned();
            if existing.remote_file().is_none() && item.remote_file().is_some() {
                *existing = item;
            }
            if let Some(path) = local_path {
                existing.set_local_path(path);
            }
        }
    }
}

/// Every upload path in the text, repeats and different spellings included.
fn uploaded_file_mentions(text: &str) -> Vec<UploadedRemoteFile> {
    // Every accepted upload prefix contains this, so most messages skip tokenizing.
    if !text.contains(".multibot/uploads/") {
        return Vec::new();
    }
    text.split_whitespace()
        .filter_map(|token| {
            let candidate = token
                .trim_matches(['<', '>', '(', ')', '[', ']', '"', '\''])
                .trim_end_matches([',', ';', ':']);
            parse_uploaded_remote_file(candidate)
        })
        .collect()
}

/// Keeps the first spelling of each upload.
fn dedupe_uploaded_files(mut files: Vec<UploadedRemoteFile>) -> Vec<UploadedRemoteFile> {
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(canonical_upload_key_for(file)));
    files
}

pub(crate) fn extract_uploaded_file_paths(text: &str) -> Vec<UploadedRemoteFile> {
    dedupe_uploaded_files(uploaded_file_mentions(text))
}

fn message_texts(message: &ChatMessage) -> Vec<&str> {
    if message.blocks.is_empty() {
        vec![&message.text]
    } else {
        message
            .blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The uploads a message shows as cards, one per file.
pub(crate) fn message_uploaded_files(message: &ChatMessage) -> Vec<UploadedRemoteFile> {
    dedupe_uploaded_files(
        message_texts(message)
            .into_iter()
            .flat_map(extract_uploaded_file_paths)
            .collect(),
    )
}

/// Every spelling of every upload path in the message, so the bubble text can drop them all.
pub(crate) fn message_uploaded_file_raw_paths(message: &ChatMessage) -> Vec<String> {
    message_texts(message)
        .into_iter()
        .flat_map(uploaded_file_mentions)
        .map(|file| file.raw_path)
        .collect()
}

fn matching_closing_wrapper(open: char) -> Option<char> {
    match open {
        '<' => Some('>'),
        '(' => Some(')'),
        '[' => Some(']'),
        '"' => Some('"'),
        '\'' => Some('\''),
        _ => None,
    }
}

fn is_outer_delimiter(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'')
}

fn find_removable_token_span(line: &str, token: &str) -> Option<(usize, usize)> {
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(token) {
        let pos = search_from + rel;
        let end = pos + token.len();
        let prev_char = line[..pos].chars().next_back();
        let next_char = line[end..].chars().next();

        // Check if wrapped in a matching delimiter pair (`<tok>`, `(tok)`, `[tok]`, `"tok"`, `'tok'`)
        // where the outer delimiters themselves sit at whitespace or line boundaries.
        if let (Some(open), Some(close)) = (prev_char, next_char)
            && matching_closing_wrapper(open) == Some(close)
        {
            let open_pos = pos - open.len_utf8();
            let close_end = end + close.len_utf8();
            let outer_left_ok = open_pos == 0
                || line[..open_pos]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            let outer_right_ok = close_end == line.len()
                || line[close_end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ';' | ':'));
            if outer_left_ok && outer_right_ok {
                return Some((open_pos, close_end));
            }
        }

        let left_ok = prev_char.is_none_or(is_outer_delimiter);
        let right_ok =
            next_char.is_none_or(|c| is_outer_delimiter(c) || matches!(c, ',' | ';' | ':'));
        // Do not strip the URL out of a Markdown `[label](url)` link.
        let inside_markdown_link = prev_char == Some('(')
            && pos >= 2
            && line[..pos - 1].ends_with(']');
        if left_ok && right_ok && !inside_markdown_link {
            return Some((pos, end));
        }

        let step = line[pos..].chars().next().map_or(1, char::len_utf8);
        search_from = pos + step;
    }
    None
}

fn collapse_spaces_on_edited_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut prev_space = false;
    for ch in line.trim().chars() {
        if ch == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

pub(crate) fn strip_rendered_attachment_tokens(text: &str, tokens: &[String]) -> String {
    let mut ordered: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|t| !t.is_empty())
        .collect();
    if ordered.is_empty() {
        return text.to_string();
    }
    ordered.sort_by_key(|t| std::cmp::Reverse(t.len()));
    ordered.dedup();

    let mut any_removed = false;
    let mut kept_lines: Vec<String> = Vec::new();

    for raw_line in text.lines() {
        let mut line = raw_line.to_string();
        let mut removed_on_line = false;
        for token in &ordered {
            while let Some((start, end)) = find_removable_token_span(&line, token) {
                line.replace_range(start..end, "");
                removed_on_line = true;
                any_removed = true;
            }
        }
        if removed_on_line {
            let collapsed = collapse_spaces_on_edited_line(&line);
            if !collapsed.is_empty() {
                kept_lines.push(collapsed);
            }
        } else {
            kept_lines.push(line);
        }
    }

    if !any_removed {
        return text.to_string();
    }

    let first = kept_lines.iter().position(|line| !line.trim().is_empty());
    let last = kept_lines.iter().rposition(|line| !line.trim().is_empty());
    match (first, last) {
        (Some(start), Some(end)) => kept_lines[start..=end].join("\n"),
        _ => String::new(),
    }
}

fn sanitized_file_extension(file_name: &str) -> String {
    let base = extract_basename(file_name);
    if let Some((_, ext)) = base.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() <= 10
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return ext.to_ascii_lowercase();
    }
    "bin".to_string()
}

pub(crate) fn uploaded_file_cache_path_in(
    cache_dir: &Path,
    key: &str,
    file_name: &str,
) -> PathBuf {
    let hash = sha256_hex(key.as_bytes());
    let ext = sanitized_file_extension(file_name);
    cache_dir.join(format!("{hash}.{ext}"))
}

pub(crate) fn uploaded_file_cache_path(key: &str, file_name: &str) -> PathBuf {
    uploaded_file_cache_path_in(&MultibotSettings::file_cache_dir(), key, file_name)
}

/// A local copy of an uploaded attachment and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CachedUploadedFile {
    pub local_path: PathBuf,
    pub size_bytes: u64,
}

/// Finds the downloaded copy of an upload, or the upload itself when it lives on this machine.
pub(crate) fn resolve_uploaded_local_file(
    raw_path: &str,
    file_name: &str,
) -> Option<CachedUploadedFile> {
    [uploaded_file_cache_path(raw_path, file_name), PathBuf::from(raw_path)]
        .into_iter()
        .find_map(|local_path| {
            let meta = std::fs::metadata(&local_path).ok()?;
            meta.is_file().then_some(CachedUploadedFile {
                local_path,
                size_bytes: meta.len(),
            })
        })
}

pub(crate) fn file_extension_badge(file_name: &str) -> String {
    let base = extract_basename(file_name);
    base.rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 4 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| "FILE".to_string())
}

pub(crate) fn format_file_size(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

fn is_inline_text_preview_extension(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "md"
            | "markdown"
            | "json"
            | "csv"
            | "tsv"
            | "xml"
            | "yaml"
            | "yml"
            | "toml"
            | "log"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "py"
            | "sh"
            | "bash"
            | "css"
            | "html"
            | "sql"
            | "ini"
            | "cfg"
            | "env"
            | "diff"
            | "patch"
            | "go"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "rb"
            | "php"
            | "swift"
            | "kt"
    )
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn read_inline_text_preview(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_INLINE_TEXT_PREVIEW_BYTES as u64 {
        return None;
    }

    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    let extensionless = extension.is_none();
    if let Some(ref ext) = extension
        && !is_inline_text_preview_extension(ext)
    {
        return None;
    }

    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > MAX_INLINE_TEXT_PREVIEW_BYTES || bytes.contains(&0) {
        return None;
    }
    if extensionless
        && bytes
            .iter()
            .any(|&b| (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')) || b == 0x7f)
    {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;

    let mut out = String::new();
    let mut truncated = false;
    for (idx, line) in text.lines().enumerate() {
        if idx >= MAX_INLINE_TEXT_PREVIEW_LINES {
            truncated = true;
            break;
        }
        let sep_len = usize::from(idx > 0);
        if out.len() + sep_len + line.len() > MAX_INLINE_TEXT_PREVIEW_DISPLAY_BYTES {
            let remaining = MAX_INLINE_TEXT_PREVIEW_DISPLAY_BYTES
                .saturating_sub(out.len() + sep_len);
            if idx > 0 && remaining > 0 {
                out.push('\n');
            }
            if remaining > 0 {
                out.push_str(truncate_utf8_prefix(line, remaining));
            }
            truncated = true;
            break;
        }
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }

    if truncated {
        out.push_str("\n… (truncated — click Open file to view all)");
    }
    Some(out)
}

pub(crate) fn seed_uploaded_file_cache(
    remote_path: &str,
    local_source: &Path,
) -> anyhow::Result<PathBuf> {
    use std::io::Read as _;
    let meta = std::fs::metadata(local_source)?;
    anyhow::ensure!(
        meta.is_file(),
        "local source is not a regular file: {}",
        local_source.display()
    );
    anyhow::ensure!(
        meta.len() <= MAX_GALLERY_DOWNLOAD_BYTES,
        "local source exceeds gallery cache size limit"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(local_source)?
        .take(MAX_GALLERY_DOWNLOAD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_GALLERY_DOWNLOAD_BYTES,
        "local source exceeds gallery cache size limit"
    );
    let file_name = extract_basename(remote_path);
    let cache_path = uploaded_file_cache_path(remote_path, file_name);
    write_image_cache_atomically(&cache_path, &bytes)?;
    Ok(cache_path)
}

impl MultibotView {
    fn active_remote_ssh_host(&self, cx: &Context<Self>) -> Option<SshHostConfig> {
        let session_host = self.active_session_host().to_string();
        cx.try_global::<SharedAppStore>().and_then(|store| {
            let target = store
                .host_connections
                .get(&session_host)
                .map(|h| &h.target)
                .or({
                    if store.host_connections.is_empty() {
                        store.connected_target.as_ref()
                    } else {
                        None
                    }
                });
            match target {
                Some(DaemonTarget::RemoteSsh { host, .. }) => Some(host.clone()),
                _ => None,
            }
        })
    }

    pub(crate) fn resolve_uploaded_local_path(
        &self,
        raw_path: &str,
        file_name: &str,
    ) -> Option<PathBuf> {
        resolve_uploaded_local_file(raw_path, file_name).map(|file| file.local_path)
    }

    /// Render-time lookup: the disk is checked once per upload until the history changes.
    pub(crate) fn cached_uploaded_file(
        &self,
        file: &UploadedRemoteFile,
    ) -> Option<CachedUploadedFile> {
        if let Some(hit) = self.chat_state.cached_uploaded_files.borrow().get(&file.raw_path) {
            return hit.clone();
        }
        let resolved = resolve_uploaded_local_file(&file.raw_path, &file.file_name);
        self.chat_state
            .cached_uploaded_files
            .borrow_mut()
            .insert(file.raw_path.clone(), resolved.clone());
        resolved
    }

    pub(crate) fn sync_remote_uploaded_image_fetches(&mut self, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        let files: Vec<UploadedRemoteFile> = self
            .history
            .messages
            .iter()
            .flat_map(message_uploaded_files)
            .filter(|file| file.is_image && seen.insert(file.raw_path.clone()))
            .collect();
        for file in files {
            self.ensure_remote_file_fetch(&file, false, cx);
        }
    }

    pub(crate) fn ensure_remote_file_fetch(
        &mut self,
        file: &UploadedRemoteFile,
        force_retry: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(local) = resolve_uploaded_local_file(&file.raw_path, &file.file_name) {
            self.chat_state
                .file_fetch_state
                .insert(file.raw_path.clone(), ImageFetchState::Cached);
            if let Some(viewer) = self.chat_state.image_viewer.as_mut() {
                viewer.update_item_local_path(&file.raw_path, local.local_path.clone());
            }
            self.chat_state
                .cached_uploaded_files
                .get_mut()
                .insert(file.raw_path.clone(), Some(local));
            return;
        }
        if !force_retry
            && self
                .chat_state
                .file_fetch_state
                .contains_key(&file.raw_path)
        {
            return;
        }
        if self.chat_state.file_fetch_state.get(&file.raw_path) == Some(&ImageFetchState::Loading) {
            return;
        }

        let Some(host) = self.active_remote_ssh_host(cx) else {
            self.chat_state
                .file_fetch_state
                .insert(file.raw_path.clone(), ImageFetchState::Failed);
            cx.notify();
            return;
        };

        self.chat_state
            .file_fetch_state
            .insert(file.raw_path.clone(), ImageFetchState::Loading);
        cx.notify();

        let raw_path = file.raw_path.clone();
        let session_dir = file.session_dir.clone();
        let file_name = file.file_name.clone();
        let cache_path = uploaded_file_cache_path(&raw_path, &file_name);
        let is_image = file.is_image;
        let rt = self.runtime.clone();

        cx.spawn(async move |this, cx| {
            let download = rt
                .spawn(async move {
                    let bytes = multibot_core::daemon_deploy::download_uploaded_file_over_ssh(
                        &host,
                        &session_dir,
                        &file_name,
                        MAX_GALLERY_DOWNLOAD_BYTES,
                    )
                    .await?;
                    if is_image {
                        anyhow::ensure!(
                            has_image_magic(&bytes),
                            "Uploaded attachment is not a supported image"
                        );
                    }
                    let path_for_write = cache_path.clone();
                    tokio::task::spawn_blocking(move || {
                        write_image_cache_atomically(&path_for_write, &bytes)
                    })
                    .await
                    .map_err(|err| anyhow::anyhow!("cache write worker panicked: {err}"))??;
                    Ok::<PathBuf, anyhow::Error>(cache_path)
                })
                .await;

            let resolved = match download {
                Ok(Ok(path)) => Some(path),
                _ => None,
            };

            let _ = this.update(cx, |view, cx| {
                view.chat_state
                    .cached_uploaded_files
                    .get_mut()
                    .remove(&raw_path);
                if let Some(current) = view.chat_state.file_fetch_state.get_mut(&raw_path) {
                    if let Some(path) = resolved {
                        *current = ImageFetchState::Cached;
                        if let Some(viewer) = view.chat_state.image_viewer.as_mut() {
                            viewer.update_item_local_path(&raw_path, path);
                        }
                    } else {
                        *current = ImageFetchState::Failed;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn collect_chat_gallery_items(&self) -> Vec<GalleryItem> {
        let visible_messages = project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let mut index_by_identity = HashMap::new();
        let mut items = Vec::new();

        for vis in visible_messages {
            let msg = vis.message;
            let is_user = msg.role == MessageRole::User;
            let msg_visible_text = message_visible_text(msg);
            let incoming = is_user
                .then(|| classify_incoming(&msg_visible_text))
                .flatten();
            if incoming.is_some() {
                continue;
            }

            let uploaded_files = message_uploaded_files(msg);
            for block in &msg.blocks {
                if let MessageBlock::Image {
                    url,
                    local_path,
                    alt,
                } = block
                    && !is_image_block_covered_by_uploaded_files(
                        url.as_deref(),
                        local_path.as_deref(),
                        &uploaded_files,
                    )
                {
                    let resolved_local = local_path
                        .as_deref()
                        .map(PathBuf::from)
                        .filter(|p| p.is_file())
                        .or_else(|| {
                            url.as_deref()
                                .map(|u| image_cache_path(u, image_ext_from_url(u)))
                                .filter(|p| p.is_file())
                        });
                    let key = url
                        .clone()
                        .or_else(|| local_path.clone())
                        .or_else(|| resolved_local.as_ref().map(|p| p.display().to_string()))
                        .unwrap_or_else(|| format!("block-image-{}", items.len()));
                    push_gallery_item(
                        &mut items,
                        &mut index_by_identity,
                        GalleryItem::Image {
                            key,
                            local_path: resolved_local,
                            remote_file: None,
                            url: url.clone(),
                            alt: alt.clone(),
                        },
                    );
                }
            }

            let has_rendered_text = !msg_visible_text.trim().is_empty();
            for url in message_image_urls(msg) {
                let cache_path = image_cache_path(&url, image_ext_from_url(&url));
                let failed_without_cache = self.chat_state.image_fetch_state.get(&url)
                    == Some(&ImageFetchState::Failed)
                    && !cache_path.is_file();
                if failed_without_cache && has_rendered_text {
                    continue;
                }
                push_gallery_item(
                    &mut items,
                    &mut index_by_identity,
                    GalleryItem::Image {
                        key: url.clone(),
                        local_path: cache_path.is_file().then_some(cache_path),
                        remote_file: None,
                        url: Some(url),
                        alt: String::new(),
                    },
                );
            }

            for file in uploaded_files {
                let local_path =
                    self.resolve_uploaded_local_path(&file.raw_path, &file.file_name);
                let item = if file.is_image {
                    GalleryItem::Image {
                        key: file.raw_path.clone(),
                        local_path,
                        remote_file: Some(file.clone()),
                        url: None,
                        alt: file.file_name,
                    }
                } else {
                    GalleryItem::File {
                        key: file.raw_path.clone(),
                        remote_file: Some(file.clone()),
                        extension: file_extension_badge(&file.file_name),
                        file_name: file.file_name,
                        local_path,
                    }
                };
                push_gallery_item(&mut items, &mut index_by_identity, item);
            }
        }

        items
    }

    pub(crate) fn open_chat_gallery_at_key(
        &mut self,
        target_key: &str,
        fallback: GalleryItem,
        cx: &mut Context<Self>,
    ) {
        let items = self.collect_chat_gallery_items();
        let target_identity =
            canonical_upload_key(target_key).unwrap_or_else(|| target_key.to_string());
        let position = items.iter().position(|item| {
            item.key() == target_key || gallery_item_identity(item) == target_identity
        });
        let (items, idx) = match position {
            Some(idx) => (items, idx),
            None => (vec![fallback], 0),
        };
        let viewer = ImageViewerState::from_gallery(items, idx);
        let pending_fetch = viewer.current_item().and_then(|item| {
            item.local_path()
                .is_none()
                .then(|| item.remote_file().cloned())
                .flatten()
        });
        self.chat_state.image_viewer = Some(viewer);
        if let Some(remote) = pending_fetch {
            self.ensure_remote_file_fetch(&remote, false, cx);
        }
        cx.notify();
    }

    pub(crate) fn step_chat_gallery(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        self.dismiss_image_viewer_menu(cx);
        let (changed, pending_fetch) = {
            let Some(viewer) = self.chat_state.image_viewer.as_mut() else {
                return false;
            };
            let changed = viewer.step(delta);
            let pending_fetch = if changed {
                viewer.current_item().and_then(|item| {
                    item.local_path()
                        .is_none()
                        .then(|| item.remote_file().cloned())
                        .flatten()
                })
            } else {
                None
            };
            (changed, pending_fetch)
        };
        if changed {
            if let Some(remote) = pending_fetch {
                self.ensure_remote_file_fetch(&remote, false, cx);
            }
            cx.notify();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_and_image_url_scans_skip_plain_text_without_markers() {
        assert!(extract_uploaded_file_paths("plain words /home/valentin/notes.pdf").is_empty());
        assert_eq!(
            extract_uploaded_file_paths("see ~/.multibot/uploads/s1/a.pdf").len(),
            1
        );
        let plain = ChatMessage {
            text: "no links here, just shot.png".into(),
            ..Default::default()
        };
        assert!(message_image_urls(&plain).is_empty());
        let linked = ChatMessage {
            text: "see https://screencast2.com/shot.png".into(),
            ..Default::default()
        };
        assert_eq!(
            message_image_urls(&linked),
            vec!["https://screencast2.com/shot.png".to_string()]
        );
    }

    #[test]
    fn attachment_history_sig_tracks_every_attachment_input() {
        let base = vec![
            ChatMessage {
                id: "a".into(),
                text: "hello".into(),
                ..Default::default()
            },
            ChatMessage {
                id: "b".into(),
                blocks: vec![MessageBlock::Image {
                    url: None,
                    local_path: Some("/tmp/a.png".into()),
                    alt: String::new(),
                }],
                ..Default::default()
            },
        ];
        let sig = attachment_history_sig(&base);
        assert_eq!(attachment_history_sig(&base), sig);

        let mut appended = base.clone();
        appended[0].text.push_str(" ~/.multibot/uploads/s1/a.pdf");
        assert_ne!(attachment_history_sig(&appended), sig);

        let mut repointed = base.clone();
        repointed[1].blocks[0] = MessageBlock::Image {
            url: None,
            local_path: Some("/tmp/b.png".into()),
            alt: String::new(),
        };
        assert_ne!(attachment_history_sig(&repointed), sig);

        let mut replaced = base.clone();
        replaced[0].id = "c".into();
        assert_ne!(attachment_history_sig(&replaced), sig);
        assert_ne!(attachment_history_sig(&base[..1]), sig);
    }

    #[test]
    fn extract_uploaded_file_paths_handles_all_prefixes_and_rejects_traversal() {
        let pdf =
            "/home/valentin/.multibot/uploads/99d08fac-53b3-4a0a-8d42-e3c1f5c15e36/Invoice-CZY2KIUO-0006.pdf";
        let tilde = "~/.multibot/uploads/sess-1/screenshot.png";
        let mac = "/Users/alice/.multibot/uploads/s2/report.csv";
        let root = "/root/.multibot/uploads/s3/config.json";
        let text = format!(
            "Please check {pdf}, <{tilde}> ({mac}) \"{root}\" {pdf} \
             /home/valentin/.multibot/uploads/../.ssh/id_rsa \
             /home/valentin/.multibot/uploads/s1/../../etc/passwd \
             /etc/passwd \
             /home/a/b/.multibot/uploads/s1/bad.txt"
        );
        let found = extract_uploaded_file_paths(&text);
        assert_eq!(
            found,
            vec![
                UploadedRemoteFile {
                    raw_path: pdf.into(),
                    session_dir: "99d08fac-53b3-4a0a-8d42-e3c1f5c15e36".into(),
                    file_name: "Invoice-CZY2KIUO-0006.pdf".into(),
                    is_image: false,
                },
                UploadedRemoteFile {
                    raw_path: tilde.into(),
                    session_dir: "sess-1".into(),
                    file_name: "screenshot.png".into(),
                    is_image: true,
                },
                UploadedRemoteFile {
                    raw_path: mac.into(),
                    session_dir: "s2".into(),
                    file_name: "report.csv".into(),
                    is_image: false,
                },
                UploadedRemoteFile {
                    raw_path: root.into(),
                    session_dir: "s3".into(),
                    file_name: "config.json".into(),
                    is_image: false,
                },
            ]
        );
    }

    #[test]
    fn upload_key_ignores_how_the_home_folder_is_spelled() {
        for path in [
            "~/.multibot/uploads/s1/a.png",
            "/home/valentin/.multibot/uploads/s1/a.png",
            "/Users/alice/.multibot/uploads/s1/a.png",
            "/root/.multibot/uploads/s1/a.png",
        ] {
            assert_eq!(canonical_upload_key(path).as_deref(), Some("s1/a.png"), "{path}");
        }
        assert_ne!(
            canonical_upload_key("~/.multibot/uploads/s2/a.png").as_deref(),
            Some("s1/a.png")
        );
        assert_eq!(canonical_upload_key("/tmp/cache.png"), None);
    }

    #[test]
    fn image_block_is_covered_only_by_the_same_upload() {
        let home = "/home/valentin/.multibot/uploads/s1/a.png";
        let tilde = "~/.multibot/uploads/s1/a.png";
        let files = extract_uploaded_file_paths(tilde);
        let covered = |url, path| is_image_block_covered_by_uploaded_files(url, path, &files);
        assert!(covered(None, Some(tilde)));
        assert!(covered(None, Some(home)));
        assert!(!covered(Some("https://example.com/chart.png"), None));
        assert!(!covered(Some("https://example.com/chart.png"), Some(home)));
        assert!(!covered(None, Some("/tmp/cache.png")));
        assert!(!covered(None, Some("~/.multibot/uploads/s2/a.png")));
        assert!(!covered(None, Some(" ")));
        assert!(!covered(None, None));
        assert!(!is_image_block_covered_by_uploaded_files(None, Some(home), &[]));
    }

    #[test]
    fn mixed_spellings_make_one_card_and_all_leave_the_bubble_text() {
        let home = "/home/valentin/.multibot/uploads/s1/a.png";
        let tilde = "~/.multibot/uploads/s1/a.png";
        let text = format!("Compare {tilde} with {home} please");
        let cards = extract_uploaded_file_paths(&text);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].raw_path, tilde);

        let message = ChatMessage {
            blocks: vec![
                MessageBlock::Text { text: text.clone() },
                MessageBlock::Text { text: home.into() },
            ],
            ..Default::default()
        };
        assert_eq!(message_uploaded_files(&message), cards);
        let tokens = message_uploaded_file_raw_paths(&message);
        assert_eq!(
            strip_rendered_attachment_tokens(&text, &tokens),
            "Compare with please"
        );
        assert_eq!(strip_rendered_attachment_tokens(home, &tokens), "");
    }

    #[test]
    fn strip_rendered_attachment_tokens_preserves_prose_and_clears_path_only_messages() {
        let pdf =
            "/home/valentin/.multibot/uploads/99d08fac-53b3-4a0a-8d42-e3c1f5c15e36/Invoice-CZY2KIUO-0006.pdf";
        let img_url = "https://screencast2.com/kDMBW.png";

        assert_eq!(
            strip_rendered_attachment_tokens(pdf, &[pdf.to_string()]),
            ""
        );
        assert_eq!(
            strip_rendered_attachment_tokens(
                &format!("Please check {pdf} for totals"),
                &[pdf.to_string()]
            ),
            "Please check for totals"
        );
        assert_eq!(
            strip_rendered_attachment_tokens(
                &format!("Look at this\n{img_url}\n{pdf}"),
                &[img_url.to_string(), pdf.to_string()]
            ),
            "Look at this"
        );
        assert_eq!(
            strip_rendered_attachment_tokens(
                &format!("{pdf}\n\nKeep paragraph 1\n\nKeep paragraph 2"),
                &[pdf.to_string()]
            ),
            "Keep paragraph 1\n\nKeep paragraph 2"
        );
        // Non-matching path stays untouched.
        assert_eq!(
            strip_rendered_attachment_tokens("See /etc/hosts today", &[pdf.to_string()]),
            "See /etc/hosts today"
        );
    }

    #[test]
    fn inline_text_preview_accepts_utf8_text_and_rejects_pdf_and_binary() {
        let dir = std::env::temp_dir().join(format!(
            "multibot-gallery-preview-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let txt = dir.join("notes.txt");
        std::fs::write(&txt, "hello\nworld").unwrap();
        assert_eq!(
            read_inline_text_preview(&txt).as_deref(),
            Some("hello\nworld")
        );

        let json = dir.join("data.json");
        std::fs::write(&json, r#"{"ok": true}"#).unwrap();
        assert_eq!(
            read_inline_text_preview(&json).as_deref(),
            Some(r#"{"ok": true}"#)
        );

        let pdf = dir.join("invoice.pdf");
        std::fs::write(&pdf, b"%PDF-1.4\nhello").unwrap();
        assert_eq!(read_inline_text_preview(&pdf), None);

        let nul_txt = dir.join("binary.txt");
        std::fs::write(&nul_txt, b"abc\0def").unwrap();
        assert_eq!(read_inline_text_preview(&nul_txt), None);

        let long_txt = dir.join("long.log");
        let lines = (0..450)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&long_txt, lines).unwrap();
        let preview = read_inline_text_preview(&long_txt).unwrap();
        assert!(preview.contains("line 0"));
        assert!(preview.contains("line 399"));
        assert!(!preview.contains("line 400"));
        assert!(preview.ends_with("… (truncated — click Open file to view all)"));

        assert_eq!(file_extension_badge("Invoice-CZY2KIUO-0006.pdf"), "PDF");
        assert_eq!(file_extension_badge("data.json"), "JSON");
        assert_eq!(file_extension_badge("README"), "FILE");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(240_000), "240 KB");
        assert_eq!(format_file_size(1_400_000), "1.4 MB");

        std::fs::remove_dir_all(dir).unwrap();
    }
}
