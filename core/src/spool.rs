//! Answers of any size: small ones stay in memory, the rest waits in a temporary file
//! that the system deletes by itself, and is sent piece by piece.
use bytes::Bytes;
use flate2::{write::GzEncoder, Compression};
use futures_util::stream::{self, Stream};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use sysinfo::Disks;

/// Text of one query above this goes to disk.
pub const IN_MEMORY: usize = 1024 * 1024;
const CHUNK: usize = 256 * 1024;
/// Look at the free space again after writing this much
const CHECK_EVERY: u64 = 32 * 1024 * 1024;
/// Never taken, so that this PC and its other programs keep working
const KEEP_FREE: u64 = 2 * 1024 * 1024 * 1024;

fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, at);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, at);
}

fn free_space(dir: &Path) -> Option<u64> {
    let dir = dir.canonicalize().ok()?;
    let disks = Disks::new_with_refreshed_list().ok()?;
    // Windows writes a full path as \\?\C:\…
    let plain = PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
    let mine = (&disks).into_iter().filter(|d| plain.starts_with(d.mount_point()));
    mine.max_by_key(|d| d.mount_point().as_os_str().len()).map(|d| d.available_space())
}

/// A temporary file being filled.
pub struct Spill {
    file: Arc<File>,
    dir: PathBuf,
    len: u64,
    checked: Option<u64>,
}

impl Spill {
    pub fn new(dir: &Path) -> io::Result<Spill> {
        Ok(Spill { file: Arc::new(tempfile::tempfile_in(dir)?), dir: dir.into(), len: 0, checked: None })
    }

    pub async fn write(mut self, text: String) -> io::Result<Spill> {
        let work = tokio::task::spawn_blocking(move || {
            if self.checked.is_none_or(|at| self.len - at >= CHECK_EVERY) {
                if free_space(&self.dir).is_some_and(|free| free < KEEP_FREE + CHECK_EVERY) {
                    return Err(io::Error::new(io::ErrorKind::StorageFull, "Less than 2 GB is free on the disk of RM Server"));
                }
                self.checked = Some(self.len);
            }
            (&*self.file).write_all(text.as_bytes())?;
            self.len += text.len() as u64;
            Ok(self)
        });
        work.await.map_err(io::Error::other)?
    }

    pub fn piece(self) -> Piece {
        Piece::File(self.file, self.len)
    }
}

/// Part of an answer. Copies share the same memory or file.
#[derive(Clone)]
pub enum Piece {
    Text(Bytes),
    File(Arc<File>, u64),
}

impl Piece {
    pub fn text(s: impl Into<Bytes>) -> Piece {
        Piece::Text(s.into())
    }
    fn len(&self) -> u64 {
        match self {
            Piece::Text(b) => b.len() as u64,
            Piece::File(_, len) => *len,
        }
    }
}

pub fn size(pieces: &[Piece]) -> u64 {
    pieces.iter().map(Piece::len).sum()
}

/// The whole answer as one text, when it is small and nothing of it is on disk.
pub fn whole(pieces: &[Piece]) -> Option<Bytes> {
    if size(pieces) > IN_MEMORY as u64 {
        return None;
    }
    let mut out = Vec::with_capacity(size(pieces) as usize);
    for p in pieces {
        let Piece::Text(b) = p else { return None };
        out.extend_from_slice(b);
    }
    Some(out.into())
}

pub fn gzip(body: &[u8]) -> Bytes {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(body).and_then(|_| gz.finish()).unwrap_or_default().into()
}

struct Sender {
    left: VecDeque<Piece>,
    at: u64,
    gz: Option<GzEncoder<Vec<u8>>>,
}

impl Sender {
    /// The next stretch of plain text; empty at the end.
    fn plain(&mut self) -> io::Result<Bytes> {
        while let Some(piece) = self.left.front_mut() {
            match piece {
                Piece::Text(b) if b.is_empty() => {}
                Piece::Text(b) => return Ok(b.split_to(b.len().min(CHUNK))),
                Piece::File(_, len) if self.at >= *len => {}
                Piece::File(file, len) => {
                    let mut buf = vec![0; CHUNK.min((*len - self.at) as usize)];
                    let n = read_at(file, &mut buf, self.at)?;
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    buf.truncate(n);
                    self.at += n as u64;
                    return Ok(buf.into());
                }
            }
            self.left.pop_front();
            self.at = 0;
        }
        Ok(Bytes::new())
    }

    fn next(&mut self) -> io::Result<Bytes> {
        if self.gz.is_none() {
            return self.plain();
        }
        loop {
            let text = self.plain()?;
            let Some(gz) = self.gz.as_mut() else { return Ok(text) };
            if text.is_empty() {
                return Ok(self.gz.take().map(GzEncoder::finish).transpose()?.unwrap_or_default().into());
            }
            gz.write_all(&text)?;
            if gz.get_ref().len() >= CHUNK / 4 {
                return Ok(std::mem::take(gz.get_mut()).into());
            }
        }
    }
}

/// Send the pieces one chunk at a time, only as fast as the caller takes them.
pub fn chunks(pieces: Vec<Piece>, gzip: bool) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
    let gz = gzip.then(|| GzEncoder::new(Vec::new(), Compression::fast()));
    stream::try_unfold(Sender { left: pieces.into(), at: 0, gz }, |mut s| async move {
        let work = tokio::task::spawn_blocking(move || s.next().map(|b| (b, s)));
        let (bytes, s) = work.await.map_err(io::Error::other)??;
        Ok((!bytes.is_empty()).then_some((bytes, s)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::TryStreamExt;
    use std::io::Read;

    async fn all(pieces: &[Piece], gzip: bool) -> Vec<u8> {
        let parts: Vec<Bytes> = chunks(pieces.to_vec(), gzip).try_collect().await.unwrap();
        assert!(parts.iter().all(|p| p.len() <= CHUNK * 2));
        parts.concat()
    }

    #[tokio::test]
    async fn a_large_answer_comes_back_whole_from_disk() {
        let mut spill = Spill::new(&std::env::temp_dir()).unwrap();
        let mut wanted = String::from("[");
        for i in 0..40 {
            let text = format!("{i}ही,").repeat(20_000);
            wanted.push_str(&text);
            spill = spill.write(text).await.unwrap();
        }
        wanted.push(']');
        let pieces = [Piece::text("["), spill.piece(), Piece::text(""), Piece::text("]")];
        assert_eq!(size(&pieces), wanted.len() as u64);
        assert!(whole(&pieces).is_none());
        // Two callers can read the same file together.
        let (plain, packed) = tokio::join!(all(&pieces, false), all(&pieces, true));
        assert!(plain == wanted.as_bytes());
        let mut back = String::new();
        flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut back).unwrap();
        assert!(back == wanted && packed.len() < plain.len());
        assert_eq!(whole(&[Piece::text("a"), Piece::text("b")]).unwrap(), "ab");
    }

    #[test]
    fn free_space_is_known() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|n| n > 0));
    }
}
