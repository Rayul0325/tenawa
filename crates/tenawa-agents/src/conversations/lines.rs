//! Reading a log file one line at a time, in bounded memory.
//!
//! A log can hold gigabytes and a single line can hold megabytes (a pasted
//! picture). Nothing here loads a file: it is streamed through one buffer
//! that never grows beyond [`MAX_LINE_BYTES`], and a longer line is passed
//! over without being kept.

use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// The longest line that is read, in bytes. A longer line is passed over.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// The file-name ending of a zstd-compressed log.
pub(crate) const COMPRESSED_SUFFIX: &str = ".zst";

/// Open a log for reading; a name ending in `.zst` is decompressed on the way.
pub(crate) fn open(path: &Path) -> io::Result<Lines<Box<dyn BufRead>>> {
    let file = BufReader::new(File::open(path)?);
    let compressed = path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(COMPRESSED_SUFFIX));
    let reader: Box<dyn BufRead> =
        if compressed { Box::new(BufReader::new(Frames::new(file)?)) } else { Box::new(file) };
    Ok(Lines::new(reader))
}

/// The frames of a zstd file, one after the other, as one stream.
struct Frames<R: Read> {
    current: Option<StreamingDecoder<R, FrameDecoder>>,
}

impl<R: Read> Frames<R> {
    fn new(source: R) -> io::Result<Frames<R>> {
        let first = StreamingDecoder::new(source).map_err(io::Error::other)?;
        Ok(Frames { current: Some(first) })
    }
}

impl<R: Read> Read for Frames<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(frame) = self.current.as_mut() else { return Ok(0) };
            let read = frame.read(buffer)?;
            if read > 0 || buffer.is_empty() {
                return Ok(read);
            }
            // This frame is done. A file that was appended to holds another
            // one; when nothing follows, the file ends here.
            if let Some(done) = self.current.take() {
                self.current = StreamingDecoder::new(done.into_inner()).ok();
            }
        }
    }
}

/// One line of a log.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line<'a> {
    /// The line without its line end.
    Text(&'a str),
    /// A line that was passed over: longer than [`MAX_LINE_BYTES`], or not text.
    Skipped,
}

/// The lines of a reader. See the module documentation.
pub(crate) struct Lines<R: BufRead> {
    reader: R,
    buffer: Vec<u8>,
}

impl<R: BufRead> Lines<R> {
    pub(crate) fn new(reader: R) -> Lines<R> {
        Lines { reader, buffer: Vec::new() }
    }

    /// The next line, or `None` at the end. A last line without a line end
    /// is given like any other. A read error ends the file where it stands.
    pub(crate) fn next_line(&mut self) -> Option<Line<'_>> {
        self.buffer.clear();
        let mut too_long = false;
        let mut any = false;
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => &[],
            };
            if available.is_empty() {
                if !any {
                    return None;
                }
                break;
            }
            any = true;
            let end = available.iter().position(|byte| *byte == b'\n');
            let part = &available[..end.unwrap_or(available.len())];
            if !too_long && self.buffer.len() + part.len() <= MAX_LINE_BYTES {
                self.buffer.extend_from_slice(part);
            } else {
                too_long = true;
            }
            let used = end.map_or(available.len(), |end| end + 1);
            self.reader.consume(used);
            if end.is_some() {
                break;
            }
        }
        if too_long {
            return Some(Line::Skipped);
        }
        match std::str::from_utf8(&self.buffer) {
            Ok(text) => Some(Line::Text(text.strip_suffix('\r').unwrap_or(text))),
            Err(_) => Some(Line::Skipped),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn all(text: &[u8], chunk: usize) -> Vec<Option<String>> {
        let mut lines = Lines::new(BufReader::with_capacity(chunk, Cursor::new(text.to_vec())));
        let mut found = Vec::new();
        while let Some(line) = lines.next_line() {
            found.push(match line {
                Line::Text(text) => Some(text.to_string()),
                Line::Skipped => None,
            });
        }
        found
    }

    #[test]
    fn lines_come_one_by_one_whatever_the_size_of_the_reads() {
        for chunk in [1, 2, 3, 7, 4096] {
            assert_eq!(
                all(b"first\nsecond\r\n\nlast without an end", chunk),
                [
                    Some("first".to_string()),
                    Some("second".to_string()),
                    Some(String::new()),
                    Some("last without an end".to_string())
                ],
                "{chunk}"
            );
        }
        assert!(all(b"", 8).is_empty());
        assert_eq!(all(b"\n", 8), [Some(String::new())]);
    }

    #[test]
    fn a_line_that_is_not_text_is_skipped_and_the_next_one_is_read() {
        assert_eq!(all(b"ok\n\xff\xfe\nfine\n", 4), [Some("ok".to_string()), None, Some("fine".to_string())]);
    }

    #[test]
    fn a_line_over_the_limit_is_skipped_without_being_kept() {
        let mut text = vec![b'x'; MAX_LINE_BYTES + 1];
        text.extend_from_slice(b"\nafter\n");
        text.extend(vec![b'y'; MAX_LINE_BYTES]);
        text.push(b'\n');
        let mut lines = Lines::new(BufReader::with_capacity(64 * 1024, Cursor::new(text)));
        assert_eq!(lines.next_line(), Some(Line::Skipped));
        assert!(lines.buffer.capacity() <= 2 * MAX_LINE_BYTES, "the over-long line was not gathered");
        assert_eq!(lines.next_line(), Some(Line::Text("after")));
        assert!(matches!(lines.next_line(), Some(Line::Text(text)) if text.len() == MAX_LINE_BYTES));
        assert_eq!(lines.next_line(), None);
    }
}
