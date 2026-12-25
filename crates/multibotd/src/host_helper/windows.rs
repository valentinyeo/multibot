//! Operations that need PowerShell and the Windows desktop.

use super::processes::{ProcessRow, PsSort, select_processes};
use super::runner::{self, RunOutput};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

/// Windows caps a command line at 32,767 characters, including the program and its flags.
const MAX_INVOCATION_CHARS: usize = 32_000;
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
const MAX_PROCESS_LIST_BYTES: usize = 2 * 1024 * 1024;
const MAX_SCREENSHOT_BASE64_BYTES: usize = 16 * 1024 * 1024;
/// Larger screenshots are compressed further, because base64 adds a third and a reply through a
/// server has to fit `multibot_proto::MAX_HOST_HELPER_REPLY_BYTES`.
const MAX_IMAGE_BYTES: usize = 750_000;
const MAX_ERROR_CHARS: usize = 2_000;

/// Keeps progress records off stderr and makes redirected output UTF-8.
const PRELUDE: &str = "$ProgressPreference='SilentlyContinue'\n\
    [Console]::OutputEncoding=New-Object System.Text.UTF8Encoding $false\n";

/// Decodes the base64 payload `run_script` wrote to stdin, so text is never spliced into a script.
const READ_PAYLOAD: &str = "$payload=[Text.Encoding]::UTF8.GetString(\
    [Convert]::FromBase64String([Console]::In.ReadToEnd()))\n";

const PS_SCRIPT: &str = r#"
$rows=@(Get-Process | ForEach-Object { [pscustomobject]@{
  pid=$_.Id; name=$_.ProcessName; memory_bytes=$_.WorkingSet64; cpu_seconds=$_.CPU } })
[Console]::Out.Write((ConvertTo-Json -Compress -InputObject $rows))
"#;

const CLIP_GET_SCRIPT: &str = r#"
$text=Get-Clipboard -Raw
if ($null -ne $text) { [Console]::Out.Write($text) }
"#;

const CLIP_SET_SCRIPT: &str = r#"
if ($payload) { Set-Clipboard -Value $payload } else { Set-Clipboard -Value $null }
"#;

/// Without DPI awareness Windows reports scaled bounds and the capture is cropped.
const SCREENSHOT_SCRIPT: &str = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -Namespace Multibot -Name Dpi -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'
[void][Multibot.Dpi]::SetProcessDPIAware()
$bounds=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bitmap=New-Object System.Drawing.Bitmap $bounds.Width,$bounds.Height
$graphics=[System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($bounds.Location,[System.Drawing.Point]::Empty,$bounds.Size)
$image=New-Object System.IO.MemoryStream
$media='image/png'
$bitmap.Save($image,[System.Drawing.Imaging.ImageFormat]::Png)
while ($image.Length -gt [int]$payload) {
  if ($media -eq 'image/jpeg') {
    $bitmap=New-Object System.Drawing.Bitmap $bitmap,([int]($bitmap.Width*0.75)),([int]($bitmap.Height*0.75))
  }
  $media='image/jpeg'
  $image.SetLength(0)
  $bitmap.Save($image,[System.Drawing.Imaging.ImageFormat]::Jpeg)
}
[Console]::Out.Write((ConvertTo-Json -Compress -InputObject @{
  width=$bitmap.Width; height=$bitmap.Height; media_type=$media
  data_base64=[Convert]::ToBase64String($image.ToArray()) }))
"#;

/// Windows drops the balloon with its owner, so the process stays for a few seconds.
const NOTIFY_SCRIPT: &str = r#"
$notice=ConvertFrom-Json $payload
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$icon=New-Object System.Windows.Forms.NotifyIcon
$icon.Icon=[System.Drawing.SystemIcons]::Information
$icon.Visible=$true
$icon.ShowBalloonTip(5000,$notice.title,$notice.message,[System.Windows.Forms.ToolTipIcon]::Info)
Start-Sleep -Seconds 4
$icon.Dispose()
"#;

/// Builds a hidden PowerShell call. The script travels as base64, so no quoting rule applies to it.
/// `-EncodedCommand` would do the same but turns every error message into CLIXML.
#[cold]
#[inline(never)]
pub(super) fn powershell(script: &str) -> Result<Command, String> {
    let utf16: Vec<u8> = format!("{PRELUDE}{script}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let encoded = STANDARD.encode(utf16);
    let invocation = format!(
        "& ([ScriptBlock]::Create([Text.Encoding]::Unicode.GetString(\
         [Convert]::FromBase64String('{encoded}'))))"
    );
    if invocation.len() > MAX_INVOCATION_CHARS {
        return Err("The command is too long for one PowerShell call (about 11,000 characters)".into());
    }
    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-OutputFormat",
        "Text",
        "-Command",
        &invocation,
    ]);
    Ok(command)
}

