//! Uploads attached images to screencast2.com so chat messages carry an `https://` image URL
//! that unfurls on Desktop and Android instead of a host-local file path.
//!
//! The uploader reads the screencast2-go config strictly read-only and never logs the secret.

use super::*;
use multibot_core::settings::SshHostConfig;
use std::ffi::OsString;
use std::io::Read as _;

pub(crate) const SCREENCAST2_DEFAULT_BASE_URL: &str = "https://screencast2.com";
const SCREENCAST2_CONFIG_ENV: &str = "MULTIBOT_SCREENCAST2_CONFIG";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_RESPONSE_BYTES: u64 = 64 * 1024;
const UPLOAD_ATTEMPTS: usize = 2;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Screencast2Config {
    pub api_base_url: String,
    pub upload_secret: String,
}

impl std::fmt::Debug for Screencast2Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screencast2Config")
            .field("api_base_url", &self.api_base_url)
            .field("upload_secret", &"<redacted>")
            .finish()
    }
}

/// Reads `upload_secret` and `api_base_url` from a screencast2-go `config.toml`.
///
/// `api_base_url` defaults to screencast2.com and must be `https://` (plain `http://` only for
/// localhost), so the bearer secret is never sent in clear text.
pub(crate) fn parse_screencast2_config(text: &str) -> Option<Screencast2Config> {
    let mut secret = None;
    let mut base = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let slot = match key.trim().trim_start_matches('\u{feff}') {
            "upload_secret" => &mut secret,
            "api_base_url" => &mut base,
            _ => continue,
        };
        if slot.is_none() {
            *slot = toml_basic_string(value);
        }
    }
    let upload_secret = secret.map(|s| s.trim().to_string())?;
    if upload_secret.is_empty() || upload_secret.chars().any(char::is_control) {
        return None;
    }
    let api_base_url = base
        .map(|b| b.trim().trim_end_matches('/').to_string())
        .unwrap_or_else(|| SCREENCAST2_DEFAULT_BASE_URL.to_string());
    let parsed = url::Url::parse(&api_base_url).ok()?;
    if !remote_image_url_allowed(&api_base_url)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(Screencast2Config {
        api_base_url,
        upload_secret,
    })
}

/// Parses a TOML `"basic"` or `'literal'` string value, ignoring a trailing `# comment`.
fn toml_basic_string(raw: &str) -> Option<String> {
    let raw = raw.trim_start();
    let quote = raw.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut out = String::new();
    let mut chars = raw[1..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            c if c == quote => {
                let rest = chars.as_str().trim();
                return (rest.is_empty() || rest.starts_with('#')).then_some(out);
            }
            '\\' if quote == '"' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

fn screencast2_config_path_from(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(path) = var(SCREENCAST2_CONFIG_ENV) {
        return Some(path);
    }
    let root = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))?
    };
    Some(root.join("screencast2-go").join("config.toml"))
}

pub(crate) fn screencast2_config_path() -> Option<PathBuf> {
    screencast2_config_path_from(|key| std::env::var_os(key))
}

pub(crate) fn load_screencast2_config_from(path: &Path) -> Option<Screencast2Config> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES).read_to_string(&mut text).ok()?;
    parse_screencast2_config(&text)
}

/// The screencast2 config when at least one staged attachment is an image, else `None`.
pub(crate) fn screencast2_config_for(staged: &[StagedAttachment]) -> Option<Screencast2Config> {
    if !staged.iter().any(|att| att.is_image) {
        return None;
    }
    load_screencast2_config_from(&screencast2_config_path()?)
}

fn image_content_type(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    hasher.finish()
}

pub(crate) fn random_screenshot_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut bits = random_u64();
    (0..5)
        .map(|_| {
            let ch = ALPHABET[(bits % ALPHABET.len() as u64) as usize] as char;
            bits /= ALPHABET.len() as u64;
            ch
        })
        .collect()
}

pub(crate) fn screencast2_multipart_body(
    boundary: &str,
    id: &str,
    ext: &str,
    content_type: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 320);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"id\"\r\n\r\n{id}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"screenshot\"; \
             filename=\"{id}.{ext}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Accepts `{"success": true, "url": "https://…/<id>.<image ext>"}` only.
