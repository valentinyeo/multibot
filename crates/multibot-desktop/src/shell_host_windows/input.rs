use super::*;

pub(super) unsafe extern "system" fn keyboard_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 || !HAS_VISIBLE_SHELL.load(Ordering::Relaxed) {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }
    unsafe {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        let key = event.vkCode;
        if matches!(wparam as u32, WM_KEYUP | WM_SYSKEYUP) {
            if FORWARDED.with(|v| v.borrow_mut().remove(&key)).is_some() {
                return 1;
            }
        } else if matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            let ctrl = GetAsyncKeyState(0x11) < 0;
            let alt = GetAsyncKeyState(0x12) < 0;
            let shift = GetAsyncKeyState(0x10) < 0;
            let parent = GetAncestor(GetForegroundWindow(), GA_ROOT) as usize;
            let shell = VISIBLE
                .try_lock()
                .ok()
                .and_then(|v| v.get(&parent).cloned());
            if let Some(shell) = shell.filter(|s| s.hwnd != 0) {
                let focus = thread_focus(parent as HWND);
                // Browser state is UI-thread-local; use the actual Win32 focus instead.
                let foreign_focus = !focus.is_null()
                    && focus != parent as HWND
                    && focus != shell.hwnd as HWND
                    && IsChild(shell.hwnd as HWND, focus) == 0;
                if foreign_focus {
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                let shortcut = if key == 0x1B && !ctrl && !alt && !shift && shell.confirming_kill {
                    Some(ShellShortcut::Forward("escape"))
                } else {
                    shell_shortcut(key, ctrl, alt, shift)
                };
                if let Some(shortcut) = shortcut {
                    if key == 0x57
                        && ctrl
                        && shift
                        && FORWARDED.with(|v| v.borrow().contains_key(&key))
                    {
                        return 1;
                    }
                    let sent = match shortcut {
                        ShellShortcut::Paste => {
                            if shell.text_input_focused && focus != shell.hwnd as HWND {
                                return CallNextHookEx(null_mut(), code, wparam, lparam);
                            }
                            shell
                                .pastes
                                .send(ConsolePaste {
                                    hwnd: shell.hwnd,
                                    pid: shell.pid,
                                    parent,
                                    bracketed_paste: shell.bracketed_paste,
                                })
                                .is_ok()
                        }
                        ShellShortcut::Forward(chord) => gpui_kit::Keystroke::parse(chord)
                            .is_ok_and(|stroke| shell.shortcuts.send(stroke).is_ok()),
                    };
                    if sent {
                        FORWARDED.with(|v| v.borrow_mut().insert(key, parent));
                        return 1;
                    }
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }
}

pub(super) unsafe extern "system" fn mouse_hook(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if !shell_mouse_hook_interested(
        code,
        wparam as u32,
        HAS_VISIBLE_SHELL.load(Ordering::Relaxed),
    ) {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }
    unsafe {
        if wparam as u32 == WM_LBUTTONUP {
            return if URL_CLICK.replace(false) {
                1
            } else {
                CallNextHookEx(null_mut(), code, wparam, lparam)
            };
        }
        let event = &*(lparam as *const MSLLHOOKSTRUCT);
        let target = WindowFromPoint(event.pt);
        let shell = VISIBLE.try_lock().ok().and_then(|visible| {
            visible
                .iter()
                .find(|(_, shell)| {
                    let hwnd = shell.hwnd as HWND;
                    !hwnd.is_null() && (target == hwnd || IsChild(hwnd, target) != 0)
                })
                .map(|(parent, shell)| (*parent, shell.clone()))
        });
        if let Some((parent, shell)) = shell {
            let hwnd = shell.hwnd as HWND;
            // The native button-down focuses the child console. Never SetFocus across threads here.
            if wparam as u32 == WM_MOUSEWHEEL
                && GetAncestor(GetForegroundWindow(), GA_ROOT) == parent as HWND
                && thread_focus(hwnd) != hwnd
            {
                let (w, l) = console_wheel_params(
                    (event.mouseData >> 16) as i16,
                    GetAsyncKeyState(0x11) < 0,
                    GetAsyncKeyState(0x10) < 0,
                    event.pt.x,
                    event.pt.y,
                );
                if PostMessageW(hwnd, WM_MOUSEWHEEL, w, l) != 0 {
                    return 1;
                }
            }
            if wparam as u32 == WM_LBUTTONDOWN && GetAsyncKeyState(0x11) < 0 {
                let mut point = event.pt;
                if ScreenToClient(hwnd, &mut point) != 0
                    && shell
                        .urls
                        .send(ConsoleClick {
                            hwnd: shell.hwnd,
                            pid: shell.pid,
                            x: point.x,
                            y: point.y,
                        })
                        .is_ok()
                {
                    URL_CLICK.set(true);
                    return 1;
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }
}

pub(super) unsafe fn thread_focus(hwnd: HWND) -> HWND {
    unsafe {
        let thread = GetWindowThreadProcessId(hwnd, null_mut());
        let mut info = GUITHREADINFO::default();
        info.cbSize = size_of_val(&info) as u32;
        if thread != 0 && GetGUIThreadInfo(thread, &mut info) != 0 {
            info.hwndFocus
        } else {
            null_mut()
        }
    }
}

pub(super) fn clipboard_text() -> Result<Vec<u16>> {
    use windows_sys::Win32::{
        Globalization::{CP_ACP, MultiByteToWideChar},
        System::{
            DataExchange::*,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        },
    };
    unsafe {
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(null_mut()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = (|| {
            let unicode = IsClipboardFormatAvailable(13) != 0; // CF_UNICODETEXT
            let handle = GetClipboardData(if unicode { 13 } else { 1 }); // CF_TEXT
            if handle.is_null() {
                return Ok(Vec::new());
            }
            let size = GlobalSize(handle);
            if size == 0 || size > 16 * 1024 * 1024 {
                bail!("Invalid clipboard text size");
            }
            let data = GlobalLock(handle);
            if data.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let text = (|| {
                if unicode {
                    if !size.is_multiple_of(2) {
                        bail!("Invalid UTF-16 clipboard buffer");
                    }
                    let units = std::slice::from_raw_parts(data as *const u16, size / 2);
                    let end = units
                        .iter()
                        .position(|&c| c == 0)
                        .ok_or_else(|| anyhow::anyhow!("Unterminated clipboard text"))?;
                    Ok(units[..end].to_vec())
                } else {
                    let bytes = std::slice::from_raw_parts(data as *const u8, size);
                    let end = bytes
                        .iter()
                        .position(|&c| c == 0)
                        .ok_or_else(|| anyhow::anyhow!("Unterminated clipboard text"))?;
                    if end == 0 {
                        return Ok(Vec::new());
                    }
                    let count =
                        MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), end as i32, null_mut(), 0);
                    if count == 0 {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    let mut text = vec![0; count as usize];
                    if MultiByteToWideChar(
                        CP_ACP,
                        0,
                        bytes.as_ptr(),
                        end as i32,
                        text.as_mut_ptr(),
                        count,
                    ) == 0
                    {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    Ok(text)
                }
            })();
            GlobalUnlock(handle);
            text
        })();
        CloseClipboard();
        result
    }
}

pub(super) fn paste_clipboard_to_console(paste: ConsolePaste) -> Result<()> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    };
    let text = clipboard_text()?;
    if text.is_empty() {
        return Ok(());
    }
    let _guard = CONSOLE_ATTACH.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        if IsWindow(paste.hwnd as HWND) == 0
            || GetParent(paste.hwnd as HWND) != paste.parent as HWND
        {
            return Ok(());
        }
        FreeConsole();
        if AttachConsole(paste.pid) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = (|| {
            let name: Vec<u16> = "CONIN$\0".encode_utf16().collect();
            let input = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if input == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error().into());
            }
            let _input = OwnedHandle::from_raw_handle(input);
            let mut selection = CONSOLE_SELECTION_INFO::default();
            if GetConsoleSelectionInfo(&mut selection) != 0 && selection.dwFlags & 0x7 != 0 {
                write_console_keys(input, &[27], 0x1B)?;
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            for chunk in console_paste_chunks(&text, paste.bracketed_paste) {
                write_console_keys(input, &chunk, 0xE7)?; // VK_PACKET
            }
            Ok(())
        })();
        FreeConsole();
        result
    }
}

pub(super) unsafe fn write_console_keys(
    input: HANDLE,
    text: &[u16],
    virtual_key: u16,
) -> Result<()> {
    unsafe {
        let mut records = Vec::with_capacity(text.len() * 2);
        for &c in text {
            for down in [1, 0] {
                let mut record = INPUT_RECORD {
                    EventType: KEY_EVENT as u16,
                    ..Default::default()
                };
                record.Event.KeyEvent = KEY_EVENT_RECORD {
                    bKeyDown: down,
                    wRepeatCount: 1,
                    wVirtualKeyCode: virtual_key,
                    wVirtualScanCode: 0,
                    uChar: KEY_EVENT_RECORD_0 { UnicodeChar: c },
                    dwControlKeyState: 0,
                };
                records.push(record);
            }
        }
        let mut offset = 0;
        while offset < records.len() {
            let mut written = 0;
            if WriteConsoleInputW(
                input,
                records[offset..].as_ptr(),
                (records.len() - offset) as u32,
                &mut written,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            if written == 0 {
                bail!("Console accepted no paste input");
            }
            offset += written as usize;
        }
        Ok(())
    }
}

pub(super) fn read_console_url(click: ConsoleClick) -> Option<String> {
    // A low-level mouse hook must return promptly. Console attachment and browser I/O
    // run on the event-driven reader, using the same attachment lock as shell startup.
    let _guard = CONSOLE_ATTACH.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        if IsWindow(click.hwnd as HWND) == 0 {
            return None;
        }
        FreeConsole();
        if AttachConsole(click.pid) == 0 {
            return None;
        }
        let url = (|| {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::Storage::FileSystem::{
                CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            };
            // CONOUT$ still names the screen buffer when app stdout was redirected.
            let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
            let output = CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if output == INVALID_HANDLE_VALUE {
                return None;
            }
            let _output = OwnedHandle::from_raw_handle(output);
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            let mut font = CONSOLE_FONT_INFO::default();
            if GetConsoleScreenBufferInfo(output, &mut info) == 0
                || GetCurrentConsoleFont(output, 0, &mut font) == 0
                || font.dwFontSize.X <= 0
                || font.dwFontSize.Y <= 0
                || click.x < 0
                || click.y < 0
            {
                return None;
            }
            let col = click.x / font.dwFontSize.X as i32;
            let row = click.y / font.dwFontSize.Y as i32;
            let cols = info.dwSize.X as usize;
            let rows = (info.srWindow.Bottom - info.srWindow.Top + 1) as usize;
            if col > (info.srWindow.Right - info.srWindow.Left) as i32 || row as usize >= rows {
                return None;
            }
            let mut cells = vec![0u16; cols * rows];
            let mut read = 0;
            if ReadConsoleOutputCharacterW(
                output,
                cells.as_mut_ptr(),
                cells.len() as u32,
                COORD {
                    X: 0,
                    Y: info.srWindow.Top,
                },
                &mut read,
            ) == 0
            {
                return None;
            }
            cells.truncate(read as usize);
            super::super::console_url_at_cell(
                &cells,
                cols,
                row as usize,
                col as usize + info.srWindow.Left as usize,
            )
        })();
        FreeConsole();
        url
    }
}

pub(super) fn resize_console(resize: ConsoleResize) -> Result<()> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, RECT},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    };
    if resize.width <= 0 || resize.height <= 0 {
        return Ok(());
    }
    let _guard = CONSOLE_ATTACH.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = resize.hwnd as HWND;
        if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
            return Ok(());
        }
        FreeConsole();
        if AttachConsole(resize.pid) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = (|| {
            if GetConsoleWindow() != hwnd {
                return Ok(());
            }
            let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
            let output = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if output == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error().into());
            }
            let _output = OwnedHandle::from_raw_handle(output);
            let mut rect = RECT::default();
            let mut font = CONSOLE_FONT_INFO::default();
            let mut info = CONSOLE_SCREEN_BUFFER_INFOEX::default();
            info.cbSize = size_of_val(&info) as u32;
            if GetClientRect(hwnd, &mut rect) == 0
                || GetCurrentConsoleFont(output, 0, &mut font) == 0
                || GetConsoleScreenBufferInfoEx(output, &mut info) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            let Some((cols, rows)) = compute_console_grid(
                rect.right - rect.left,
                rect.bottom - rect.top,
                i32::from(font.dwFontSize.X),
                i32::from(font.dwFontSize.Y),
            ) else {
                return Ok(());
            };
            let visible_rows = i32::from(info.srWindow.Bottom) - i32::from(info.srWindow.Top) + 1;
            if info.dwSize.X == cols && visible_rows == i32::from(rows) {
                return Ok(());
            }
            let at_bottom = info.srWindow.Bottom >= info.dwSize.Y - 2;
            info.dwSize.X = cols;
            info.dwSize.Y = info.dwSize.Y.max(rows);
            let top = if at_bottom {
                info.dwSize.Y - rows
            } else {
                info.srWindow.Top.clamp(0, info.dwSize.Y - rows)
            };
            info.srWindow.Left = 0;
            info.srWindow.Top = top;
            // SetConsoleScreenBufferInfoEx takes exclusive edges, unlike its getter.
            info.srWindow.Right = cols;
            info.srWindow.Bottom = top + rows;
            if SetConsoleScreenBufferInfoEx(output, &info) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(())
        })();
        FreeConsole();
        result
    }
}
