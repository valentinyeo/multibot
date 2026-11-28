use super::*;

#[test]
fn forbidden_duration_matcher_covers_all_regex_branches_without_false_positives() {
    let should_match = [
        "Restarts in 5 seconds",
        "Only 1 second",
        "Done in 3 secs",
        "About 2 sec",
        "Wait 2 minutes",
        "Under a minute",
        "Takes 1 min",
        "Around 5 mins",
        "Takes a moment",
        "It will take a bit",
        "Ready in a few moments",
        "Ready in a\x0bfew moments",
        "a\x0bfew",
        "ETA: soon",
        "eta unknown",
        "~5s restart",
        "~ 12 s",
        "~30S",
        "Downloads in ~2m",
        "Startup in 5min or 30s",
        "Finishes in 4 m",
    ];
    for s in should_match {
        assert!(
            contains_forbidden_duration_wording(s),
            "expected forbidden duration match on: {s:?}"
        );
    }

    let should_not_match = [
        "v0.1.5 is ready",
        "Update & Restart",
        "Downloading v0.1.5",
        "42%",
        "Verifying v0.1.5",
        "Checking package integrity",
        "Update failed",
        "Could not complete update.",
        "Retry",
        "Dismiss",
        "Later",
        "Show more",
        "Show less",
        "Update: Check for Updates",
        "Update: Download & Relaunch",
        "Update: Relaunch to v0.1.5",
        "Update: Up to date (v0.1.0)",
        "Restart Multi Bot",
        "Changelog",
        "Details and metadata", // contains "eta" inside word, NOT a word boundary
        "Minimal dark UI",      // contains "min" inside word, NOT a word boundary
        "Secondary actions",    // contains "sec" inside word, NOT a word boundary
        "~50% complete",        // not ~Ns
    ];
    for s in should_not_match {
        assert!(
            !contains_forbidden_duration_wording(s),
            "unexpected false positive on: {s:?}"
        );
    }
}

#[test]
fn zero_time_or_duration_wording_across_all_states_palette_and_notices() {
    let all_states = vec![
        UpdateState::Idle,
        UpdateState::Checking,
        UpdateState::UpToDate,
        UpdateState::Available(sample_release(
            "0.1.5",
            vec!["Note 1", "Note 2", "Note 3", "Note 4"],
        )),
        UpdateState::Downloading {
            version: "0.1.5".into(),
            bytes_done: 420,
            bytes_total: Some(1000),
        },
        UpdateState::Downloading {
            version: "0.1.5".into(),
            bytes_done: 420,
            bytes_total: None,
        },
        UpdateState::Verifying {
            version: "0.1.5".into(),
        },
        UpdateState::ReadyToRestart(sample_staged(
            "0.1.5",
            vec!["Note 1", "Note 2", "Note 3", "Note 4"],
        )),
        UpdateState::Applying {
            version: "0.1.5".into(),
        },
        UpdateState::Error {
            message: String::new(),
            retryable: true,
        },
        UpdateState::Error {
            message: "Could not verify archive checksum.".into(),
            retryable: false,
        },
    ];

    for state in all_states {
        for expanded in [false, true] {
            let ui = UpdateUiState {
                state: state.clone(),
                notes_expanded: expanded,
                ..Default::default()
            };
            for s in ui.formatted_card_strings() {
                assert!(
                    !contains_forbidden_duration_wording(&s),
                    "forbidden duration wording in card copy: {s:?}"
                );
            }
            for entry in ui.palette_entries("0.1.0") {
                assert!(
                    !contains_forbidden_duration_wording(&entry.label),
                    "forbidden duration wording in palette label: {:?}",
                    entry.label
                );
                assert!(!contains_forbidden_duration_wording(entry.category));
            }
        }
    }

    // Also check all static notice templates used by MultibotView handlers.
    for notice in [
        "Checking for updates...",
        "Downloading Multibot v0.1.5...",
        "Restarting to apply v0.1.5...",
        "Multibot v0.1.0 is up to date.",
        "Restarting Multi Bot...",
    ] {
        assert!(
            !contains_forbidden_duration_wording(notice),
            "forbidden duration wording in notice: {notice:?}"
        );
    }
}

