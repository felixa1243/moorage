use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use domain::{LogEntry, LogStream, Result};
use futures_util::StreamExt as _;
use regex::{Regex, RegexBuilder};
use tokio::time::sleep;

/// Lines asked of Docker when a log opens.
pub(crate) const LOG_TAIL: usize = 1_000;
pub(crate) const LOG_CAP: usize = 5_000;
const PUBLISH_EVERY: Duration = Duration::from_millis(100);

/// The newest `cap` lines.
pub struct LogBuffer {
    lines: VecDeque<Arc<LogEntry>>,
    cap: usize,
}

impl LogBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            cap,
        }
    }

    pub fn push(&mut self, entry: LogEntry) {
        self.lines.push_back(Arc::new(entry));
        if self.lines.len() > self.cap {
            self.lines.pop_front();
        }
    }

    /// Appends the lines of `newer`.
    pub(crate) fn append(&mut self, newer: LogBuffer) {
        self.lines.extend(newer.lines);
        let excess = self.lines.len().saturating_sub(self.cap);
        self.lines.drain(..excess);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Shares the entries, so it stays cheap however long the lines are.
    pub fn snapshot(&self) -> Vec<Arc<LogEntry>> {
        self.lines.iter().cloned().collect()
    }
}

/// `/pattern/` is a regex, anything else a substring. Both ignore case.
pub struct LogFilter {
    /// Lowercase.
    query: String,
    regex: Option<Regex>,
    is_regex_error: bool,
}

impl LogFilter {
    pub fn new(query: &str) -> Self {
        let pattern = query.strip_prefix('/').and_then(|q| q.strip_suffix('/'));
        let regex = pattern.map(|p| RegexBuilder::new(p).case_insensitive(true).build());
        Self {
            query: query.to_lowercase(),
            is_regex_error: matches!(regex, Some(Err(_))),
            regex: regex.and_then(|r| r.ok()),
        }
    }

    pub fn matches(&self, msg: &str) -> bool {
        match &self.regex {
            Some(regex) => regex.is_match(msg),
            None => self.query.is_empty() || msg.to_lowercase().contains(&self.query),
        }
    }

    pub fn is_regex_error(&self) -> bool {
        self.is_regex_error
    }
}

#[derive(Debug, Clone)]
pub struct LogView {
    pub container_id: String,
    pub container_name: String,
    pub lines: Arc<Vec<Arc<LogEntry>>>,
    /// No more lines will come: the container stopped or reading failed.
    pub ended: bool,
}

/// Compares `lines` by identity: the backend compares its state after every event, and the text
/// can be megabytes. Every change makes a new `Arc`.
impl PartialEq for LogView {
    fn eq(&self, other: &Self) -> bool {
        self.container_id == other.container_id
            && self.container_name == other.container_name
            && self.ended == other.ended
            && Arc::ptr_eq(&self.lines, &other.lines)
    }
}

/// What arrived within `PUBLISH_EVERY` of the next line.
pub(crate) struct LogBatch {
    pub entries: LogBuffer,
    /// `None` once the log has ended, `Err` if it failed.
    pub rest: Result<Option<LogStream>>,
}

pub(crate) async fn next_batch(mut stream: LogStream) -> LogBatch {
    let mut entries = LogBuffer::new(LOG_CAP);
    let mut item = stream.next().await;
    let publish = sleep(PUBLISH_EVERY);
    tokio::pin!(publish);
    loop {
        match item {
            Some(Ok(entry)) => entries.push(entry),
            Some(Err(error)) => {
                let rest = Err(error);
                return LogBatch { entries, rest };
            }
            None => {
                let rest = Ok(None);
                return LogBatch { entries, rest };
            }
        }
        item = tokio::select! {
            // First, or a log that never pauses would never be published.
            biased;
            () = &mut publish => {
                let rest = Ok(Some(stream));
                return LogBatch { entries, rest };
            }
            item = stream.next() => item,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::log_line;

    #[test]
    fn buffer_drops_oldest_at_cap() {
        let mut buffer = LogBuffer::new(3);
        for i in 0..5 {
            buffer.push(log_line(&i.to_string()));
        }
        let lines = buffer.snapshot();
        let messages: Vec<_> = lines.iter().map(|l| l.message.as_str()).collect();
        assert_eq!(messages, ["2", "3", "4"]);
        buffer.clear();
        assert_eq!(buffer.len(), 0);
    }

    #[test]
    fn filter_substring_case_insensitive() {
        let filter = LogFilter::new("eRRor.");
        assert!(filter.matches("Fatal ERROR."));
        assert!(!filter.matches("Fatal ERRORS"));
        assert!(!filter.is_regex_error());
        assert!(LogFilter::new("").matches("anything"));
        assert!(!LogFilter::new("/").matches("no slash"));
    }

    #[test]
    fn filter_regex() {
        let filter = LogFilter::new("/get .* 5\\d\\d$/");
        assert!(filter.matches("GET /index 503"));
        assert!(!filter.matches("GET /index 200"));
        assert!(!filter.is_regex_error());
    }

    #[test]
    fn invalid_regex_falls_back() {
        let filter = LogFilter::new("/A(/");
        assert!(filter.is_regex_error());
        assert!(filter.matches("path/a(/b"));
        assert!(!filter.matches("a("));
    }
}
