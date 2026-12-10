use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

/// Resolve persisted titles without rereading growing Claude transcripts on
/// every poll. Only transcripts belonging to live Claude sessions are opened.
#[derive(Default)]
pub struct SessionNameScanner {
    transcripts: HashMap<PathBuf, TranscriptTitles>,
}

#[derive(Default)]
struct TranscriptTitles {
    offset: u64,
    generated: Option<String>,
    custom: Option<String>,
}

impl SessionNameScanner {
    pub fn scan(&mut self) -> HashMap<String, String> {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return HashMap::new();
        };
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let pane_dirs = crate::tmux::run_tmux(&[
            "list-panes",
            "-a",
            "-F",
            &format!("#{{{}}}", crate::tmux::PANE_CLAUDE_CONFIG_DIR),
        ])
        .unwrap_or_default();
        let claude_homes = claude_homes(&home, &pane_dirs);
        let opencode_db = std::env::var_os("XDG_DATA_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"))
            .join("opencode")
            .join("opencode.db");
        let agy_db = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("conversation_summaries.db");
        self.scan_paths(&claude_homes, &codex_home, &opencode_db, &agy_db)
    }

    fn scan_paths(
        &mut self,
        claude_homes: &[PathBuf],
        codex_home: &Path,
        opencode_db: &Path,
        agy_db: &Path,
    ) -> HashMap<String, String> {
        let mut names = HashMap::new();
        let mut live_sessions = HashSet::new();
        let session_files = claude_homes
            .iter()
            .flat_map(|home| entries(&home.join("sessions")));
        for path in session_files {
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(value) = read_json(&path) else {
                continue;
            };
            let Some(id) = text(&value, "sessionId") else {
                continue;
            };
            live_sessions.insert(id.clone());
            if let Some(name) = text(&value, "name") {
                names.insert(id, name);
            }
        }

        let mut seen = HashSet::new();
        let projects = claude_homes
            .iter()
            .flat_map(|home| entries(&home.join("projects")));
        for project in projects {
            for path in entries(&project) {
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !live_sessions.contains(id) {
                    continue;
                }
                seen.insert(path.clone());
                let titles = self.transcripts.entry(path.clone()).or_default();
                titles.refresh(&path, id);
                // Explicit renames win over generated titles; live-session
                // names remain the fallback before a title is generated.
                if let Some(title) = titles.custom.as_ref().or(titles.generated.as_ref()) {
                    names.insert(id.to_owned(), title.clone());
                }
            }
        }
        self.transcripts.retain(|path, _| seen.contains(path));

        // The index is append-only: the last valid name for an ID wins.
        if let Ok(file) = File::open(codex_home.join("session_index.jsonl")) {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let (Some(id), Some(title)) = (text(&value, "id"), text(&value, "thread_name")) {
                    names.insert(id, title);
                }
            }
        }
        names.extend(opencode_titles(opencode_db));
        names.extend(agy_titles(agy_db));
        names
    }
}

/// Read persisted agy (Antigravity CLI) conversation titles from
/// `~/.gemini/antigravity-cli/conversation_summaries.db`. Opened read-only with
/// a short busy timeout; a missing, locked, or unexpected database yields no
/// titles rather than an error.
fn agy_titles(db: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    if !db.is_file() {
        return titles;
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return titles;
    };
    let _ = conn.busy_timeout(Duration::from_millis(250));
    let Ok(mut stmt) =
        conn.prepare("SELECT conversation_id, title FROM conversation_summaries WHERE title != ''")
    else {
        return titles;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) else {
        return titles;
    };
    for (id, title) in rows.map_while(Result::ok) {
        if let Some(title) = clean(&title) {
            titles.insert(id, title);
        }
    }
    titles
}

/// Read persisted OpenCode session titles. The database is opened read-only
/// with a short busy timeout; a missing, locked, or unexpected database yields
/// no titles rather than an error.
fn opencode_titles(db: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    if !db.is_file() {
        return titles;
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return titles;
    };
    let _ = conn.busy_timeout(Duration::from_millis(250));
    let Ok(mut stmt) = conn.prepare("SELECT id, title FROM session") else {
        return titles;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) else {
        return titles;
    };
    for (id, title) in rows.map_while(Result::ok) {
        if let Some(title) = clean(&title)
            && !is_opencode_placeholder(&title)
        {
            titles.insert(id, title);
        }
    }
    titles
}

/// OpenCode names a session "New session - <ISO timestamp>" (or "Child
/// session - <ISO timestamp>" for subagents) until it generates a real title.
fn is_opencode_placeholder(title: &str) -> bool {
    ["New session - ", "Child session - "]
        .iter()
        .filter_map(|prefix| title.strip_prefix(prefix))
        .any(|rest| {
            let b = rest.as_bytes();
            b.len() >= 11
                && b[..4].iter().all(u8::is_ascii_digit)
                && b[4] == b'-'
                && b[10] == b'T'
                && rest.ends_with('Z')
        })
}

impl TranscriptTitles {
    fn refresh(&mut self, path: &Path, session_id: &str) {
        let Ok(mut file) = File::open(path) else {
            return;
        };
        let Ok(metadata) = file.metadata() else {
            return;
        };
        if metadata.len() < self.offset {
            *self = Self::default();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        loop {
            line.clear();
            let Ok(bytes) = reader.read_line(&mut line) else {
                break;
            };
            // Retry an incomplete last record on the next poll.
            if bytes == 0 || !line.ends_with('\n') {
                break;
            }
            self.offset += bytes as u64;
            // Avoid deserializing large conversation messages.
            if !line.contains("\"ai-title\"") && !line.contains("\"custom-title\"") {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if value.get("sessionId").and_then(Value::as_str) != Some(session_id) {
                continue;
            }
            match value.get("type").and_then(Value::as_str) {
                Some("ai-title") => {
                    if let Some(title) = text(&value, "aiTitle") {
                        self.generated = Some(title);
                    }
                }
                Some("custom-title") => {
                    if let Some(title) = text(&value, "customTitle") {
                        self.custom = Some(title);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The default `~/.claude` plus every custom `CLAUDE_CONFIG_DIR` that Claude
/// hooks recorded on a pane (one per line of `pane_dirs`), deduplicated.
fn claude_homes(home: &Path, pane_dirs: &str) -> Vec<PathBuf> {
    let mut homes = vec![home.join(".claude")];
    for dir in pane_dirs.lines().map(str::trim).filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        if !homes.contains(&dir) {
            homes.push(dir);
        }
    }
    homes
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_reader(File::open(path).ok()?).ok()
}

fn text(value: &Value, key: &str) -> Option<String> {
    clean(value.get(key)?.as_str()?)
}

fn clean(text: &str) -> Option<String> {
    // Titles may contain a whole prompt. Keep them on one terminal row and
    // remove control characters before the renderer truncates to its width.
    let cleaned = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| !c.is_control()).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests;
