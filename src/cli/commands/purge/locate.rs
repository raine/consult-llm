//! Locate the on-disk artifacts that belong to consult-llm threads.
//!
//! Every locator matches file names against an explicit set of thread IDs, so
//! sessions that consult-llm did not create are never selected.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Artifacts found per thread ID.
pub type Found = HashMap<String, Vec<PathBuf>>;

/// Where a CLI backend keeps its session store: an optional env var that
/// relocates it and the default path relative to `$HOME`.
fn store_spec(backend: &str) -> Option<(Option<&'static str>, &'static str)> {
    Some(match backend {
        "claude_cli" => (Some("CLAUDE_CONFIG_DIR"), ".claude"),
        "codex_cli" => (Some("CODEX_HOME"), ".codex"),
        "agy" => (None, ".gemini/antigravity-cli"),
        "cursor_cli" => (None, ".cursor"),
        "grok_cli" => (Some("GROK_HOME"), ".grok"),
        "pi_cli" => (Some("PI_CODING_AGENT_DIR"), ".pi/agent"),
        _ => return None,
    })
}

/// Store roots to search for a backend: the default root, the root from the
/// process env, and every root set by a configured env map. History does not
/// record which profile ran a thread, so all candidates are searched.
pub fn store_roots(
    backend: &str,
    home: Option<&Path>,
    configured_envs: &[BTreeMap<String, String>],
) -> Vec<PathBuf> {
    let Some((env_var, default)) = store_spec(backend) else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = home.map(|h| h.join(default)).into_iter().collect();
    if let Some(var) = env_var {
        roots.extend(std::env::var_os(var).map(PathBuf::from));
        roots.extend(
            configured_envs
                .iter()
                .filter_map(|env| env.get(var))
                .map(PathBuf::from),
        );
    }
    let mut seen = HashSet::new();
    roots
        .into_iter()
        .filter(|r| r.is_absolute())
        .filter(|r| seen.insert(std::fs::canonicalize(r).unwrap_or_else(|_| r.clone())))
        .collect()
}

/// Find backend session artifacts for `ids` under one store root.
pub fn locate_backend(backend: &str, root: &Path, ids: &HashSet<&str>, out: &mut Found) {
    match backend {
        "claude_cli" => {
            for project in subdirs(&root.join("projects")) {
                scan(&project, ids, out, |name| {
                    Some(name.strip_suffix(".jsonl").unwrap_or(name))
                });
            }
        }
        "codex_cli" => {
            for dir in ["sessions", "archived_sessions"] {
                walk_files(&root.join(dir), 4, &mut |path, name| {
                    if let Some(id) = codex_rollout_id(name).filter(|id| ids.contains(id)) {
                        push(out, id, path);
                    }
                });
            }
        }
        "agy" => {
            scan(&root.join("conversations"), ids, out, |name| {
                name.split_once(".db").map(|(id, _)| id)
            });
            scan(&root.join("brain"), ids, out, whole_name);
            scan(&root.join("presence"), ids, out, |name| {
                name.strip_suffix(".lock")
            });
            scan(&root.join("annotations"), ids, out, |name| {
                name.strip_suffix(".pbtxt")
            });
        }
        "cursor_cli" => {
            for chat in subdirs(&root.join("chats")) {
                scan(&chat, ids, out, whole_name);
            }
            for project in subdirs(&root.join("projects")) {
                scan(&project.join("agent-transcripts"), ids, out, whole_name);
            }
        }
        "grok_cli" => {
            for cwd in subdirs(&root.join("sessions")) {
                scan(&cwd, ids, out, whole_name);
            }
        }
        "pi_cli" => {
            for cwd in subdirs(&root.join("sessions")) {
                scan(&cwd, ids, out, |name| {
                    name.strip_suffix(".jsonl")
                        .and_then(|stem| stem.rsplit_once('_'))
                        .map(|(_, id)| id)
                });
            }
        }
        _ => {}
    }
}

/// Find consult-llm's own per-thread state under `state_dir`
/// (`$XDG_STATE_HOME/consult-llm`).
pub fn locate_own_state(
    state_dir: &Path,
    thread_id: &str,
    run_ids: &[String],
    out: &mut Vec<PathBuf>,
) {
    let runs = state_dir.join("sessions/runs");
    let threads = state_dir.join("threads");
    let opencode = state_dir.join("opencode-db");
    let mut candidates: Vec<PathBuf> = run_ids
        .iter()
        .flat_map(|run| {
            [
                runs.join(format!("{run}.meta.json")),
                runs.join(format!("{run}.events.jsonl")),
            ]
        })
        .collect();
    candidates.push(threads.join(format!("{thread_id}.json")));
    candidates.push(threads.join(format!("{thread_id}.lock")));

    let mapping = opencode.join("threads").join(format!("{thread_id}.json"));
    if let Some(db) = opencode_db_path(&mapping)
        && db.parent() == Some(opencode.join("db").as_path())
    {
        let name = db.file_name().unwrap_or_default().to_string_lossy();
        for suffix in ["", "-wal", "-shm"] {
            candidates.push(db.with_file_name(format!("{name}{suffix}")));
        }
    }
    candidates.push(mapping);

    out.extend(
        candidates
            .into_iter()
            .filter(|p| std::fs::symlink_metadata(p).is_ok()),
    );
}

