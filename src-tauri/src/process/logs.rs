//! Log buffer and extraction of performance figures from llama-server output.

use std::collections::VecDeque;

use serde::Serialize;

pub const MAX_LINES: usize = 2000;

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    /// Milliseconds since Unix epoch.
    pub ts: u64,
    pub text: String,
}

#[derive(Default)]
pub struct LogBuffer {
    lines: VecDeque<LogLine>,
}

impl LogBuffer {
    pub fn push(&mut self, line: LogLine) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
    pub fn snapshot(&self) -> Vec<LogLine> {
        self.lines.iter().cloned().collect()
    }
    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

/// Speed of the last request, as printed by llama-server after each completion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Speed {
    /// Prompt processing (prefill), tokens/s.
    pub prompt_tps: Option<f64>,
    pub prompt_tokens: Option<u64>,
    /// Generation (decode), tokens/s.
    pub gen_tps: Option<f64>,
    pub gen_tokens: Option<u64>,
}

/// Parses timing lines such as
/// `prompt eval time =      12.34 ms /    10 tokens (    1.23 ms per token,   810.37 tokens per second)`
/// `       eval time =     123.45 ms /    50 tokens (    2.47 ms per token,   405.02 tokens per second)`
/// Returns `(is_prompt, tokens, tokens_per_second)`.
pub fn parse_timing(line: &str) -> Option<(bool, u64, f64)> {
    let idx = line.find("eval time =")?;
    let is_prompt = line[..idx].trim_end().ends_with("prompt");
    let rest = &line[idx..];
    let tokens = rest
        .split_once('/')?
        .1
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    let tps = rest
        .split(',')
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()?;
    Some((is_prompt, tokens, tps))
}

impl Speed {
    /// Update from one log line; returns true when a generation figure was read
    /// (end of a request).
    pub fn update(&mut self, line: &str) -> bool {
        match parse_timing(line) {
            Some((true, n, tps)) => {
                self.prompt_tokens = Some(n);
                self.prompt_tps = Some(tps);
                false
            }
            Some((false, n, tps)) => {
                self.gen_tokens = Some(n);
                self.gen_tps = Some(tps);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prompt_and_generation_lines() {
        let p = "prompt eval time =      12.34 ms /    10 tokens (    1.23 ms per token,   810.37 tokens per second)";
        let g = "       eval time =     123.45 ms /    50 tokens (    2.47 ms per token,   405.02 tokens per second)";
        assert_eq!(parse_timing(p), Some((true, 10, 810.37)));
        assert_eq!(parse_timing(g), Some((false, 50, 405.02)));
        // with a log prefix
        let prefixed = format!("slot print_timing: id  0 | task 5 | {}", g.trim());
        assert_eq!(parse_timing(&prefixed), Some((false, 50, 405.02)));
        assert_eq!(parse_timing("total time = 135.79 ms / 60 tokens"), None);
        assert_eq!(parse_timing("main: server is listening"), None);
    }

    #[test]
    fn speed_tracks_last_request() {
        let mut s = Speed::default();
        assert!(!s.update("prompt eval time = 10.00 ms / 20 tokens ( 0.50 ms per token, 2000.00 tokens per second)"));
        assert!(s.update("eval time = 1000.00 ms / 30 tokens ( 33.33 ms per token, 30.00 tokens per second)"));
        assert_eq!(s.prompt_tps, Some(2000.0));
        assert_eq!(s.gen_tps, Some(30.0));
        assert_eq!(s.gen_tokens, Some(30));
    }

    #[test]
    fn buffer_is_bounded() {
        let mut b = LogBuffer::default();
        for i in 0..MAX_LINES + 5 {
            b.push(LogLine { ts: i as u64, text: i.to_string() });
        }
        let snap = b.snapshot();
        assert_eq!(snap.len(), MAX_LINES);
        assert_eq!(snap[0].text, "5");
    }
}