pub(crate) fn parse_screencast2_response(body: &str) -> anyhow::Result<String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| anyhow::anyhow!("screencast2 returned an unreadable response"))?;
    anyhow::ensure!(
        value.get("success").and_then(serde_json::Value::as_bool) == Some(true),
        "screencast2 did not accept the upload"
    );
    let url = value
        .get("url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("screencast2 response has no url"))?;
    anyhow::ensure!(
        !url.chars()
            .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
            && remote_image_url_allowed(url)
            && url::Url::parse(url).is_ok_and(|u| is_supported_image_ext(u.path())),
        "screencast2 returned an unusable image url"
    );
    Ok(url.to_string())
}

/// POSTs one image to `{api_base_url}/api/upload-screenshot`. Redirects are refused so the
/// bearer secret never follows a `Location`; network errors, 408, 429 and 5xx retry once.
pub(crate) fn upload_image_to_screencast2(
    config: &Screencast2Config,
    bytes: &[u8],
    ext: &str,
) -> anyhow::Result<String> {
    use std::time::Duration;
    let ext = ext.to_ascii_lowercase();
    let content_type = image_content_type(&ext)
        .ok_or_else(|| anyhow::anyhow!("screencast2 only accepts png, jpeg, gif and webp"))?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_IMAGE_BYTES,
        "Image exceeds 10 MiB limit"
    );
    anyhow::ensure!(has_image_magic(bytes), "Attachment is not an image");
    let endpoint = format!("{}/api/upload-screenshot", config.api_base_url);
    anyhow::ensure!(
        remote_image_url_allowed(&endpoint),
        "screencast2 api_base_url must be https"
    );
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let id = random_screenshot_id();
    let boundary = format!("----mbShot{:016x}{:016x}", random_u64(), random_u64());
    let body = screencast2_multipart_body(&boundary, &id, &ext, content_type, bytes);
    let mut last_err = anyhow::anyhow!("screencast2 upload failed");
    for _ in 0..UPLOAD_ATTEMPTS {
        let response = agent
            .post(endpoint.as_str())
            .header("Authorization", format!("Bearer {}", config.upload_secret))
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("User-Agent", "Multibot/0.1 screenshot-upload")
            .send(&body[..]);
        let mut response = match response {
            Ok(response) => response,
            Err(_) => {
                last_err = anyhow::anyhow!("Cannot reach screencast2");
                continue;
            }
        };
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            let text = response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_string()
                .map_err(|_| anyhow::anyhow!("Could not read the screencast2 response"))?;
            return parse_screencast2_response(&text);
        }
        last_err = anyhow::anyhow!("screencast2 upload returned HTTP {status}");
        if !(status == 408 || status == 429 || status >= 500) {
            break;
        }
    }
    Err(last_err)
}

/// Uploads a staged image file, then seeds the chat image cache with the same bytes so the
/// sender's thumbnail shows at once instead of re-downloading what it just uploaded.
pub(crate) fn upload_image_file_to_screencast2(
    config: &Screencast2Config,
    path: &Path,
    cache_dir: &Path,
) -> anyhow::Result<String> {
    anyhow::ensure!(
        is_supported_image_ext(&path.to_string_lossy()),
        "Not a supported image"
    );
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let url = upload_image_to_screencast2(config, &bytes, &ext)?;
    // The upload already succeeded; a cache write failure only costs one re-download.
    let _ = write_image_cache_atomically(
        &image_cache_path_in(cache_dir, &url, image_ext_from_url(&url)),
        &bytes,
    );
    Ok(url)
}

