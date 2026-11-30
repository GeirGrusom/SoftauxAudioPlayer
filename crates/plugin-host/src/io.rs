//! The input stream a decoder plugin reads its file through.
//!
//! A decoder is handed one stream, over the one file it was asked to open.
//! The stream can be read and repositioned and nothing else: there is no way
//! to write, to learn the file's name or path, or to reach another file.

use std::io::{Read, Seek, SeekFrom};

use wasmtime::component::Resource;

use crate::bindings::io::{self as wit, IoError};
use crate::host_state::HostState;

/// The most bytes one `read` returns, whatever the plugin asks for. It bounds
/// the memory the host allocates on a plugin's say-so.
pub const MAX_READ: u32 = 1024 * 1024;

const MESSAGE_LIMIT: usize = 200;

/// Something a stream can be opened over: a file, or bytes in memory in tests.
pub trait Source: Read + Seek + Send {}

impl<T: Read + Seek + Send> Source for T {}

/// One open stream. This is the host's side of the WIT resource `input-stream`.
pub struct InputStream {
    source: Box<dyn Source>,
    position: u64,
    size: u64,
    /// Bytes the plugin may still read, when the stream is limited. A stream
    /// handed to `probe` is, so that probing cannot read a whole file.
    remaining: Option<u64>,
}

impl InputStream {
    /// A stream over all of `source`, positioned at its start.
    pub fn new(mut source: Box<dyn Source>) -> std::io::Result<Self> {
        let size = source.seek(SeekFrom::End(0))?;
        source.seek(SeekFrom::Start(0))?;
        Ok(Self {
            source,
            position: 0,
            size,
            remaining: None,
        })
    }

    /// As [`InputStream::new`], but at most `bytes` bytes can be read from it
    /// in total.
    pub fn limited(source: Box<dyn Source>, bytes: u64) -> std::io::Result<Self> {
        let mut stream = Self::new(source)?;
        stream.remaining = Some(bytes);
        Ok(stream)
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Reads up to `max_bytes` from the current position and advances it. An
    /// empty result means the end of the file.
    pub fn read(&mut self, max_bytes: u32) -> Result<Vec<u8>, IoError> {
        let mut wanted = u64::from(max_bytes.min(MAX_READ)).min(self.size - self.position);
        if let Some(remaining) = self.remaining {
            if remaining == 0 && wanted > 0 {
                return Err(IoError::Failed(
                    "the read limit of this stream is used up".into(),
                ));
            }
            wanted = wanted.min(remaining);
        }

        let mut bytes = vec![0; wanted as usize];
        let mut filled = 0;
        while filled < bytes.len() {
            match self.source.read(&mut bytes[filled..]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(failed(&error)),
            }
        }
        bytes.truncate(filled);
        self.position += filled as u64;
        if let Some(remaining) = &mut self.remaining {
            *remaining -= filled as u64;
        }
        Ok(bytes)
    }

    /// Moves to an absolute byte position, which may be the end of the file
    /// but not beyond it.
    pub fn seek(&mut self, position: u64) -> Result<(), IoError> {
        if position > self.size {
            return Err(IoError::OutOfRange);
        }
        self.source
            .seek(SeekFrom::Start(position))
            .map_err(|error| failed(&error))?;
        self.position = position;
        Ok(())
    }
}

fn failed(error: &std::io::Error) -> IoError {
    IoError::Failed(error.to_string().chars().take(MESSAGE_LIMIT).collect())
}

impl wit::Host for HostState {}

impl wit::HostInputStream for HostState {
    fn read(&mut self, stream: Resource<InputStream>, max_bytes: u32) -> Result<Vec<u8>, IoError> {
        self.stream(&stream)?.read(max_bytes)
    }

    fn seek(&mut self, stream: Resource<InputStream>, position: u64) -> Result<(), IoError> {
        self.stream(&stream)?.seek(position)
    }

    fn position(&mut self, stream: Resource<InputStream>) -> u64 {
        self.stream(&stream).map_or(0, |stream| stream.position())
    }

    fn size(&mut self, stream: Resource<InputStream>) -> u64 {
        self.stream(&stream).map_or(0, |stream| stream.size())
    }

    fn drop(&mut self, stream: Resource<InputStream>) -> wasmtime::Result<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}

impl HostState {
    fn stream(&mut self, stream: &Resource<InputStream>) -> Result<&mut InputStream, IoError> {
        self.table
            .get_mut(stream)
            .map_err(|_| IoError::Failed("the stream is closed".into()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn stream(bytes: &[u8]) -> InputStream {
        InputStream::new(Box::new(Cursor::new(bytes.to_vec()))).unwrap()
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn read_returns_the_bytes_at_the_start_of_the_file() {
        let mut stream = stream(b"abcdef");

        assert_eq!(stream.read(4), Ok(b"abcd".to_vec()));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn second_read_continues_where_the_first_ended() {
        let mut stream = stream(b"abcdef");
        stream.read(4).unwrap();

        assert_eq!(stream.read(4), Ok(b"ef".to_vec()));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn read_at_the_end_of_the_file_returns_no_bytes() {
        let mut stream = stream(b"abc");
        stream.read(3).unwrap();

        assert_eq!(stream.read(3), Ok(Vec::new()));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn position_after_a_read_is_the_number_of_bytes_read() {
        let mut stream = stream(b"abcdef");
        stream.read(4).unwrap();

        assert_eq!(stream.position(), 4);
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn size_is_the_length_of_the_file() {
        assert_eq!(stream(b"abcdef").size(), 6);
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn read_after_a_seek_returns_the_bytes_at_that_position() {
        let mut stream = stream(b"abcdef");
        stream.seek(3).unwrap();

        assert_eq!(stream.read(2), Ok(b"de".to_vec()));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn seek_to_the_end_of_the_file_is_accepted() {
        let mut stream = stream(b"abc");

        assert_eq!(stream.seek(3), Ok(()));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn seek_beyond_the_end_of_the_file_returns_out_of_range() {
        let mut stream = stream(b"abc");

        assert_eq!(stream.seek(4), Err(IoError::OutOfRange));
    }

    // nornheim: SOFT-9/AC8
    #[test]
    fn position_after_a_refused_seek_is_where_it_was() {
        let mut stream = stream(b"abcdef");
        stream.seek(2).unwrap();
        let _ = stream.seek(100);

        assert_eq!(stream.position(), 2);
    }

    // nornheim: SOFT-9
    #[test]
    fn read_larger_than_the_maximum_returns_the_maximum() {
        let mut stream = stream(&vec![0; MAX_READ as usize + 10]);

        assert_eq!(stream.read(u32::MAX).unwrap().len(), MAX_READ as usize);
    }

    // nornheim: SOFT-9
    #[test]
    fn limited_stream_returns_only_the_bytes_within_its_limit() {
        let mut stream =
            InputStream::limited(Box::new(Cursor::new(b"abcdef".to_vec())), 4).unwrap();

        assert_eq!(stream.read(6), Ok(b"abcd".to_vec()));
    }

    // nornheim: SOFT-9
    #[test]
    fn read_from_a_limited_stream_whose_limit_is_used_up_fails() {
        let mut stream =
            InputStream::limited(Box::new(Cursor::new(b"abcdef".to_vec())), 4).unwrap();
        stream.read(4).unwrap();

        assert_eq!(
            stream.read(1),
            Err(IoError::Failed(
                "the read limit of this stream is used up".into()
            ))
        );
    }
}
