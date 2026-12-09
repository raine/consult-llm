//! `consult-llm purge`: delete session files left behind by old consultations.
//!
//! Threads are selected from consult-llm's own history, so only sessions that
//! consult-llm created are ever touched. History rows are kept so usage and
//! cost stats survive.

mod agy_index;
mod locate;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use consult_llm_core::monitoring::{
    ActiveSnapshot, HISTORY_FILE, HistoryRecord, is_pid_alive, sessions_dir,
};

/// Backend names as recorded in history.
const BACKENDS: &[&str] = &[
    "agy",
    "api",
    "claude_cli",
    "codex_cli",
    "cursor_cli",
    "gemini_cli",
    "grok_cli",
    "opencode_cli",
    "pi_cli",
];

#[derive(clap::Args, Debug)]
pub struct PurgeArgs {
    /// Purge threads last used longer ago than this (e.g. 12h, 7d, 4w)
    #[arg(long = "older-than", default_value = "30d", value_parser = parse_age)]
    older_than: chrono::TimeDelta,
    /// Delete the files. Without this, only show what would be deleted.
    #[arg(long = "yes")]
    yes: bool,
    /// Only purge threads from this backend (repeatable)
    #[arg(long = "backend", value_parser = clap::builder::PossibleValuesParser::new(BACKENDS))]
    backends: Vec<String>,
}

fn parse_age(raw: &str) -> Result<chrono::TimeDelta, String> {
    let err = || format!("invalid duration '{raw}', expected a number followed by h, d, or w");
    let unit = raw.chars().last().ok_or_else(err)?;
    let n: i64 = raw[..raw.len() - unit.len_utf8()]
        .parse()
        .map_err(|_| err())?;
    let delta = match unit {
        'h' => chrono::TimeDelta::try_hours(n),
        'd' => chrono::TimeDelta::try_days(n),
        'w' => chrono::TimeDelta::try_weeks(n),
        _ => None,
    };
    delta
        .filter(|d| *d >= chrono::TimeDelta::zero())
        .ok_or_else(err)
}

#[derive(Debug, Clone, PartialEq)]
struct Target {
    id: String,
    backend: String,
    last_used: DateTime<Utc>,
    run_ids: Vec<String>,
}

struct Selection {
    targets: Vec<Target>,
    skipped_active: usize,
}

/// Pick threads whose newest history row is older than `cutoff`.
fn select_threads(
    history: &[HistoryRecord],
    cutoff: DateTime<Utc>,
    backends: &[String],
    active: &HashSet<String>,
) -> Selection {
    let mut by_id: HashMap<&str, Target> = HashMap::new();
    for record in history {
        let Some(id) = record.thread_id.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        let Ok(ts) = DateTime::parse_from_rfc3339(&record.ts) else {
            continue;
        };
        let ts = ts.with_timezone(&Utc);
        let target = by_id.entry(id).or_insert_with(|| Target {
            id: id.to_string(),
            backend: record.backend.clone(),
            last_used: ts,
            run_ids: Vec::new(),
        });
        if ts >= target.last_used {
            target.last_used = ts;
            target.backend = record.backend.clone();
        }
        target.run_ids.extend(record.run_id.clone());
    }

    let mut skipped_active = 0;
    let mut targets: Vec<Target> = by_id
        .into_values()
        .filter(|t| t.last_used < cutoff)
        .filter(|t| backends.is_empty() || backends.contains(&t.backend))
        .filter(|t| {
            let live = active.contains(&t.id);
            skipped_active += usize::from(live);
            !live
        })
        .collect();
    targets.sort_by(|a, b| (&a.backend, a.last_used).cmp(&(&b.backend, b.last_used)));
    Selection {
        targets,
        skipped_active,
    }
}

