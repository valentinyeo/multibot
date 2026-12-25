//! Sorts, filters and bounds the process list. Pure, so it is tested on every platform.

use serde::{Deserialize, Serialize};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct ProcessRow {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    /// Absent for processes the daemon's user may not inspect.
    pub cpu_seconds: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PsSort {
    Memory,
    Cpu,
    Name,
}

impl PsSort {
    pub fn parse(sort: Option<&str>) -> Result<Self, String> {
        match sort {
            None | Some("memory") => Ok(Self::Memory),
            Some("cpu") => Ok(Self::Cpu),
            Some("name") => Ok(Self::Name),
            Some(other) => Err(format!(
                "Unknown process sort \"{other}\". Use memory, cpu or name"
            )),
        }
    }
}

/// `name` matches any part of the process name, ignoring case.
pub(super) fn select_processes(
    mut rows: Vec<ProcessRow>,
    sort: PsSort,
    limit: Option<usize>,
    name: Option<&str>,
) -> Vec<ProcessRow> {
    if let Some(name) = name {
        let name = name.to_lowercase();
        rows.retain(|row| row.name.to_lowercase().contains(&name));
    }
    match sort {
        PsSort::Memory => rows.sort_by_key(|row| std::cmp::Reverse(row.memory_bytes)),
        PsSort::Cpu => rows.sort_by(|a, b| {
            let cpu = |row: &ProcessRow| row.cpu_seconds.unwrap_or(0.0);
            cpu(b).total_cmp(&cpu(a))
        }),
        PsSort::Name => rows.sort_by_key(|row| row.name.to_lowercase()),
    }
    rows.truncate(limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, name: &str, memory_bytes: u64, cpu_seconds: Option<f64>) -> ProcessRow {
        ProcessRow {
            pid,
            name: name.into(),
            memory_bytes,
            cpu_seconds,
        }
    }

    fn pids(rows: &[ProcessRow]) -> Vec<u32> {
        rows.iter().map(|row| row.pid).collect()
    }

    #[test]
    fn sorts_by_memory_cpu_or_name() {
        let rows = vec![
            row(1, "beta", 10, Some(9.0)),
            row(2, "Alpha", 30, None),
            row(3, "gamma", 20, Some(1.0)),
        ];
        let sorted = |sort| {
            let sort = PsSort::parse(sort).unwrap();
            pids(&select_processes(rows.clone(), sort, None, None))
        };
        assert_eq!(sorted(None), [2, 3, 1]);
        assert_eq!(sorted(Some("memory")), [2, 3, 1]);
        assert_eq!(sorted(Some("cpu")), [1, 3, 2]);
        assert_eq!(sorted(Some("name")), [2, 1, 3]);
        assert!(PsSort::parse(Some("size")).is_err());
    }

    #[test]
    fn filters_by_name_and_bounds_the_list() {
        let rows: Vec<ProcessRow> = (0..300)
            .map(|pid| row(pid, "Multibot", u64::from(pid), None))
            .chain([row(999, "explorer", 1, None)])
            .collect();
        let count = |limit, name| {
            select_processes(rows.clone(), PsSort::Memory, limit, name).len()
        };
        assert_eq!(count(None, None), 20);
        assert_eq!(count(Some(5), None), 5);
        assert_eq!(count(Some(1_000), None), 200);
        assert_eq!(count(None, Some("EXPLORER")), 1);
        assert_eq!(count(None, Some("missing")), 0);
    }
}
