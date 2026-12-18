//! The stdio transport reads one JSON-RPC message per line. The specification
//! sets no limit on a line's length, so the server sets one: a client, or
//! whatever writes to the server's input, can't make it hold a line of any
//! size in memory.

use std::io::{self, BufRead, ErrorKind};

/// The longest line that the server reads, in bytes, without its line break.
/// A request holds a few paths and hashes, or the client's roots, so 1 MiB is
/// far more than a client sends.
pub const MAX_LINE_BYTES: usize = 1 << 20;

/// One line of input.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// The input ended.
    Eof,
    /// A line, without its line break.
    Text(Vec<u8>),
    /// A line of more than the limit. Its bytes were read and dropped, so
    /// the next read starts at the line after it.
    TooLong,
}

/// Reads up to the next line break, and keeps at most `max` bytes.
///
/// # Errors
///
/// Returns the error of a read that failed.
pub(crate) fn read_line(input: &mut impl BufRead, max: usize) -> io::Result<Line> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if buffer.is_empty() {
            return Ok(match (too_long, line.is_empty()) {
                (true, _) => Line::TooLong,
                (false, true) => Line::Eof,
                // The last line has no line break.
                (false, false) => Line::Text(line),
            });
        }
        let end = buffer.iter().position(|byte| *byte == b'\n');
        let text = &buffer[..end.unwrap_or(buffer.len())];
        if !too_long {
            if line.len() + text.len() > max {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(text);
            }
        }
        debug_assert!(line.len() <= max, "a line is held past the limit");
        let read = end.map_or(buffer.len(), |at| at + 1);
        input.consume(read);
        if end.is_some() {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Text(line)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;

    fn lines(input: &[u8], max: usize, buffer: usize) -> Vec<Line> {
        let mut reader = BufReader::with_capacity(buffer, input);
        let mut out = Vec::new();
        loop {
            let line = read_line(&mut reader, max).unwrap();
            let done = line == Line::Eof;
            out.push(line);
            if done {
                return out;
            }
        }
    }

    fn text(line: &str) -> Line {
        Line::Text(line.as_bytes().to_vec())
    }

    /// A line of exactly the limit is a message, and one byte more isn't.
    /// The line after a long one must still be read from its first byte, or
    /// one oversized message would end the session for the client.
    #[test]
    fn a_line_over_the_limit_is_dropped_and_the_next_line_is_read() {
        for buffer in [1, 3, 64] {
            assert_eq!(
                lines(b"abcd\nabcde\nxy\n", 4, buffer),
                vec![text("abcd"), Line::TooLong, text("xy"), Line::Eof],
                "buffer of {buffer}"
            );
        }
    }

    /// The server must not keep what it drops: a line of any length costs at
    /// most the limit in memory. The function asserts that bound in debug
    /// builds on every read, so a version that kept the bytes would fail here.
    #[test]
    fn a_long_line_is_not_held_in_memory() {
        let mut input = vec![b'a'; 1 << 16];
        input.extend_from_slice(b"\nok\n");
        let mut reader = BufReader::with_capacity(8, input.as_slice());
        assert_eq!(read_line(&mut reader, 16).unwrap(), Line::TooLong);
        assert_eq!(read_line(&mut reader, 16).unwrap(), text("ok"));
    }

    /// A client can close its end without a last line break. The message
    /// before the end still counts, and a long one is still refused.
    #[test]
    fn the_last_line_needs_no_line_break() {
        assert_eq!(
            lines(b"a\nbc", 4, 2),
            vec![text("a"), text("bc"), Line::Eof]
        );
        assert_eq!(lines(b"abcdef", 4, 2), vec![Line::TooLong, Line::Eof]);
        assert_eq!(lines(b"", 4, 2), vec![Line::Eof]);
        assert_eq!(lines(b"\n", 4, 2), vec![text(""), Line::Eof]);
    }
}