fn read_history(path: &Path) -> std::io::Result<Vec<HistoryRecord>> {
    let data = match std::fs::read_to_string(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(data
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Thread IDs of consultations that are still running.
fn active_thread_ids(active_dir: &Path) -> HashSet<String> {
    let Ok(entries) = std::fs::read_dir(active_dir) else {
        return HashSet::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<ActiveSnapshot>(&bytes).ok())
        .filter(|snap| is_pid_alive(snap.pid))
        .filter_map(|snap| snap.thread_id)
        .collect()
}

/// Env maps from config that can relocate a backend's session store.
fn configured_envs() -> Vec<BTreeMap<String, String>> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = dirs::home_dir();
    let paths = crate::config::discovery::discover(&cwd, home.as_deref());
    let Ok(layered) = crate::config::loader::LayeredEnv::load(&paths) else {
        return Vec::new();
    };
    let mut envs: Vec<_> = layered
        .cli_profiles()
        .into_values()
        .map(|profile| profile.env)
        .collect();
    if let Ok((config, _)) = crate::config::init_config() {
        envs.extend(config.iter_providers().map(|(_, p)| p.env.clone()));
    }
    envs
}

struct PlannedThread {
    target: Target,
    paths: Vec<PathBuf>,
    /// Antigravity index databases that still reference this thread.
    index_dbs: Vec<PathBuf>,
    bytes: u64,
}

fn plan(
    targets: Vec<Target>,
    state_dir: &Path,
    home: Option<&Path>,
    envs: &[BTreeMap<String, String>],
) -> Vec<PlannedThread> {
    let mut found = locate::Found::new();
    let mut indexed: HashMap<String, Vec<PathBuf>> = HashMap::new();

    let mut by_backend: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
    for t in &targets {
        by_backend.entry(&t.backend).or_default().insert(&t.id);
    }
    for (backend, ids) in &by_backend {
        for root in locate::store_roots(backend, home, envs) {
            locate::locate_backend(backend, &root, ids, &mut found);
            let db = root.join(agy_index::DB_FILE);
            if *backend != "agy" || !db.exists() {
                continue;
            }
            match agy_index::indexed_ids(&db, ids) {
                Ok(hits) => {
                    for id in hits {
                        indexed.entry(id).or_default().push(db.clone());
                    }
                }
                Err(e) => eprintln!("warning: skipping {}: {e}", db.display()),
            }
        }
    }

    targets
        .into_iter()
        .filter_map(|target| {
            let mut paths = found.remove(&target.id).unwrap_or_default();
            locate::locate_own_state(state_dir, &target.id, &target.run_ids, &mut paths);
            let index_dbs = indexed.remove(&target.id).unwrap_or_default();
            if paths.is_empty() && index_dbs.is_empty() {
                return None;
            }
            let bytes = paths.iter().map(|p| locate::path_size(p)).sum();
            Some(PlannedThread {
                target,
                paths,
                index_dbs,
                bytes,
            })
        })
        .collect()
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn print_summary(planned: &[PlannedThread]) {
    let mut rows: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for p in planned {
        let row = rows.entry(&p.target.backend).or_default();
        row.0 += 1;
        row.1 += p.bytes;
    }
    println!("  {:<14} {:>8} {:>10}", "backend", "threads", "size");
    for (backend, (threads, bytes)) in &rows {
        println!("  {backend:<14} {threads:>8} {:>10}", format_bytes(*bytes));
    }
    let total: u64 = planned.iter().map(|p| p.bytes).sum();
    println!(
        "  {:<14} {:>8} {:>10}",
        "total",
        planned.len(),
        format_bytes(total)
    );
}

/// Delete planned artifacts. Returns the number of failures.
fn execute(planned: &[PlannedThread]) -> usize {
    let mut failures = 0;
    for p in planned {
        for path in &p.paths {
            if let Err(e) = locate::remove_path(path) {
                eprintln!("warning: failed to delete {}: {e}", path.display());
                failures += 1;
            }
        }
    }

    let mut by_db: BTreeMap<&Path, Vec<&str>> = BTreeMap::new();
    for p in planned {
        for db in &p.index_dbs {
            by_db.entry(db).or_default().push(&p.target.id);
        }
    }
    for (db, ids) in by_db {
        match agy_index::delete_ids(db, &ids) {
            Ok(()) => {}
            Err(e @ agy_index::IndexError::Schema(_)) => {
                eprintln!("warning: skipping {}: {e}", db.display());
            }
            Err(e) => {
                eprintln!("warning: failed to update {}: {e}", db.display());
                failures += 1;
            }
        }
    }
    failures
}

pub fn run(args: PurgeArgs) -> anyhow::Result<()> {
    let sessions = sessions_dir();
    let history = read_history(&sessions.join(HISTORY_FILE))?;
    let cutoff = Utc::now() - args.older_than;
    let active = active_thread_ids(&sessions.join("active"));
    let selection = select_threads(&history, cutoff, &args.backends, &active);

    let state_dir = consult_llm_core::paths::state_home().join("consult-llm");
    let home = dirs::home_dir();
    let planned = plan(
        selection.targets,
        &state_dir,
        home.as_deref(),
        &configured_envs(),
    );

    if selection.skipped_active > 0 {
        println!(
            "Skipping {} thread(s) with a running consultation.",
            selection.skipped_active
        );
    }
    if planned.is_empty() {
        println!(
            "Nothing to purge: no thread files last used before {}.",
            cutoff.format("%Y-%m-%d")
        );
        return Ok(());
    }

    println!(
        "Threads last used before {}:\n",
        cutoff.format("%Y-%m-%d %H:%M UTC")
    );
    print_summary(&planned);

    if !args.yes {
        println!("\nPreview only. Run again with --yes to delete these files.");
        return Ok(());
    }

    let failures = execute(&planned);
    let total: u64 = planned.iter().map(|p| p.bytes).sum();
    println!(
        "\npurged {} threads ({}), {failures} failures",
        planned.len(),
        format_bytes(total)
    );
    if failures > 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(ts: &str, backend: &str, thread: &str, run: &str) -> HistoryRecord {
        serde_json::from_value(serde_json::json!({
            "ts": ts,
            "run_id": run,
            "project": "p",
            "model": "m",
            "backend": backend,
            "duration_ms": 1,
            "success": true,
            "thread_id": thread,
        }))
        .unwrap()
    }

    fn ids(selection: &Selection) -> Vec<&str> {
        let mut ids: Vec<&str> = selection.targets.iter().map(|t| t.id.as_str()).collect();
        ids.sort();
        ids
    }

    #[test]
    fn parse_age_accepts_units() {
        assert_eq!(parse_age("30d").unwrap(), chrono::TimeDelta::days(30));
        assert_eq!(parse_age("12h").unwrap(), chrono::TimeDelta::hours(12));
        assert_eq!(parse_age("2w").unwrap(), chrono::TimeDelta::weeks(2));
        assert!(parse_age("30").is_err());
        assert!(parse_age("d").is_err());
        assert!(parse_age("-1d").is_err());
        assert!(parse_age("").is_err());
    }

    #[test]
    fn selection_uses_newest_row_per_thread() {
        let history = vec![
            record("2026-01-01T00:00:00Z", "codex_cli", "old", "r1"),
            record("2026-01-01T00:00:00Z", "codex_cli", "resumed", "r2"),
            record("2026-06-01T00:00:00Z", "codex_cli", "resumed", "r3"),
            record("2026-02-01T00:00:00Z", "codex_cli", "old", "r4"),
        ];
        let cutoff = "2026-03-01T00:00:00Z".parse().unwrap();
        let selection = select_threads(&history, cutoff, &[], &HashSet::new());
        assert_eq!(ids(&selection), vec!["old"]);
        assert_eq!(selection.targets[0].run_ids, vec!["r1", "r4"]);
    }

    #[test]
    fn selection_filters_backend_and_skips_active() {
        let history = vec![
            record("2026-01-01T00:00:00Z", "codex_cli", "codex", "r1"),
            record("2026-01-01T00:00:00Z", "agy", "agy", "r2"),
            record("2026-01-01T00:00:00Z", "agy", "busy", "r3"),
        ];
        let cutoff = "2026-03-01T00:00:00Z".parse().unwrap();
        let active = HashSet::from(["busy".to_string()]);

        let selection = select_threads(&history, cutoff, &["agy".to_string()], &active);
        assert_eq!(ids(&selection), vec!["agy"]);
        assert_eq!(selection.skipped_active, 1);

        let selection = select_threads(&history, cutoff, &[], &HashSet::new());
        assert_eq!(ids(&selection), vec!["agy", "busy", "codex"]);
    }
}
