use std::{
    io::{self, Read},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use crate::{document, document::Format};

const CHUNK: usize = 16 * 1024;
const REFRESH: Duration = Duration::from_millis(32);

pub struct Update {
    pub blocks: Option<Vec<document::Block>>,
    pub end: Option<End>,
}

pub enum End {
    Eof,
    Limit,
    ReadError(io::Error),
}

enum Input {
    Bytes(Vec<u8>),
    End(End),
}

/// Keep regular file redirection on the same path as a named file.
#[cfg(target_os = "linux")]
pub fn stdin_is_file() -> bool {
    std::fs::metadata("/proc/self/fd/0").is_ok_and(|m| m.is_file())
}

#[cfg(target_os = "windows")]
pub fn stdin_is_file() -> bool {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(handle: RawHandle) -> u32;
    }
    const FILE_TYPE_DISK: u32 = 1;
    // The standard library owns the handle; GetFileType only queries it.
    unsafe { GetFileType(io::stdin().as_raw_handle()) == FILE_TYPE_DISK }
}

fn read(mut reader: impl Read, mut limit: usize, send: mpsc::SyncSender<Input>) {
    let end = loop {
        // Read one extra byte to distinguish exactly-at-limit from over-limit.
        let mut chunk = vec![0; CHUNK.min(limit + 1)];
        let count = match reader.read(&mut chunk) {
            Ok(0) => break End::Eof,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break End::ReadError(e),
        };
        let overflow = count > limit;
        chunk.truncate(count.min(limit));
        limit -= chunk.len();
        if !chunk.is_empty() && send.send(Input::Bytes(chunk)).is_err() {
            return;
        }
        if overflow {
            break End::Limit;
        }
    };
    let _ = send.send(Input::End(end));
}

#[derive(Default)]
struct Decoder {
    text: String,
    pending: Vec<u8>,
    encoding: Option<Encoding>,
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Little,
    Big,
}

impl Decoder {
    fn push(&mut self, bytes: &[u8], final_chunk: bool) {
        self.pending.extend_from_slice(bytes);
        let encoding = match self.encoding {
            Some(enc) => enc,
            None => {
                let (enc, skip) = match self.pending.as_slice() {
                    [0xff, 0xfe, ..] => (Encoding::Little, 2),
                    [0xfe, 0xff, ..] => (Encoding::Big, 2),
                    [0xef, 0xbb, 0xbf, ..] => (Encoding::Utf8, 3),
                    [0xff] | [0xfe] | [0xef] | [0xef, 0xbb] if !final_chunk => return,
                    _ => (Encoding::Utf8, 0),
                };
                self.pending.drain(..skip);
                self.encoding = Some(enc);
                enc
            }
        };
        let consumed = match encoding {
            Encoding::Utf8 => {
                let mut bytes = self.pending.as_slice();
                loop {
                    match std::str::from_utf8(bytes) {
                        Ok(text) => {
                            self.text.push_str(text);
                            break self.pending.len();
                        }
                        Err(e) => {
                            let end = e.valid_up_to();
                            self.text
                                .push_str(std::str::from_utf8(&bytes[..end]).unwrap());
                            match e.error_len() {
                                Some(len) => {
                                    self.text.push(char::REPLACEMENT_CHARACTER);
                                    bytes = &bytes[end + len..];
                                }
                                None if final_chunk => {
                                    self.text.push(char::REPLACEMENT_CHARACTER);
                                    break self.pending.len();
                                }
                                None => break self.pending.len() - bytes.len() + end,
                            }
                        }
                    }
                }
            }
            Encoding::Little | Encoding::Big => {
                let word = |pair: &[u8]| {
                    let bytes = [pair[0], pair[1]];
                    match encoding {
                        Encoding::Little => u16::from_le_bytes(bytes),
                        _ => u16::from_be_bytes(bytes),
                    }
                };
                let mut end = self.pending.len() & !1;
                if !final_chunk
                    && end > 0
                    && (0xd800..=0xdbff).contains(&word(&self.pending[end - 2..end]))
                {
                    end -= 2;
                }
                self.text.extend(
                    char::decode_utf16(self.pending[..end].chunks_exact(2).map(word))
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                );
                if final_chunk && end != self.pending.len() {
                    self.text.push(char::REPLACEMENT_CHARACTER);
                    end = self.pending.len();
                }
                end
            }
        };
        self.pending.drain(..consumed);
    }
}