/// Runs one of the built-in scripts and returns its stdout.
fn run_script(script: &str, payload: Option<&str>, max_bytes: usize) -> Result<RunOutput, String> {
    let read_payload = if payload.is_some() { READ_PAYLOAD } else { "" };
    let command = powershell(&format!(
        "$ErrorActionPreference='Stop'\n{read_payload}{script}"
    ))?;
    let stdin = payload.map(|payload| STANDARD.encode(payload).into_bytes());
    let output = runner::run(command, stdin, SCRIPT_TIMEOUT, max_bytes)?;
    if output.timed_out {
        return Err(format!(
            "Windows did not answer within {} seconds",
            SCRIPT_TIMEOUT.as_secs()
        ));
    }
    if output.exit_code != Some(0) {
        let detail: String = output
            .stderr
            .text()
            .trim()
            .chars()
            .take(MAX_ERROR_CHARS)
            .collect();
        return Err(format!("PowerShell failed: {detail}"));
    }
    Ok(output)
}

/// Parses JSON a built-in script printed. Cut-off JSON is an error, never a partial answer.
fn run_json_script<T: serde::de::DeserializeOwned>(
    script: &str,
    payload: Option<&str>,
    max_bytes: usize,
) -> Result<T, String> {
    let output = run_script(script, payload, max_bytes)?;
    if output.stdout.truncated {
        return Err(format!("The result is larger than {max_bytes} bytes"));
    }
    serde_json::from_str(&output.stdout.text())
        .map_err(|error| format!("PowerShell returned unreadable data: {error}"))
}

#[cold]
#[inline(never)]
pub(super) fn ps(
    sort: Option<&str>,
    limit: Option<usize>,
    name: Option<&str>,
) -> Result<Value, String> {
    let sort = PsSort::parse(sort)?;
    let rows: Vec<ProcessRow> = run_json_script(PS_SCRIPT, None, MAX_PROCESS_LIST_BYTES)?;
    Ok(json!({ "processes": select_processes(rows, sort, limit, name) }))
}

#[cold]
#[inline(never)]
pub(super) fn clip(set: Option<&str>) -> Result<Value, String> {
    let Some(text) = set else {
        let output = run_script(CLIP_GET_SCRIPT, None, MAX_CLIPBOARD_BYTES)?;
        return Ok(json!({
            "text": output.stdout.text(),
            "truncated": output.stdout.truncated,
        }));
    };
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err(format!(
            "Clipboard text is larger than {MAX_CLIPBOARD_BYTES} bytes"
        ));
    }
    run_script(CLIP_SET_SCRIPT, Some(text), 0)?;
    Ok(json!({ "set": true }))
}

#[cold]
#[inline(never)]
pub(super) fn screenshot() -> Result<Value, String> {
    run_json_script(
        SCREENSHOT_SCRIPT,
        Some(&MAX_IMAGE_BYTES.to_string()),
        MAX_SCREENSHOT_BASE64_BYTES,
    )
}

#[cold]
#[inline(never)]
pub(super) fn notify(message: &str, title: Option<&str>) -> Result<Value, String> {
    if message.trim().is_empty() {
        return Err("The notification message is empty".into());
    }
    let notice = json!({ "message": message, "title": title.unwrap_or("Multi Bot") });
    run_script(NOTIFY_SCRIPT, Some(&notice.to_string()), 0)?;
    Ok(json!({ "shown": true }))
}
