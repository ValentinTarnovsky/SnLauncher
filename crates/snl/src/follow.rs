//! `snl logs --follow`: hands over the lines appended to a client's log, through restarts of the
//! client (each one writes a new file under the same name) and with bounded memory.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// Read at once.
const CHUNK: usize = 64 * 1024;
/// Longest line kept; the rest of a longer one is dropped.
const MAX_LINE: usize = 256 * 1024;

pub struct Follower {
    path: PathBuf,
    /// The log being read: kept open, so what a client wrote last is still read after the next
    /// client's log took its name.
    file: Option<(File, Option<String>)>,
    pos: u64,
    lines: Lines,
    /// The file `pos` belongs to, until it is opened.
    from: Option<String>,
}

impl Follower {
    /// Goes on from byte `pos` of the log whose `snl_protocol::file_id` is `file_id`.
    pub fn new(path: PathBuf, pos: u64, file_id: Option<String>) -> Self {
        Self {
            path,
            file: None,
            pos,
            lines: Lines::default(),
            from: file_id,
        }
    }

    /// Hands every line written since the last call to `out`.
    pub fn poll(&mut self, out: &mut dyn FnMut(&str)) {
        let now = File::open(&self.path).ok();
        let now = now.map(|f| {
            let id = snl_protocol::file_id(&f);
            (f, id)
        });
        if self.file.is_none() {
            let Some((f, id)) = now else {
                return;
            };
            // Another client started between the first lines and now: first what the last one
            // still wrote after them.
            if self.from.is_some() && id.is_some() && self.from != id {
                let prev = File::open(self.path.with_file_name(snl_protocol::PREV_LOG));
                if let Ok(old) = prev
                    && snl_protocol::file_id(&old) == self.from
                {
                    self.file = Some((old, self.from.clone()));
                    self.read(out);
                    self.lines.finish(out);
                }
                self.pos = 0;
            }
            self.file = Some((f, id));
            self.read(out);
            return;
        }
        self.read(out);
        let replaced = match (&self.file, &now) {
            (Some((_, Some(old))), Some((_, Some(new)))) => old != new,
            // Windows did not say which file it is: shorter than what was read is another one.
            (Some(_), Some((f, _))) => f.metadata().is_ok_and(|m| m.len() < self.pos),
            _ => false,
        };
        if replaced {
            // The old log is finished: its last line may have no newline.
            self.lines.finish(out);
            self.file = now;
            self.pos = 0;
            self.read(out);
        }
    }

    fn read(&mut self, out: &mut dyn FnMut(&str)) {
        let Some((f, _)) = &mut self.file else {
            return;
        };
        // The same file, cut short and written again.
        if f.metadata().is_ok_and(|m| m.len() < self.pos) {
            self.pos = 0;
            self.lines = Lines::default();
        }
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return;
        }
        let mut buf = vec![0u8; CHUNK];
        while let Ok(n) = f.read(&mut buf) {
            if n == 0 {
                break;
            }
            self.pos += n as u64;
            self.lines.push(&buf[..n], out);
        }
    }
}

/// Puts lines back together from chunks of bytes (a chunk may cut a character in two).
#[derive(Default)]
struct Lines {
    partial: Vec<u8>,
    /// The line being read went over `MAX_LINE`: what is left of it is skipped.
    skipping: bool,
}

impl Lines {
    fn push(&mut self, mut bytes: &[u8], out: &mut dyn FnMut(&str)) {
        while let Some(i) = bytes.iter().position(|&b| b == b'\n') {
            let (line, rest) = bytes.split_at(i);
            bytes = &rest[1..];
            self.keep(line, out);
            if !self.skipping {
                self.emit(out);
            }
            self.partial.clear();
            self.skipping = false;
        }
        self.keep(bytes, out);
    }

    /// Adds to the line being read, or shows its start when it gets too long.
    fn keep(&mut self, bytes: &[u8], out: &mut dyn FnMut(&str)) {
        if self.skipping {
            return;
        }
        if self.partial.len() + bytes.len() <= MAX_LINE {
            self.partial.extend_from_slice(bytes);
            return;
        }
        let room = MAX_LINE - self.partial.len();
        self.partial.extend_from_slice(&bytes[..room]);
        // Cut at a space: half a token would no longer be recognised, and so not hidden.
        let cut = self
            .partial
            .iter()
            .rposition(|b| b.is_ascii_whitespace())
            .unwrap_or(0);
        self.partial.truncate(cut);
        self.partial
            .extend_from_slice(" [línea cortada]".as_bytes());
        self.emit(out);
        self.partial.clear();
        self.skipping = true;
    }

