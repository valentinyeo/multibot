use crate::{app::MultibotView, state::SharedAppStore};
use gpui_kit::{App, Context};
use multibot_core::account::{
    AccountClient, AccountSession, DEFAULT_ACCOUNT_ORIGIN, load_sidebar_baseline,
};
use multibot_core::sync_store::{
    SyncedSidebarState, apply_sidebar_state, export_sidebar_metadata, merge_sidebar_state,
    reconcile_synced_hosts, reconcile_synced_workspaces,
};
use multibot_core::workspaces::{atomic_write_json, now_unix_ms};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};

pub(crate) struct AccountUi {
    pub email: Option<String>,
    pub status: String,
    pub busy: bool,
    pub startup_started: bool,
    pub deepgram_key: Option<String>,
    pub cohere_key: Option<String>,
    pub sidebar_status: String,
    sync_state: Option<SyncedSidebarState>,
    sync_tx: Option<watch::Sender<SyncedSidebarState>>,
    sync_epoch: u64,
    client_lock: Arc<std::sync::Mutex<()>>,
}

impl std::fmt::Debug for AccountUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountUi")
            .field("email", &self.email)
            .field("status", &self.status)
            .field("busy", &self.busy)
            .field("deepgram_key", &"[redacted]")
            .field("cohere_key", &"[redacted]")
            .finish()
    }
}

