//! IGSH-694: `New-Item -Force` on an existing registry key deletes every value in it.
//!
//! This catches the accident, not an attacker: a command that hides the call, for example inside
//! `Invoke-Expression`, still runs.

const REGISTRY_HIVES: [&str; 7] = [
    "hkcu:",
    "hklm:",
    "hkcr:",
    "hku:",
    "hkcc:",
    "registry::",
    "hkey_",
];
const FILE_SYSTEM_ITEM_TYPES: [&str; 5] =
    ["directory", "file", "junction", "symboliclink", "hardlink"];
const REFUSAL: &str = "refused (IGSH-694): New-Item -Force on a registry key deletes every value \
    in it. Use: if (-not (Test-Path <key>)) { New-Item <key> | Out-Null }";

/// Refuses `New-Item` or `ni` with `-Force` when it targets a registry hive.
#[cold]
#[inline(never)]
pub(super) fn validate_shell_safety(command: &str) -> Result<(), String> {
    // PowerShell joins lines on a trailing backtick and accepts typographic dashes.
    let normalized = command
        .replace("\r\n", "\n")
        .replace("`\n", " ")
        .replace('`', "")
        .replace(['\u{2013}', '\u{2014}', '\u{2015}'], "-")
        .to_lowercase();
    if !names_registry(&normalized) {
        return Ok(());
    }
    for segment in normalized.split(['\n', ';', '|']) {
        let tokens: Vec<&str> = segment
            .split(|c: char| c.is_whitespace() || "(){}&=,'\"".contains(c))
            .filter(|token| !token.is_empty())
            .collect();
        let creates_item = tokens
            .iter()
            .any(|token| matches!(*token, "ni" | "new-item") || token.ends_with("\\new-item"));
        // `-f` is also the format operator, as in `"HKCU:\{0}" -f $name`.
        let shortest_force = if segment.contains("{0") { 3 } else { 2 };
        if !creates_item || !tokens.iter().any(|token| is_force(token, shortest_force)) {
            continue;
        }
        // The hive may arrive through a variable, a pipe or `Set-Location`, so a call that does
        // not say it creates a file system item is refused too.
        if names_registry(segment) || !creates_file_system_item(&tokens) {
            return Err(REFUSAL.into());
        }
    }
    Ok(())
}

fn names_registry(text: &str) -> bool {
    REGISTRY_HIVES.iter().any(|hive| text.contains(hive))
}

/// Matches `-Force`, `-Force:$true` and the prefixes PowerShell accepts for it.
fn is_force(token: &str, shortest: usize) -> bool {
    let (name, value) = token.split_once(':').unwrap_or((token, ""));
    name.len() >= shortest && "-force".starts_with(name) && value != "$false"
}

fn creates_file_system_item(tokens: &[&str]) -> bool {
    tokens.windows(2).any(|pair| {
        matches!(pair[0], "-itemtype" | "-type") && FILE_SYSTEM_ITEM_TYPES.contains(&pair[1])
    })
}

#[cfg(test)]
mod tests {
    use super::validate_shell_safety;

    #[test]
    fn refuses_forced_new_item_on_registry_keys() {
        for command in [
            r#"New-Item -Path HKCU:\Software\Messages -Force | Out-Null; Set-ItemProperty HKCU:\Software\Messages -Name WaBridgeUrl -Value "x""#,
            r"New-Item -Path 'HKCU:\Software\Messages' -Force | Out-Null",
            r"ni HKCU:\Software\Messages -force",
            r"New-Item -Force -Path Registry::HKEY_CURRENT_USER\Software\Messages",
            r"New-Item HKLM:\Software\X -Force",
            r"New-Item HKCR:\X -Force",
            r"New-Item HKU:\X -Force",
            r"New-Item HKCC:\X -Force",
            r"if ($x) {ni HKCU:\X -Force}",
            r"New-Item HKCU:\X -Force:$true",
            r"New-Item HKCU:\X -fo",
            r"New-Item HKCU:\X -f",
            "New-Item HKCU:\\X `\n  -Force",
            "New-Item HKCU:\\X `\r\n  -Force",
            "New-Item HKCU:\\X \u{2013}Force",
            r"Microsoft.PowerShell.Management\New-Item HKCU:\X -Force",
            r"$key = 'HKCU:\X'; New-Item $key -Force",
            r"'HKCU:\X' | New-Item -Force",
            r"Set-Location HKCU:\Software; New-Item X -Force",
        ] {
            let error = validate_shell_safety(command).expect_err(command);
            assert!(error.contains("IGSH-694"), "{command}: {error}");
        }
    }

    #[test]
    fn allows_commands_that_keep_registry_values() {
        for command in [
            r"New-ItemProperty -Path 'HKCU:\Software\Messages' -Name AnthropicApiKey -PropertyType Binary -Value $b -Force | Out-Null",
            r"if (-not (Test-Path 'HKCU:\Software\Messages')) { New-Item 'HKCU:\Software\Messages' | Out-Null }",
            r"New-Item -ItemType Directory -Force C:\temp\x",
            r"Get-ItemProperty HKCU:\Software\Messages | Out-Null",
            r"New-Item HKCU:\X; New-ItemProperty HKCU:\X -Name A -Value 1 -Force",
            r"New-Item -ItemType Directory -Force C:\temp\x; Get-ItemProperty HKCU:\X",
            r"New-Item HKCU:\X -Force:$false",
            r#"New-Item ("HKCU:\{0}" -f $name)"#,
            r"Get-Item HKCU:\X; Remove-Item C:\ni -Force",
            "Write-Output ok",
            "",
        ] {
            assert_eq!(validate_shell_safety(command), Ok(()), "{command}");
        }
    }
}