/// Extract the thread ID from `rollout-<timestamp>-<uuid>.jsonl`.
fn codex_rollout_id(name: &str) -> Option<&str> {
    const UUID_LEN: usize = 36;
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let split = stem.len().checked_sub(UUID_LEN + 1)?;
    let (prefix, id) = stem.split_at_checked(split + 1)?;
    prefix.ends_with('-').then_some(id)
}

fn opencode_db_path(mapping: &Path) -> Option<PathBuf> {
    let data = std::fs::read_to_string(mapping).ok()?;
    let value: serde_json::Value = serde_json::from_str(&data).ok()?;
    value.get("db_path")?.as_str().map(PathBuf::from)
}

/// Total bytes under `path`, without following symlinks.
pub fn path_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| path_size(&entry.path()))
                .sum()
        })
        .unwrap_or(0)
}

/// Delete a file, symlink, or directory tree without following symlinks.
pub fn remove_path(path: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn push(out: &mut Found, id: &str, path: PathBuf) {
    out.entry(id.to_string()).or_default().push(path);
}

/// Match each entry of `dir` against `ids` using the ID extracted by `id_of`.
fn scan(dir: &Path, ids: &HashSet<&str>, out: &mut Found, id_of: impl Fn(&str) -> Option<&str>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(id) = id_of(name).filter(|id| ids.contains(id)) {
            push(out, id, entry.path());
        }
    }
}

fn whole_name(name: &str) -> Option<&str> {
    Some(name)
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

fn walk_files(dir: &Path, depth: usize, f: &mut impl FnMut(PathBuf, &str)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if depth > 0 {
                walk_files(&entry.path(), depth - 1, f);
            }
        } else if let Some(name) = entry.file_name().to_str() {
            f(entry.path(), name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn codex_locator_matches_only_target_rollouts() {
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp.path().join("sessions/2026/12/09");
        let target =
            day.join("rollout-2026-12-09T22-57-12-01a25c98-8fa0-7341-888e-79c24e210b48.jsonl");
        let decoy =
            day.join("rollout-2026-12-09T22-58-00-01a25c98-0000-0000-0000-000000000000.jsonl");
        touch(&target);
        touch(&decoy);

        let ids: HashSet<&str> = ["01a25c98-8fa0-7341-888e-79c24e210b48"].into();
        let mut found = Found::new();
        locate_backend("codex_cli", tmp.path(), &ids, &mut found);

        assert_eq!(
            found.get("01a25c98-8fa0-7341-888e-79c24e210b48"),
            Some(&vec![target.clone()])
        );
        for path in found.values().flatten() {
            remove_path(path).unwrap();
        }
        assert!(!target.exists());
        assert!(decoy.exists());
    }

    #[test]
    fn agy_locator_finds_conversation_files() {
        let tmp = tempfile::tempdir().unwrap();
        let id = "5bb4f0c1-ff82-4af5-8416-d7b6a662cb08";
        let root = tmp.path();
        touch(&root.join(format!("conversations/{id}.db")));
        touch(&root.join(format!("conversations/{id}.db-wal")));
        touch(&root.join(format!("brain/{id}/scratch/notes.md")));
        touch(&root.join(format!("presence/{id}.lock")));
        touch(&root.join(format!("annotations/{id}.pbtxt")));
        touch(&root.join("conversations/other.db"));

        let ids: HashSet<&str> = [id].into();
        let mut found = Found::new();
        locate_backend("agy", root, &ids, &mut found);

        assert_eq!(found.len(), 1);
        assert_eq!(found[id].len(), 5);
    }

    #[test]
    fn own_state_includes_opencode_db_only_inside_state_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        let inside = state.join("opencode-db/db/abc.db");
        touch(&inside);
        touch(&state.join("opencode-db/db/abc.db-wal"));
        std::fs::create_dir_all(state.join("opencode-db/threads")).unwrap();
        std::fs::write(
            state.join("opencode-db/threads/ses_in.json"),
            format!(
                r#"{{"thread_id":"ses_in","db_path":"{}"}}"#,
                inside.display()
            ),
        )
        .unwrap();
        let outside = tmp.path().join("elsewhere/opencode.db");
        touch(&outside);
        std::fs::write(
            state.join("opencode-db/threads/ses_out.json"),
            format!(
                r#"{{"thread_id":"ses_out","db_path":"{}"}}"#,
                outside.display()
            ),
        )
        .unwrap();
        touch(&state.join("sessions/runs/r1.meta.json"));

        let mut found = Vec::new();
        locate_own_state(state, "ses_in", &["r1".to_string()], &mut found);
        assert_eq!(found.len(), 4);

        let mut found = Vec::new();
        locate_own_state(state, "ses_out", &[], &mut found);
        assert_eq!(found, vec![state.join("opencode-db/threads/ses_out.json")]);
    }
}
