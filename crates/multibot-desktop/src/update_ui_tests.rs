use super::*;
use gpui_kit::{AppContext, Entity, TestAppContext, WindowOptions, test::TestWindowExt};
use multibot_updater::WindowsAssetInfo;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static SETTINGS_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempSettingsGuard {
    dir: PathBuf,
    settings_path: PathBuf,
}

impl TempSettingsGuard {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "multibot-update-ui-{label}-{}-{}",
            std::process::id(),
            SETTINGS_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings_path = dir.join("settings.json");
        Self { dir, settings_path }
    }
}

impl Drop for TempSettingsGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sample_release(version: &str, notes: Vec<&str>) -> ReleaseInfo {
    ReleaseInfo {
        version: version.to_string(),
        tag: format!("v{version}"),
        published_at: "2026-11-26T20:00:00Z".to_string(),
        notes: notes.into_iter().map(String::from).collect(),
        asset: WindowsAssetInfo {
            asset_name: "multibot-windows-x64.zip".to_string(),
            url: format!(
                "https://github.com/valentinyeo/multibot/releases/download/v{version}/multibot-windows-x64.zip"
            ),
            sha256: "a".repeat(64),
            size_bytes: 10_000_000,
            multibot_exe_sha256: "b".repeat(64),
            multibotd_linux_x86_64_sha256: "c".repeat(64),
            multibotd_exe_sha256: None,
        },
    }
}

fn sample_staged(version: &str, notes: Vec<&str>) -> StagedUpdate {
    StagedUpdate {
        version: version.to_string(),
        tag: format!("v{version}"),
        staging_dir: PathBuf::from("/tmp/staging"),
        multibot_exe_path: PathBuf::from("/tmp/staging/multibot.exe"),
        multibotd_linux_path: PathBuf::from("/tmp/staging/multibotd-linux-x86_64"),
        multibotd_exe_path: None,
        multibot_exe_sha256: "b".repeat(64),
        multibotd_linux_x86_64_sha256: "c".repeat(64),
        multibotd_exe_sha256: None,
        notes: notes.into_iter().map(String::from).collect(),
    }
}

fn open_test_view(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    })
}

#[path = "update_ui/state_tests.rs"]
mod state;
#[path = "update_ui/view_tests.rs"]
mod view;