impl Default for AccountUi {
    fn default() -> Self {
        Self {
            email: None,
            status: "Signed out. Sign in to sync your sidebar, servers and Deepgram key.".into(),
            busy: false,
            startup_started: false,
            deepgram_key: None,
            cohere_key: None,
            sidebar_status: String::new(),
            sync_state: None,
            sync_tx: None,
            sync_epoch: 0,
            client_lock: Arc::new(std::sync::Mutex::new(())),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum AccountJob {
    SignIn,
    Sync,
    UploadKey,
    SignOut,
}

impl MultibotView {
    pub(crate) fn start_account_job(&mut self, job: AccountJob, cx: &mut Context<Self>) {
        let store = cx.global_mut::<SharedAppStore>();
        if store.account.busy {
            return;
        }
        if matches!(job, AccountJob::SignIn) && store.account.email.is_some() {
            self.notice = Some("You are already signed in. Sign out to switch accounts.".into());
            cx.notify();
            return;
        }
        if !store.persist_to_disk {
            self.notice = Some("Account sign-in requires Multibot's saved profile.".into());
            cx.notify();
            return;
        }
        if matches!(job, AccountJob::SignOut) {
            store.account.sync_tx = None;
            store.account.sync_epoch = store.account.sync_epoch.wrapping_add(1);
            store.account.sidebar_status.clear();
        }
        if matches!(job, AccountJob::Sync)
            && let (Some(tx), Some(state)) = (&store.account.sync_tx, &store.account.sync_state)
        {
            let _ = tx.send(state.clone());
        }
        store.account.busy = true;
        store.account.status = match job {
            AccountJob::SignIn => "Complete sign-in in your browser (up to three minutes)…",
            AccountJob::SignOut => "Signing out…",
            AccountJob::UploadKey => "Saving voice keys to account…",
            AccountJob::Sync => "Syncing voice keys…",
        }
        .into();
        store.bump_revision();
        let client_lock = store.account.client_lock.clone();
        let voice = self.settings.voice.clone();
        let worker = self.runtime.spawn_blocking(move || {
            let _guard = client_lock
                .lock()
                .map_err(|_| (None, "Account task stopped. Try again.".into()))?;
            let (deepgram, _) = voice.resolved_deepgram(None);
            let (cohere, _) = voice.resolved_cohere(None);
            run_job(job, &deepgram.api_key, &cohere.cohere_api_key)
        });
        let runtime = self.runtime.clone();
        cx.spawn(async move |_, cx| {
            let result = worker.await;
            cx.update(|cx: &mut App| {
                let store = cx.global_mut::<SharedAppStore>();
                store.account.busy = false;
                match result {
                    Ok(Ok((email, deepgram_key, cohere_key, status))) => {
                        store.account.email = email;
                        // An upload only replaces the keys it actually sent, so editing one
                        // key never drops the other provider's synced key. Sync and SignOut
                        // own both slots.
                        let upload = matches!(job, AccountJob::UploadKey);
                        if !upload || deepgram_key.is_some() {
                            store.account.deepgram_key = deepgram_key;
                        }
                        if !upload || cohere_key.is_some() {
                            store.account.cohere_key = cohere_key;
                        }
                        store.account.status = status;
                    }
                    Ok(Err((email, error))) => {
                        if email.is_some() {
                            store.account.email = email;
                        }
                        store.account.status = error;
                    }
                    Err(_) => store.account.status = "Account task stopped. Try again.".into(),
                }
                store.bump_revision();
                if !matches!(job, AccountJob::SignOut) && store.account.email.is_some() {
                    start_sidebar_sync(cx, runtime);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn start_account_once(&mut self, cx: &mut Context<Self>) {
        let store = cx.global_mut::<SharedAppStore>();
        if !store.persist_to_disk || store.account.startup_started {
            return;
        }
        store.account.startup_started = true;
        if AccountSession::path().exists() {
            start_sidebar_sync(cx, self.runtime.clone());
            self.start_account_job(AccountJob::Sync, cx);
        }
    }
}

pub(crate) fn sidebar_sync_baseline_path() -> PathBuf {
    multibot_core::MultibotSettings::data_dir().join("sidebar-sync.json")
}

impl SharedAppStore {
    /// Clock metadata edits at the shared-store boundary, without reading icon files or
    /// putting local SSH authentication/history on the background worker's channel.
    pub(crate) fn queue_sidebar_sync(&mut self) {
        let Some(previous) = &self.account.sync_state else {
            return;
        };
        if self.account.sync_tx.is_none() {
            return;
        }
        let next = export_sidebar_metadata(
            &self.workspace_store,
            &self.settings.ssh_hosts,
            previous,
            now_unix_ms(),
        );
        if &next != previous {
            self.account.sync_state = Some(next.clone());
            if let Some(tx) = &self.account.sync_tx {
                let _ = tx.send(next);
            }
        }
    }
}

/// Rebase the remote response onto edits made while the request was in flight.
fn apply_sync_result(
    store: &mut SharedAppStore,
    remote: &SyncedSidebarState,
) -> anyhow::Result<bool> {
    store.queue_sidebar_sync();
    let local = store
        .account
        .sync_state
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Sidebar sync stopped."))?;
    let merged = merge_sidebar_state(local, remote);
    let mut workspaces = store.workspace_store.clone();
    let mut settings = store.settings.clone();
    apply_sidebar_state(&merged, &mut workspaces, &mut settings.ssh_hosts)?;
    let reconciled_workspaces = reconcile_synced_workspaces(&merged, &mut workspaces);
    let reconciled_hosts = reconcile_synced_hosts(&merged, &mut settings.ssh_hosts);
    let reconciled = reconciled_workspaces || reconciled_hosts;
    let next_sync = if reconciled {
        export_sidebar_metadata(&workspaces, &settings.ssh_hosts, &merged, now_unix_ms())
    } else {
        merged
    };
    let changed =
        &next_sync != local || workspaces != store.workspace_store || settings != store.settings;
    if store.persist_to_disk && changed {
        workspaces.save()?;
        settings.save()?;
        atomic_write_json(&sidebar_sync_baseline_path(), &next_sync)?;
    }
    store.workspace_store = workspaces;
    let hosts_changed = store.settings.ssh_hosts != settings.ssh_hosts;
    store.settings = settings;
    if hosts_changed {
        store.share_peer_hosts();
    }
    store.account.sync_state = Some(next_sync.clone());
    // Only a real metadata change schedules another debounced PUT, not an acknowledgement.
    if let Some(tx) = &store.account.sync_tx {
        tx.send_if_modified(|current| {
            if *current == next_sync {
                false
            } else {
                *current = next_sync;
                true
            }
        });
    }
    Ok(changed)
}

fn sync_round(
    client: &mut AccountClient,
    mut local: SyncedSidebarState,
    icons: &std::path::Path,
    journal: &std::path::Path,
) -> anyhow::Result<SyncedSidebarState> {
    let hashes = multibot_core::favicons::list_favicon_hashes(icons);
    // Only explicit sidebar icons belong in account sync, not daemon repo caches.
    for name in local
        .workspaces
        .values()
        .filter_map(|e| e.value.as_ref().and_then(|w| w.favicon.as_ref()))
        .chain(
            local
                .session_meta
                .values()
                .filter_map(|e| e.value.as_ref().and_then(|m| m.favicon.as_ref())),
        )
    {
        if let Some(hash) = hashes.get(name) {
            local.favicon_hashes.insert(name.clone(), hash.clone());
        }
    }
    // Persist local clocks and tombstones BEFORE attempting any network request.
    atomic_write_json(journal, &local)?;
    client.sync_sidebar(&local, icons)
}

/// Without a journal nothing says when the local sidebar last changed, so it is stamped older
/// than any real edit: other devices win, and items only this device has still upload.
fn initial_sync_state(
    store: &SharedAppStore,
    baseline: &SyncedSidebarState,
) -> SyncedSidebarState {
    let now_ms = if baseline.is_empty() { 1 } else { now_unix_ms() };
    export_sidebar_metadata(
        &store.workspace_store,
        &store.settings.ssh_hosts,
        baseline,
        now_ms,
    )
}

fn start_sidebar_sync(cx: &mut App, runtime: Arc<tokio::runtime::Runtime>) {
    let store = cx.global_mut::<SharedAppStore>();
    if !store.persist_to_disk || store.account.sync_tx.is_some() {
        return;
    }
    let baseline = match load_sidebar_baseline(&sidebar_sync_baseline_path()) {
        Ok(baseline) => baseline,
        Err(_) => {
            store.account.sidebar_status =
                "Sidebar sync paused: could not read its local journal. Local data is unchanged."
                    .into();
            return;
        }
    };
    let initial = initial_sync_state(store, &baseline);
    let (tx, mut rx) = watch::channel(initial.clone());
    store.account.sync_state = Some(initial);
    store.account.sync_tx = Some(tx);
    store.account.sync_epoch = store.account.sync_epoch.wrapping_add(1);
    let epoch = store.account.sync_epoch;
    let client_lock = store.account.client_lock.clone();
    store.account.sidebar_status = "Syncing sidebar and servers…".into();
    let (results_tx, mut results_rx) = mpsc::unbounded_channel();
    runtime.spawn(async move {
        let mut delay = Duration::from_millis(750);
        loop {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                changed = rx.changed() => {
                    if changed.is_err() { break; }
                    delay = Duration::from_millis(750);
                    continue;
                }
            }
            let local = rx.borrow_and_update().clone();
            let client_lock = client_lock.clone();
            let cancel = rx.clone();
            let result =
                tokio::task::spawn_blocking(move || -> anyhow::Result<SyncedSidebarState> {
                    let _guard = client_lock
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Account task stopped."))?;
                    anyhow::ensure!(cancel.has_changed().is_ok(), "Sidebar sync stopped.");
                    sync_round(
                        &mut AccountClient::load()?,
                        local,
                        &multibot_core::MultibotSettings::favicons_dir(),
                        &sidebar_sync_baseline_path(),
                    )
                })
                .await;
            let result = match result {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("Sidebar sync task stopped.".into()),
            };
            let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
            if results_tx.send((result, ack_tx)).is_err() {
                break;
            }
            if ack_rx.await.is_err() {
                break;
            }
            delay = Duration::from_secs(60);
        }
    });
    cx.spawn(async move |cx| {
        while let Some((result, ack)) = results_rx.recv().await {
            cx.update(|cx| {
                let store = cx.global_mut::<SharedAppStore>();
                if store.account.sync_epoch != epoch {
                    return;
                }
                let result = result.and_then(|remote| {
                    apply_sync_result(store, &remote).map_err(|error| error.to_string())
                });
                let changed = matches!(result, Ok(true));
                let status = match result {
                    Ok(_) => "Sidebar and servers synced.".to_string(),
                    Err(error) => {
                        format!("Sidebar sync will retry. Local data is available. {error}")
                    }
                };
                if changed || store.account.sidebar_status != status {
                    store.account.sidebar_status = status;
                    store.bump_revision();
                }
            });
            let _ = ack.send(());
        }
    })
    .detach();
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;

type JobResult = Result<
    (Option<String>, Option<String>, Option<String>, String),
    (Option<String>, String),
>;

fn run_job(job: AccountJob, local_deepgram_key: &str, local_cohere_key: &str) -> JobResult {
    let path = AccountSession::path();
    let client = if matches!(job, AccountJob::SignIn | AccountJob::SignOut) {
        AccountClient::signed_out(DEFAULT_ACCOUNT_ORIGIN, path)
    } else {
        AccountClient::load()
    };
    let mut client = client.map_err(|e| (None, e.to_string()))?;
    if matches!(job, AccountJob::SignOut) {
        client.sign_out().map_err(|e| (None, e.to_string()))?;
        return Ok((
            None,
            None,
            None,
            "Signed out. Saved account tokens cleared.".into(),
        ));
    }
    let result = (|| -> anyhow::Result<(Option<String>, Option<String>, String)> {
        if matches!(job, AccountJob::SignIn) {
            client.sign_in(crate::external_url::open_external_url)?;
        }
        if client.session.is_none() {
            anyhow::bail!("Sign in to your Multibot account first.");
        }
        if matches!(job, AccountJob::UploadKey) {
            let deepgram = if local_deepgram_key.is_empty() {
                None
            } else {
                client.save_deepgram_key(local_deepgram_key)?;
                Some(local_deepgram_key.to_owned())
            };
            // Cohere is best effort: an older account server answers 404, and any
            // other failure only keeps the key local instead of failing the job.
            let cohere = if local_cohere_key.is_empty() {
                None
            } else {
                match client.save_cohere_key(local_cohere_key) {
                    Ok(true) => Some(local_cohere_key.to_owned()),
                    Ok(false) | Err(_) => None,
                }
            };
            let status = match (deepgram.is_some(), cohere.is_some()) {
                (true, true) => "Deepgram and Cohere keys saved to account",
                (true, false) if local_cohere_key.is_empty() => "Deepgram key saved to account",
                (true, false) => "Deepgram key saved to account. Cohere key saved locally.",
                (false, true) => "Cohere key saved to account",
                (false, false) if !local_cohere_key.is_empty() => {
                    "Account server does not support Cohere key sync yet; key saved locally."
                }
                (false, false) => "No voice key to save. Add one in Voice settings.",
            };
            return Ok((deepgram, cohere, status.into()));
        }
        let (deepgram, status) = match client.fetch_deepgram_key()? {
            Some(key) => (Some(key), "Deepgram key synced from account"),
            None if !local_deepgram_key.is_empty() => {
                client.save_deepgram_key(local_deepgram_key)?;
                (Some(local_deepgram_key.to_owned()), "Deepgram key saved to account")
            }
            None => (
                None,
                "No Deepgram key in account. Add one in Voice settings.",
            ),
        };
        // Best effort: a 404 or a transient error never fails a deepgram sync.
        let cohere = match client.fetch_cohere_key() {
            Ok(Some(key)) => Some(key),
            Ok(None) if !local_cohere_key.is_empty() => {
                match client.save_cohere_key(local_cohere_key) {
                    Ok(true) => Some(local_cohere_key.to_owned()),
                    Ok(false) | Err(_) => None,
                }
            }
            Ok(None) | Err(_) => None,
        };
        Ok((deepgram, cohere, status.into()))
    })();
    let email = client.session.as_ref().map(|s| {
        if s.email.is_empty() {
            "Multibot account".into()
        } else {
            s.email.clone()
        }
    });
    match result {
        Ok((deepgram_key, cohere_key, status)) => Ok((email, deepgram_key, cohere_key, status)),
        Err(error) => Err((email, error.to_string())),
    }
}