#[test]
fn card_visibility_matrix_sidebar_modes_and_semver_dismissal() {
    let mut ui = UpdateUiState::default();
    assert!(!ui.is_card_visible(SidebarMode::Open, true, None));

    ui.set_update_state(UpdateState::Checking);
    assert!(!ui.is_card_visible(SidebarMode::Open, true, None));

    ui.set_update_state(UpdateState::UpToDate);
    assert!(!ui.is_card_visible(SidebarMode::Open, true, None));

    ui.set_update_state(UpdateState::Available(sample_release(
        "0.1.5",
        vec!["Fast"],
    )));
    assert!(ui.is_card_visible(SidebarMode::Open, true, None));
    assert!(!ui.is_card_visible(SidebarMode::Collapsed, true, None));
    assert!(!ui.is_card_visible(SidebarMode::Hidden, true, None));
    assert!(!ui.is_card_visible(SidebarMode::Open, false, None));

    // Dismissed for 0.1.5 hides 0.1.5 and older 0.1.4, but re-shows for strictly newer 0.1.6.
    assert!(!ui.is_card_visible(SidebarMode::Open, true, Some("0.1.5")));
    assert!(!ui.is_card_visible(SidebarMode::Open, true, Some("0.1.6")));
    assert!(ui.is_card_visible(SidebarMode::Open, true, Some("0.1.4")));

    ui.set_update_state(UpdateState::Available(sample_release(
        "0.1.6",
        vec!["Newer"],
    )));
    assert!(ui.is_card_visible(SidebarMode::Open, true, Some("0.1.5")));

    // Downloading / Verifying stay visible when sidebar is Open.
    ui.set_update_state(UpdateState::Downloading {
        version: "0.1.6".into(),
        bytes_done: 10,
        bytes_total: Some(100),
    });
    assert!(ui.is_card_visible(SidebarMode::Open, true, Some("0.1.6")));

    ui.set_update_state(UpdateState::Verifying {
        version: "0.1.6".into(),
    });
    assert!(ui.is_card_visible(SidebarMode::Open, true, Some("0.1.6")));

    ui.set_update_state(UpdateState::Applying {
        version: "0.1.6".into(),
    });
    assert!(ui.is_card_visible(SidebarMode::Open, true, None));
    assert_eq!(ui.formatted_card_strings()[0], "Installing & restarting...");
}

#[test]
fn notes_collapse_at_three_and_toggle_expand() {
    let notes: Vec<String> = (1..=5).map(|i| format!("Improvement {i}")).collect();
    let mut ui = UpdateUiState::default();
    assert!(UpdateUiState::has_more_notes(&notes));
    assert_eq!(ui.visible_notes(&notes).len(), MAX_COLLAPSED_NOTES);

    ui.toggle_notes_expanded();
    assert_eq!(ui.visible_notes(&notes).len(), 5);

    ui.toggle_notes_expanded();
    assert_eq!(ui.visible_notes(&notes).len(), MAX_COLLAPSED_NOTES);

    let short: Vec<String> = vec!["One".into(), "Two".into(), "Three".into()];
    assert!(!UpdateUiState::has_more_notes(&short));
    assert_eq!(ui.visible_notes(&short).len(), 3);
}

#[test]
fn set_update_state_suppresses_redundant_redraws() {
    let mut ui = UpdateUiState::default();
    assert!(!ui.set_update_state(UpdateState::Idle));
    assert!(ui.set_update_state(UpdateState::UpToDate));
    assert!(!ui.set_update_state(UpdateState::UpToDate));

    let rel = sample_release("0.2.0", vec!["Feature A"]);
    assert!(ui.set_update_state(UpdateState::Available(rel.clone())));
    assert!(!ui.set_update_state(UpdateState::Available(rel)));
}

#[test]
fn download_progress_clamps_and_handles_edge_cases() {
    assert_eq!(UpdateUiState::download_progress(0, None), None);
    assert_eq!(UpdateUiState::download_progress(50, Some(0)), None);
    assert_eq!(
        UpdateUiState::download_progress(0, Some(100)),
        Some((0.0, 0))
    );
    assert_eq!(
        UpdateUiState::download_progress(50, Some(100)),
        Some((0.5, 50))
    );
    assert_eq!(
        UpdateUiState::download_progress(250, Some(100)),
        Some((1.0, 100))
    );
    // Large u64 values do not overflow u128 multiplication.
    assert_eq!(
        UpdateUiState::download_progress(u64::MAX / 2, Some(u64::MAX)),
        Some((0.5, 49))
    );
}

#[test]
fn palette_commands_reflect_every_update_state() {
    let mut ui = UpdateUiState::default();
    assert_eq!(ui.palette_entries("0.1.0").len(), 4);
    assert_eq!(
        ui.palette_entries("0.1.0")[1].label,
        "Update: Up to date (v0.1.0)"
    );

    ui.set_update_state(UpdateState::Available(sample_release("0.2.0", vec![])));
    assert_eq!(
        ui.palette_entries("0.1.0")[1].label,
        "Update: Download & Relaunch"
    );

    ui.set_update_state(UpdateState::ReadyToRestart(sample_staged("0.2.0", vec![])));
    assert_eq!(
        ui.palette_entries("0.1.0")[1].label,
        "Update: Relaunch to v0.2.0"
    );

    ui.set_update_state(UpdateState::Downloading {
        version: "0.2.0".into(),
        bytes_done: 75,
        bytes_total: Some(100),
    });
    assert_eq!(
        ui.palette_entries("0.1.0")[1].label,
        "Update: Downloading v0.2.0 (75%)"
    );

    ui.set_update_state(UpdateState::Verifying {
        version: "0.2.0".into(),
    });
    assert_eq!(
        ui.palette_entries("0.1.0")[1].label,
        "Update: Verifying v0.2.0"
    );

    ui.set_update_state(UpdateState::Error {
        message: "Network error".into(),
        retryable: true,
    });
    assert_eq!(ui.palette_entries("0.1.0")[1].label, "Update: Retry Update");
}

// ---------------------------------------------------------------------