/// Resolves each staged attachment to the text that replaces its token in the prompt: a
/// screencast2 URL for images when configured, else the SSH upload path, else the local path.
pub(crate) async fn resolve_staged_attachments(
    staged: &[StagedAttachment],
    ssh_host: Option<&SshHostConfig>,
    upload_dir: &str,
    screencast2: Option<&Screencast2Config>,
    image_cache_dir: &Path,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut replacements = Vec::with_capacity(staged.len());
    for att in staged {
        if att.is_image
            && let Some(config) = screencast2
        {
            let (config, path, cache_dir) = (
                config.clone(),
                att.path.clone(),
                image_cache_dir.to_path_buf(),
            );
            let uploaded = tokio::task::spawn_blocking(move || {
                upload_image_file_to_screencast2(&config, &path, &cache_dir)
            })
            .await;
            if let Ok(Ok(url)) = uploaded {
                replacements.push((att.inserted_token.clone(), url));
                continue;
            }
        }
        let replacement = match ssh_host {
            Some(host) => {
                let command = prepare_attachment_upload_command(upload_dir, att).await?;
                let remote_path =
                    multibot_core::daemon_deploy::upload_file_over_ssh(host, &att.path, &command)
                        .await?;
                if att.size_bytes <= crate::chat_view::gallery::MAX_GALLERY_DOWNLOAD_BYTES {
                    let remote_for_cache = remote_path.clone();
                    let local_source = att.path.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = seed_uploaded_file_cache(&remote_for_cache, &local_source);
                    })
                    .await;
                }
                remote_path
            }
            None => att.path.display().to_string(),
        };
        replacements.push((att.inserted_token.clone(), replacement));
    }
    Ok(replacements)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::TcpListener;

    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5,
        1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "multibot-sc2-{tag}-{}-{}",
            std::process::id(),
            random_u64()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(base: &str) -> Screencast2Config {
        Screencast2Config {
            api_base_url: base.into(),
            upload_secret: "s3cret-token".into(),
        }
    }

    /// Reads one full HTTP request (headers plus `Content-Length` body) before answering.
    fn read_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
        let mut data = Vec::new();
        let mut chunk = [0u8; 8192];
        let header_end = loop {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "client closed before sending headers");
            data.extend_from_slice(&chunk[..n]);
            if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&data[..header_end]).into_owned();
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while data.len() < header_end + length {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "client closed mid-body");
            data.extend_from_slice(&chunk[..n]);
        }
        (head, data[header_end..header_end + length].to_vec())
    }

    /// Serves one scripted `(status line, extra headers, body)` reply per connection.
    #[allow(clippy::type_complexity)]
    fn serve(
        replies: Vec<(&'static str, String, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<(String, Vec<u8>)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, headers, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                seen.push(read_request(&mut stream));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (base, thread)
    }

    #[test]
    fn parses_config_with_default_base_and_rejects_unsafe_values() {
        let config = parse_screencast2_config(
            "# screencast2-go\nupload_secret = \"abc123\"  # comment\n[ui]\nhotkey = \"x\"\n",
        )
        .unwrap();
        assert_eq!(config.upload_secret, "abc123");
        assert_eq!(config.api_base_url, SCREENCAST2_DEFAULT_BASE_URL);
        assert!(!format!("{config:?}").contains("abc123"));

        let config = parse_screencast2_config(
            "api_base_url = 'https://shots.example.com//'\nupload_secret='k\"ey'\n",
        )
        .unwrap();
        assert_eq!(config.api_base_url, "https://shots.example.com");
        assert_eq!(config.upload_secret, "k\"ey");

        let local = parse_screencast2_config(
            "upload_secret = \"k\"\napi_base_url = \"http://127.0.0.1:9\"",
        )
        .unwrap();
        assert_eq!(local.api_base_url, "http://127.0.0.1:9");

        for text in [
            "",
            "api_base_url = \"https://screencast2.com\"",
            "upload_secret = \"\"",
            "upload_secret = unquoted",
            "upload_secret = \"unterminated",
            "upload_secret = \"k\" trailing",
            "upload_secret = \"k\"\napi_base_url = \"http://screencast2.com\"",
            "upload_secret = \"k\"\napi_base_url = \"https://user:pw@screencast2.com\"",
            "upload_secret = \"k\"\napi_base_url = \"https://screencast2.com/?x=1\"",
            "upload_secret = \"k\"\napi_base_url = \"ftp://screencast2.com\"",
        ] {
            assert_eq!(parse_screencast2_config(text), None, "{text:?}");
        }
    }

    #[test]
    fn config_path_prefers_override_then_platform_dir_and_is_missing_safe() {
        fn env(
            pairs: &'static [(&'static str, &'static str)],
        ) -> impl Fn(&str) -> Option<OsString> {
            move |key| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| OsString::from(*v))
            }
        }
        assert_eq!(
            screencast2_config_path_from(env(&[
                (SCREENCAST2_CONFIG_ENV, "/custom/sc2.toml"),
                ("HOME", "/home/u"),
            ])),
            Some(PathBuf::from("/custom/sc2.toml"))
        );
        let platform = screencast2_config_path_from(env(&[
            ("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("HOME", "/home/u"),
        ]))
        .unwrap();
        let expected_root = if cfg!(windows) {
            PathBuf::from("C:\\Users\\u\\AppData\\Local")
        } else {
            PathBuf::from("/xdg")
        };
        assert_eq!(
            platform,
            expected_root.join("screencast2-go").join("config.toml")
        );
        if !cfg!(windows) {
            assert_eq!(
                screencast2_config_path_from(env(&[("HOME", "/home/u")])),
                Some(PathBuf::from("/home/u/.config/screencast2-go/config.toml"))
            );
        }
        assert_eq!(screencast2_config_path_from(env(&[])), None);

        let dir = temp_dir("config");
        assert_eq!(
            load_screencast2_config_from(&dir.join("missing.toml")),
            None
        );
        let file = dir.join("config.toml");
        std::fs::write(&file, "upload_secret = \"abc\"\n").unwrap();
        assert_eq!(
            load_screencast2_config_from(&file).map(|c| c.upload_secret),
            Some("abc".into())
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "upload_secret = \"abc\"\n",
            "config stays untouched"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn multipart_body_and_ids_follow_the_upload_contract() {
        let body = screencast2_multipart_body("----mbShotab", "Ab3dE", "png", "image/png", b"PX");
        assert_eq!(
            body,
            b"------mbShotab\r\nContent-Disposition: form-data; name=\"id\"\r\n\r\nAb3dE\r\n\
------mbShotab\r\nContent-Disposition: form-data; name=\"screenshot\"; filename=\"Ab3dE.png\"\r\n\
Content-Type: image/png\r\n\r\nPX\r\n------mbShotab--\r\n"
                .to_vec()
        );
        for _ in 0..64 {
            let id = random_screenshot_id();
            assert_eq!(id.len(), 5);
            assert!(id.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        }
        assert_ne!(random_u64(), random_u64());
        assert_eq!(image_content_type("jpeg"), Some("image/jpeg"));
        assert_eq!(image_content_type("webp"), Some("image/webp"));
        assert_eq!(image_content_type("bmp"), None);
    }

    #[test]
    fn response_parsing_requires_success_and_a_clean_image_url() {
        assert_eq!(
            parse_screencast2_response(
                r#"{"success":true,"url":"https://screencast2.com/M80Nm.png"}"#
            )
            .unwrap(),
            "https://screencast2.com/M80Nm.png"
        );
        for body in [
            r#"{"success":false,"url":"https://screencast2.com/a.png"}"#,
            r#"{"url":"https://screencast2.com/a.png"}"#,
            r#"{"success":true}"#,
            r#"{"success":true,"url":"https://screencast2.com\\a.png"}"#,
            r#"{"success":true,"url":"https://screencast2.com/a b.png"}"#,
            r#"{"success":true,"url":"http://screencast2.com/a.png"}"#,
            r#"{"success":true,"url":"javascript:alert(1)//a.png"}"#,
            r#"{"success":true,"url":"https://screencast2.com/a.exe"}"#,
            "<html>bad gateway</html>",
        ] {
            assert!(parse_screencast2_response(body).is_err(), "{body}");
        }
    }

    #[test]
    fn upload_sends_bearer_and_multipart_fields_and_seeds_the_image_cache() {
        let url = "https://screencast2.com/Ab3dE.png";
        let (base, server) = serve(vec![(
            "200 OK",
            String::new(),
            format!(r#"{{"success":true,"url":"{url}"}}"#),
        )]);
        let dir = temp_dir("upload");
        let shot = dir.join("browser-screenshot-2.png");
        std::fs::write(&shot, PNG).unwrap();
        let cache_dir = dir.join("imgcache");

        let returned =
            upload_image_file_to_screencast2(&config_for(&base), &shot, &cache_dir).unwrap();
        assert_eq!(returned, url);

        let requests = server.join().unwrap();
        let (head, body) = &requests[0];
        assert!(head.starts_with("POST /api/upload-screenshot "), "{head}");
        assert!(head.contains("Bearer s3cret-token"), "{head}");
        let boundary = head
            .lines()
            .find_map(|l| l.split_once("multipart/form-data; boundary="))
            .map(|(_, b)| b.trim().to_string())
            .expect("multipart content type");
        assert!(boundary.starts_with("----mbShot"));
        let body_text = String::from_utf8_lossy(body);
        assert!(body_text.starts_with(&format!("--{boundary}\r\n")));
        assert!(body_text.contains("name=\"id\"\r\n\r\n"));
        assert!(body_text.contains("name=\"screenshot\"; filename=\""));
        assert!(body_text.contains("Content-Type: image/png\r\n\r\n"));
        assert!(body.windows(PNG.len()).any(|w| w == PNG));
        assert!(body_text.ends_with(&format!("\r\n--{boundary}--\r\n")));

        let cached = image_cache_path_in(&cache_dir, url, image_ext_from_url(url));
        assert_eq!(std::fs::read(&cached).unwrap(), PNG);
        assert!(
            std::fs::read_dir(&cache_dir).unwrap().all(|e| !e
                .unwrap()
                .path()
                .to_string_lossy()
                .ends_with(".part"))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn upload_retries_once_on_server_error() {
        let (base, server) = serve(vec![
            ("503 Service Unavailable", String::new(), "{}".into()),
            (
                "200 OK",
                String::new(),
                r#"{"success":true,"url":"https://screencast2.com/Retry.png"}"#.into(),
            ),
        ]);
        assert_eq!(
            upload_image_to_screencast2(&config_for(&base), PNG, "PNG").unwrap(),
            "https://screencast2.com/Retry.png"
        );
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn upload_refuses_redirects_and_does_not_retry_them() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let location = format!(
            "Location: http://{}/api/upload-screenshot\r\n",
            target.local_addr().unwrap()
        );
        let (base, server) = serve(vec![("302 Found", location, String::new())]);
        let err = upload_image_to_screencast2(&config_for(&base), PNG, "png").unwrap_err();
        assert!(err.to_string().contains("HTTP 302"), "{err}");
        assert!(!err.to_string().contains("s3cret"));
        assert_eq!(server.join().unwrap().len(), 1);
        assert!(target.accept().is_err(), "bearer token followed a redirect");
    }

    #[test]
    fn upload_rejects_non_images_before_any_request() {
        let config = config_for("http://127.0.0.1:9");
        assert!(upload_image_to_screencast2(&config, b"<html>", "png").is_err());
        assert!(upload_image_to_screencast2(&config, PNG, "bmp").is_err());
        let mut oversized = PNG.to_vec();
        oversized.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        assert!(upload_image_to_screencast2(&config, &oversized, "png").is_err());
    }

    #[test]
    fn missing_config_or_failed_upload_falls_back_to_local_paths() {
        let dir = temp_dir("fallback");
        let shot = dir.join("shot.png");
        std::fs::write(&shot, PNG).unwrap();
        let staged = vec![StagedAttachment {
            path: shot.clone(),
            is_image: true,
            size_bytes: PNG.len() as u64,
            inserted_token: "shot.png".into(),
        }];
        assert_eq!(screencast2_config_for(&[]), None);
        let rt = tokio::runtime::Runtime::new().unwrap();
        // Nothing listens on port 9 of 127.0.0.1, so the configured upload fails fast.
        let unreachable = config_for("http://127.0.0.1:9");
        for config in [None, Some(&unreachable)] {
            let replacements = rt
                .block_on(resolve_staged_attachments(
                    &staged,
                    None,
                    "sess",
                    config,
                    &dir.join("imgcache"),
                ))
                .unwrap();
            assert_eq!(
                replacements,
                vec![("shot.png".to_string(), shot.display().to_string())]
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resolved_screencast2_url_substitutes_without_gluing_adjacent_text() {
        let (base, server) = serve(vec![(
            "200 OK",
            String::new(),
            r#"{"success":true,"url":"https://screencast2.com/Ab3dE.png"}"#.into(),
        )]);
        let dir = temp_dir("substitute");
        let shot = dir.join("browser-screenshot-2.png");
        std::fs::write(&shot, PNG).unwrap();
        let staged = vec![StagedAttachment {
            path: shot,
            is_image: true,
            size_bytes: PNG.len() as u64,
            inserted_token: "browser-screenshot-2.png".into(),
        }];
        let rt = tokio::runtime::Runtime::new().unwrap();
        let replacements = rt
            .block_on(resolve_staged_attachments(
                &staged,
                None,
                "sess",
                Some(&config_for(&base)),
                &dir.join("imgcache"),
            ))
            .unwrap();
        server.join().unwrap();
        let url = "https://screencast2.com/Ab3dE.png";
        assert_eq!(replacements[0].1, url);

        assert_eq!(
            substitute_uploaded_attachment_paths("see browser-screenshot-2.png now", &replacements),
            format!("see {url} now")
        );
        // A keystroke glued onto the filename is not the token: the URL goes on its own line.
        assert_eq!(
            substitute_uploaded_attachment_paths("see browser-screenshot-2.pngn", &replacements),
            format!("see browser-screenshot-2.pngn\n{url}")
        );
        assert_eq!(
            substitute_uploaded_attachment_paths("browser-screenshot-2.png", &replacements),
            url
        );
        let message = ChatMessage {
            role: MessageRole::User,
            text: substitute_uploaded_attachment_paths("look", &replacements),
            ..Default::default()
        };
        assert_eq!(message_image_urls(&message), vec![url.to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
