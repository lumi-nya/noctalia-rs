use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Returns the response file for one native host query.
#[must_use]
pub fn query_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir
        .join(".noctalia-rs")
        .join("query")
        .join(format!("{id}.json"))
}

fn try_parse(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn file_sig(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}
/// Waits for a valid response file, consuming it once parsed.
#[must_use]
pub fn read_response(path: &Path, timeout: Duration) -> Option<Value> {
    let start = Instant::now();
    read_response_with(
        path,
        timeout,
        || start.elapsed(),
        |polls| {
            if polls < 8 {
                thread::yield_now();
            } else {
                thread::sleep(Duration::from_micros(50));
            }
        },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the injected elapsed clock and wait hook keep the loop testable"
)]
fn read_response_with<F, G>(
    path: &Path,
    timeout: Duration,
    mut elapsed: F,
    mut wait: G,
) -> Option<Value>
where
    F: FnMut() -> Duration,
    G: FnMut(usize),
{
    let mut polls = 0usize;
    let mut failed_sig: Option<(u64, Option<SystemTime>)> = None;
    loop {
        let sig = file_sig(path);
        let parsed = if sig == failed_sig {
            None
        } else {
            // Record only the pre-parse signature. If the writer finishes
            // during the read, the next poll sees a new signature and
            // reparses instead of skipping a complete response.
            failed_sig = sig;
            try_parse(path)
        };
        if let Some(value) = parsed {
            let _ = fs::remove_file(path);
            return Some(value);
        }
        if elapsed() >= timeout {
            let _ = fs::remove_file(path);
            return None;
        }
        wait(polls);
        polls = polls.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_response_waits_for_valid_json_then_deletes_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = query_path(dir.path(), "reply");
        assert!(
            fs::create_dir_all(path.parent().unwrap_or_else(|| dir.path()))
                .is_ok()
        );
        assert!(fs::write(&path, "not json").is_ok());

        let writer_path = path.clone();
        let value = read_response_with(
            &path,
            Duration::from_millis(500),
            || Duration::ZERO,
            |_| {
                assert!(writer_path.exists(), "malformed response was removed");
                let _ = fs::write(&writer_path, r#"{"value": 7}"#);
            },
        );
        assert_eq!(value, Some(json!({"value": 7})));
        assert!(!path.exists());
    }

    #[test]
    fn read_response_removes_malformed_file_on_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = query_path(dir.path(), "reply");
        assert!(
            fs::create_dir_all(path.parent().unwrap_or_else(|| dir.path()))
                .is_ok()
        );
        assert!(fs::write(&path, "not json").is_ok());
        let mut elapsed = Duration::ZERO;
        let value = read_response_with(
            &path,
            Duration::from_millis(10),
            || {
                elapsed = elapsed.saturating_add(Duration::from_millis(1));
                elapsed
            },
            |_| {},
        );

        assert_eq!(value, None);
        assert!(!path.exists());
    }
}