fn refresh(
    receive: mpsc::Receiver<Input>,
    format: Format,
    local: bool,
    web: bool,
    mut publish: impl FnMut(Update) -> bool,
) {
    let mut decode = Decoder::default();
    let mut published = 0;
    let mut next = Instant::now();
    let mut end = None;
    loop {
        let input = if decode.text.len() != published {
            let wait = next.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                None
            } else {
                match receive.recv_timeout(wait) {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(Input::End(End::Eof)),
                }
            }
        } else {
            Some(receive.recv().unwrap_or(Input::End(End::Eof)))
        };
        match input {
            Some(Input::Bytes(bytes)) => {
                decode.push(&bytes, false);
                continue;
            }
            Some(Input::End(reason)) => {
                decode.push(&[], true);
                end = Some(reason);
            }
            None => {}
        }
        let start = Instant::now();
        let blocks = (decode.text.len() != published).then(|| {
            published = decode.text.len();
            document::parse(&decode.text, format, local, web)
        });
        // Small streams update at most once per ~32 ms; costly reparses get more breathing room.
        next = Instant::now() + REFRESH.max(start.elapsed().saturating_mul(2));
        let done = end.is_some();
        if !publish(Update {
            blocks,
            end: end.take(),
        }) || done
        {
            return;
        }
    }
}

pub fn start(
    format: Format,
    local: bool,
    web: bool,
    publish: impl FnMut(Update) -> bool + Send + 'static,
) {
    let (send, receive) = mpsc::sync_channel(4);
    thread::spawn(move || read(io::stdin().lock(), crate::MAX_INPUT as usize, send));
    thread::spawn(move || refresh(receive, format, local, web, publish));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_decoding_matches_files_and_does_not_show_partial_characters() {
        let samples: &[&[u8]] = &[
            b"",
            b"\xef",
            b"\xef\xbb",
            b"\xef\xbb\xbfhello",
            b"a\xff\xf0\x9f\xa7\xaa\xe2\x82",
            b"\xef\xb1\xff\xe2a",
            &[0xff, 0xfe, 0x3e, 0xd8, 0xea, 0xdd, b'!', 0, 0, 0xd8, 0],
            &[0xfe, 0xff, 0xd8, 0x3e, 0xdd, 0xea, 0, b'!'],
            &[0xfe, 0xff, 0xd8, 0x3e, 0, b'!'],
        ];
        for sample in samples {
            for size in 1..=sample.len().max(1) {
                let mut decoder = Decoder::default();
                for chunk in sample.chunks(size) {
                    decoder.push(chunk, false);
                }
                decoder.push(&[], true);
                assert_eq!(
                    decoder.text,
                    crate::decode_input(sample.to_vec()),
                    "{sample:?} chunk={size}"
                );
            }
        }
        let mut decoder = Decoder::default();
        decoder.push(b"test \xf0\x9f", false);
        assert_eq!(decoder.text, "test ");
        decoder.push(b"\xa7\xaa", false);
        assert_eq!(decoder.text, "test 🧪");
        let mut decoder = Decoder::default();
        decoder.push(&[0xff, 0xfe, 0x3e, 0xd8, 0xea], false);
        assert_eq!(decoder.text, "");
        decoder.push(&[0xdd], false);
        assert_eq!(decoder.text, "🧪");
    }

    #[test]
    fn reader_stops_at_limit_without_dropping_the_prefix() {
        for (input, overflow) in [(b"abc".as_slice(), false), (b"abcd".as_slice(), true)] {
            let (send, recv) = mpsc::sync_channel(2);
            read(input, 3, send);
            assert!(matches!(recv.recv().unwrap(), Input::Bytes(b) if b == b"abc"));
            assert!(matches!(recv.recv().unwrap(), Input::End(End::Limit)) == overflow);
        }
    }

    #[test]
    fn publishes_and_reflows_unfinished_markdown_before_eof() {
        let (send, receive) = mpsc::sync_channel(2);
        let (publish, updates) = mpsc::channel();
        let worker = thread::spawn(move || {
            refresh(receive, Format::Markdown, false, false, |u| {
                publish.send(u).is_ok()
            })
        });
        let heading = || {
            let update = updates.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(update.end.is_none());
            update.blocks.unwrap()[0].heading
        };
        send.send(Input::Bytes(b"Title\n".to_vec())).ok().unwrap();
        assert_eq!(heading(), 0);
        send.send(Input::Bytes(b"===\n".to_vec())).ok().unwrap();
        assert_eq!(heading(), 1);
        send.send(Input::End(End::Eof)).ok().unwrap();
        let last = updates.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(last.blocks.is_none());
        assert!(matches!(last.end, Some(End::Eof)));
        worker.join().unwrap();
    }
}