    /// The end of the file: a last line without its newline counts too.
    fn finish(&mut self, out: &mut dyn FnMut(&str)) {
        if !self.partial.is_empty() {
            self.emit(out);
        }
        *self = Self::default();
    }

    fn emit(&self, out: &mut dyn FnMut(&str)) {
        let line = String::from_utf8_lossy(&self.partial);
        out(line.trim_end_matches('\r'));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn poll(f: &mut Follower) -> Vec<String> {
        let mut got = Vec::new();
        f.poll(&mut |l| got.push(l.to_string()));
        got
    }

    #[test]
    fn a_new_client_is_followed_from_its_first_line() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("stdout.log");
        std::fs::write(&path, "seen\nold one\nhalf").unwrap();
        let id = snl_protocol::file_id(&File::open(&path).unwrap());
        let mut f = Follower::new(path.clone(), 5, id.clone());
        assert_eq!(poll(&mut f), ["old one"]);
        assert!(poll(&mut f).is_empty());

        // The old client says one last thing; the new one's log is already longer than it.
        let mut old = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(old, " done\nlast words").unwrap();
        std::fs::rename(&path, d.path().join("stdout.prev.log")).unwrap();
        std::fs::write(&path, "first line of a much longer log\r\nsecond line\n").unwrap();
        assert_eq!(
            poll(&mut f),
            [
                "half done",
                "last words",
                "first line of a much longer log",
                "second line"
            ]
        );

        // Replaced before the first look: the offset is the previous file's.
        let mut late = Follower::new(path.clone(), 5, id.clone());
        assert_eq!(
            poll(&mut late),
            [
                "old one",
                "half done",
                "last words",
                "first line of a much longer log",
                "second line"
            ]
        );
        // And when that one is gone too, only the new one, whole.
        std::fs::remove_file(d.path().join("stdout.prev.log")).unwrap();
        let mut later = Follower::new(path.clone(), 5, id);
        assert_eq!(poll(&mut later)[0], "first line of a much longer log");
        // Cut short in place.
        std::fs::write(&path, "again\n").unwrap();
        assert_eq!(poll(&mut late), ["again"]);
    }

    #[test]
    fn without_file_ids_a_shorter_log_is_a_new_one() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("stdout.log");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let mut f = Follower::new(path.clone(), 0, None);
        assert_eq!(poll(&mut f).len(), 3);
        f.file.as_mut().unwrap().1 = None;
        assert!(poll(&mut f).is_empty(), "the same file is not read again");
        std::fs::rename(&path, d.path().join("stdout.prev.log")).unwrap();
        std::fs::write(&path, "new\n").unwrap();
        assert_eq!(poll(&mut f), ["new"]);
    }

    #[test]
    fn a_log_that_does_not_exist_yet_is_picked_up() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("stdout.log");
        let mut f = Follower::new(path.clone(), 0, None);
        assert!(poll(&mut f).is_empty());
        std::fs::write(&path, "hello\n").unwrap();
        assert_eq!(poll(&mut f), ["hello"]);
    }

    #[test]
    fn chunks_never_break_a_character_and_long_lines_are_cut_at_a_space() {
        let mut l = Lines::default();
        let mut got = Vec::new();
        let text = "señal ñandú\n".as_bytes();
        for b in text {
            l.push(&[*b], &mut |x| got.push(x.to_string()));
        }
        assert_eq!(got, ["señal ñandú"]);

        got.clear();
        let secret = "s".repeat(MAX_LINE);
        let line = format!("start {secret} end\nnext\n");
        for c in line.as_bytes().chunks(CHUNK) {
            l.push(c, &mut |x| got.push(x.to_string()));
        }
        assert_eq!(got, ["start [línea cortada]", "next"]);
        assert!(l.partial.is_empty() && !l.skipping);
    }
}
