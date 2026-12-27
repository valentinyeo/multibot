//! Other laptops, shown as normal hosts. A connected server announces the laptops whose bridge is
//! registered with it, and this app opens one session with each through that server.

use super::*;
use multibot_core::SshHostConfig;
use multibot_core::daemon_client::validate_bridge_machine_name;
use multibot_proto::{BridgeMachineInfo, normalize_machine_name};
use std::collections::BTreeMap;

/// Picks the server to reach each announced laptop through: `machine -> (server label, server)`.
///
/// Leaves out this computer, which is already `This PC`, and any name a configured host has. A
/// laptop several servers announce gets one entry. It keeps the server in `current_via` while that
/// one still announces it, so a live session is not reopened for nothing.
pub(crate) fn reconcile_bridge_targets(
    vps_bridge_machines: &HashMap<String, Vec<BridgeMachineInfo>>,
    connected_vps_targets: &HashMap<String, SshHostConfig>,
    local_machine: &str,
    configured_host_names: &HashSet<String>,
    current_via: &HashMap<String, SshHostConfig>,
) -> BTreeMap<String, (String, SshHostConfig)> {
    let mut taken: HashSet<String> = configured_host_names
        .iter()
        .map(|name| normalize_machine_name(name))
        .collect();
    taken.insert(normalize_machine_name(local_machine));
    taken.insert("localhost".into());

    let servers: BTreeMap<_, _> = connected_vps_targets.iter().collect();
    let mut targets = BTreeMap::new();
    for (label, server) in servers {
        for info in vps_bridge_machines.get(label).into_iter().flatten() {
            let Ok(machine) = validate_bridge_machine_name(&info.machine) else {
                continue;
            };
            if taken.contains(&machine) {
                continue;
            }
            let via = (label.clone(), server.clone());
            if current_via.get(&machine) == Some(server) {
                targets.insert(machine, via);
            } else {
                targets.entry(machine).or_insert(via);
            }
        }
    }
    targets
}

impl SharedAppStore {
    /// The laptops to be connected to right now, from what the connected servers announce.
    fn bridge_targets(&self) -> BTreeMap<String, (String, SshHostConfig)> {
        let mut servers = HashMap::new();
        let mut current_via = HashMap::new();
        let mut configured: HashSet<String> = self
            .settings
            .ssh_hosts
            .iter()
            .map(|host| host.name.clone())
            .collect();
        for (label, entry) in &self.host_connections {
            if let DaemonTarget::SshBridge { via_host, .. } = &entry.target {
                current_via.insert(label.clone(), via_host.clone());
                continue;
            }
            configured.insert(label.clone());
            if entry.connected
                && let DaemonTarget::RemoteSsh { host, .. } = &entry.target
            {
                servers.insert(label.clone(), host.clone());
            }
        }
        reconcile_bridge_targets(
            &self.vps_bridge_machines,
            &servers,
            &multibot_proto::local_machine_name(),
            &configured,
            &current_via,
        )
    }

    pub(crate) fn bridge_announced(&self, machine: &str) -> bool {
        self.bridge_targets().contains_key(machine)
    }

    /// Forgets a laptop that no server announces anymore. Prompts waiting in the outbox stay, and
    /// go out when the laptop returns.
    pub(crate) fn remove_bridge_host(&mut self, machine: &str) {
        let Some(entry) = self.host_connections.remove(machine) else {
            return;
        };
        // The laptop's next entry counts on from here, so late events of this one do not match it.
        self.connection_gen = self.connection_gen.max(entry.connection_gen);
        if let Ok(mut shared) = self.shared_chat_outbox.lock() {
            shared.outbox.clear_dispatch_for_host(machine);
        }
        self.clear_host_permissions(machine);
        self.clear_host_rooms(machine);
        self.repo_favicon_requests
            .retain(|_, request| request.host != machine);
        let history_prefix = format!("{}:{machine}", machine.len());
        self.pending_older_page_before
            .retain(|key, _| !key.starts_with(&history_prefix));
        self.rebuild_merged_sessions();
        self.refresh_connection_summary();
        self.bump_revision();
    }
}

impl MultibotView {
    /// Connects to laptops that are newly announced or moved to another server, and drops the ones
    /// that are gone.
    pub(crate) fn sync_bridged_laptops(runtime: &Arc<tokio::runtime::Runtime>, cx: &mut App) {
        let store = cx.global_mut::<SharedAppStore>();
        let wanted = store.bridge_targets();
        let gone: Vec<String> = store
            .host_connections
            .iter()
            .filter(|(label, entry)| entry.is_bridge() && !wanted.contains_key(*label))
            .map(|(label, _)| label.clone())
            .collect();
        for machine in gone {
            crate::crash_capture::disconnected(&machine);
            store.remove_bridge_host(&machine);
        }

        let mut to_connect = Vec::new();
        for (machine, (_, via_host)) in wanted {
            let target = DaemonTarget::SshBridge {
                via_host,
                machine: machine.clone(),
            };
            match store.host_connections.get_mut(&machine) {
                Some(entry) if entry.manually_disconnected => entry.target = target,
                // Connected or connecting. An entry that waits for its retry connects now.
                Some(entry) if entry.target == target && entry.shutdown_tx.is_some() => {}
                _ => to_connect.push((machine, target)),
            }
        }
        for (machine, target) in to_connect {
            Self::connect_host_on_app(runtime.clone(), machine, target, true, cx);
        }
    }
}
