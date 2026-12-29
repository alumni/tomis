//! Turns raw container output into lines.

use bollard::container::LogOutput;

/// A longer line is shown in pieces, so one without an end can't use up memory.
const LONGEST_LINE: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub is_error: bool,
    /// As the engine wrote it, such as `2026-12-30T00:12:44.123456789Z`.
    pub timestamp: String,
    pub text: String,
}

/// Output arrives in chunks that need not end where lines do, and the two
/// streams are mixed.
#[derive(Default)]
pub(crate) struct LineSplitter {
    output: Vec<u8>,
    errors: Vec<u8>,
}

impl LineSplitter {
    pub(crate) fn push(&mut self, chunk: LogOutput) -> Vec<LogLine> {
        let is_error = matches!(chunk, LogOutput::StdErr { .. });
        let pending = if is_error {
            &mut self.errors
        } else {
            &mut self.output
        };
        pending.extend_from_slice(&chunk.into_bytes());
        let mut lines = Vec::new();
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<_> = pending.drain(..=end).collect();
            lines.push(parse(&line, is_error));
        }
        if pending.len() > LONGEST_LINE {
            lines.push(parse(&std::mem::take(pending), is_error));
        }
        lines
    }

    /// What's left when the output ends without a line break.
    pub(crate) fn finish(&mut self) -> Vec<LogLine> {
        [(&mut self.output, false), (&mut self.errors, true)]
            .into_iter()
            .filter(|(pending, _)| !pending.is_empty())
            .map(|(pending, is_error)| parse(&std::mem::take(pending), is_error))
            .collect()
    }
}

fn parse(line: &[u8], is_error: bool) -> LogLine {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches(['\n', '\r']);
    let (timestamp, text) = match line.split_once(' ') {
        Some((timestamp, text)) if is_timestamp(timestamp) => (timestamp, text),
        // An empty line has nothing after the time, not even a space.
        None if is_timestamp(line) => (line, ""),
        _ => ("", line),
    };
    LogLine {
        is_error,
        timestamp: timestamp.to_owned(),
        text: plain_text(text),
    }
}

/// Only has to tell the engine's own prefix from text, so it checks the shape.
fn is_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 20
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && (bytes[4], bytes[7], bytes[10], bytes[13]) == (b'-', b'-', b'T', b':')
}

/// Drops colours and other terminal control sequences.
fn plain_text(text: &str) -> String {
    // Progress bars redraw a line in place; only the last version matters.
    let text = text.rsplit('\r').next().unwrap_or(text);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '\x1b' => match chars.next() {
                // CSI: ends with a letter or one of a few symbols.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // OSC: ends with BEL or ESC \\.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => plain.push_str("    "),
            char if char.is_control() => {}
            char => plain.push(char),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIME: &str = "2026-12-30T00:12:44.123456789Z";

    fn output(text: &str) -> LogOutput {
        LogOutput::StdOut {
            message: text.to_owned().into(),
        }
    }

    fn errors(text: &str) -> LogOutput {
        LogOutput::StdErr {
            message: text.to_owned().into(),
        }
    }

    fn texts(lines: Vec<LogLine>) -> Vec<String> {
        lines.into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn lines_split_across_chunks_are_joined_per_stream() {
        let mut splitter = LineSplitter::default();
        assert!(splitter.push(output("out ")).is_empty());
        let lines = splitter.push(errors("problem\n"));
        assert_eq!(texts(lines.clone()), ["problem"]);
        assert!(lines[0].is_error);
        assert_eq!(
            texts(splitter.push(output("put\nnext\nlast"))),
            ["out put", "next"]
        );
        assert_eq!(texts(splitter.finish()), ["last"]);
        assert!(splitter.finish().is_empty());
    }

    #[test]
    fn the_timestamp_is_taken_off() {
        let mut splitter = LineSplitter::default();
        let lines = splitter.push(output(&format!("{TIME} hello world\r\n{TIME} \n{TIME}\n")));
        assert!(lines.iter().all(|line| line.timestamp == TIME));
        assert_eq!(texts(lines), ["hello world", "", ""]);
        let lines = splitter.push(output("2026 was a good year\n"));
        assert_eq!(lines[0].timestamp, "");
        assert_eq!(lines[0].text, "2026 was a good year");
    }

    #[test]
    fn control_sequences_are_dropped() {
        assert_eq!(plain_text("\x1b[1;32mINFO\x1b[0m ready"), "INFO ready");
        assert_eq!(plain_text("\x1b]0;title\x07a\x1b]8;;url\x1b\\b"), "ab");
        assert_eq!(plain_text("10%\r50%\r100%"), "100%");
        assert_eq!(plain_text("a\tb\x08"), "a    b");
        assert_eq!(plain_text("cut off \x1b["), "cut off ");
    }

    #[test]
    fn an_endless_line_is_shown_in_pieces() {
        let mut splitter = LineSplitter::default();
        let lines = splitter.push(output(&"x".repeat(LONGEST_LINE + 1)));
        assert_eq!(lines.len(), 1);
        assert!(splitter.finish().is_empty());
    }
}
