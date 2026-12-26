//! Reads from a server that may send anything: without end, one byte a minute, or lines as
//! long as memory. Every command gets an amount of bytes and a time, and cannot have more.

use std::{io, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Instant, timeout, timeout_at},
};

use crate::error::{Limit, SourceError};

pub(crate) trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

const PIECE: usize = 16 * 1024;
/// Nothing for so long: the server is gone.
const SILENCE: Duration = Duration::from_secs(60);
/// A server that is slower than this would need days.
const LEAST_BYTES_PER_SECOND: u64 = 8 * 1024;

pub(crate) struct Wire {
    stream: Box<dyn Stream>,
    /// Read, but not used yet, from `start` on.
    buffer: Vec<u8>,
    start: usize,
    bytes: u64,
    until: Instant,
}

fn lost(error: &io::Error) -> SourceError {
    match error.kind() {
        io::ErrorKind::TimedOut => SourceError::Timeout,
        _ => SourceError::Lost,
    }
}

impl Wire {
    pub fn new(stream: Box<dyn Stream>) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
            start: 0,
            bytes: 0,
            until: Instant::now(),
        }
    }

    /// The stream itself, to encrypt it. An error if the server has said more than it was
    /// asked: that text was not encrypted and would count as if it had been.
    pub fn into_plain(self) -> Result<Box<dyn Stream>, SourceError> {
        if self.start < self.buffer.len() {
            return Err(SourceError::Protocol);
        }
        Ok(self.stream)
    }

    /// What the server may send for the next command, and by when.
    pub fn allow(&mut self, bytes: u64, base: Duration) {
        self.bytes = bytes;
        self.until = Instant::now() + base + Duration::from_secs(bytes / LEAST_BYTES_PER_SECOND);
    }

    pub async fn send(&mut self, data: &[u8]) -> Result<(), SourceError> {
        let work = async {
            self.stream.write_all(data).await?;
            self.stream.flush().await
        };
        match timeout(SILENCE, work).await {
            Ok(done) => done.map_err(|error| lost(&error)),
            Err(_) => Err(SourceError::Timeout),
        }
    }

    async fn more(&mut self) -> Result<(), SourceError> {
        if self.start > 0 {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        let before = self.buffer.len();
        self.buffer.reserve(PIECE);
        let until = self.until.min(Instant::now() + SILENCE);
        let read = timeout_at(until, self.stream.read_buf(&mut self.buffer)).await;
        match read {
            Err(_) => Err(SourceError::Timeout),
            Ok(Err(error)) => Err(lost(&error)),
            Ok(Ok(0)) => Err(SourceError::Lost),
            Ok(Ok(_)) => {
                let read = (self.buffer.len() - before) as u64;
                self.bytes = self
                    .bytes
                    .checked_sub(read)
                    .ok_or(SourceError::TooMuch(Limit::Bytes))?;
                Ok(())
            }
        }
    }

    /// The next line without its end.
    pub async fn line(&mut self, most: usize) -> Result<Vec<u8>, SourceError> {
        let mut searched = 0;
        loop {
            let waiting = &self.buffer[self.start..];
            if let Some(end) = waiting[searched..].iter().position(|b| *b == b'\n') {
                let end = searched + end;
                let line = waiting[..end]
                    .strip_suffix(b"\r")
                    .unwrap_or(&waiting[..end]);
                if line.len() > most {
                    return Err(SourceError::TooMuch(Limit::Line));
                }
                let line = line.to_vec();
                self.start += end + 1;
                return Ok(line);
            }
            searched = waiting.len();
            if searched > most + 1 {
                return Err(SourceError::TooMuch(Limit::Line));
            }
            self.more().await?;
        }
    }

    /// Exactly so many bytes. Memory grows with what arrives, not with what was announced.
    pub async fn exact(&mut self, count: usize) -> Result<Vec<u8>, SourceError> {
        let mut data = Vec::new();
        self.pieces(count, |piece| data.extend_from_slice(piece))
            .await?;
        Ok(data)
    }

    /// Reads so many bytes and forgets them.
    pub async fn skip(&mut self, count: usize) -> Result<(), SourceError> {
        self.pieces(count, |_| ()).await
    }

    async fn pieces(
        &mut self,
        mut count: usize,
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), SourceError> {
        // Before the first byte: whoever announces too much is not listened to.
        let waiting = self.buffer.len() - self.start;
        if (count.saturating_sub(waiting)) as u64 > self.bytes {
            return Err(SourceError::TooMuch(Limit::Bytes));
        }
        while count > 0 {
            if self.start == self.buffer.len() {
                self.more().await?;
            }
            let waiting = &self.buffer[self.start..];
            let piece = &waiting[..waiting.len().min(count)];
            each(piece);
            count -= piece.len();
            self.start += piece.len();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{DuplexStream, duplex};

    use super::*;

    const LONG: Duration = Duration::from_secs(1);

    fn wire() -> (Wire, DuplexStream) {
        let (ours, theirs) = duplex(1 << 20);
        let mut wire = Wire::new(Box::new(ours));
        wire.allow(100_000, LONG);
        (wire, theirs)
    }

    #[tokio::test]
    async fn reads_lines_and_bytes_in_any_pieces() {
        let (mut wire, mut server) = wire();
        tokio::spawn(async move {
            for byte in b"one\r\n\r\ntwo\nabc\r\nd" {
                server.write_all(&[*byte]).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        assert_eq!(wire.line(10).await.unwrap(), b"one");
        assert_eq!(wire.line(10).await.unwrap(), b"");
        assert_eq!(wire.line(10).await.unwrap(), b"two");
        assert_eq!(wire.exact(5).await.unwrap(), b"abc\r\n");
        assert_eq!(wire.line(10).await.unwrap_err(), SourceError::Lost);
    }

    #[tokio::test]
    async fn a_line_without_end_is_cut_off() {
        let (mut wire, mut server) = wire();
        server.write_all(&[b'a'; 50_000]).await.unwrap();
        let error = wire.line(1000).await.unwrap_err();
        assert_eq!(error, SourceError::TooMuch(Limit::Line));
    }

    #[tokio::test]
    async fn more_than_allowed_is_refused_before_it_is_read() {
        let (mut wire, _server) = wire();
        let error = wire.exact(4_000_000_000).await.unwrap_err();
        assert_eq!(error, SourceError::TooMuch(Limit::Bytes));
    }

    #[tokio::test]
    async fn endless_lines_use_up_what_is_allowed() {
        let (mut wire, mut server) = wire();
        tokio::spawn(async move { while server.write_all(b"* OK more\r\n").await.is_ok() {} });
        let error = loop {
            if let Err(error) = wire.line(100).await {
                break error;
            }
        };
        assert_eq!(error, SourceError::TooMuch(Limit::Bytes));
    }

    #[tokio::test(start_paused = true)]
    async fn a_trickle_does_not_buy_time() {
        let (mut wire, mut server) = wire();
        tokio::spawn(async move {
            while server.write_all(b"a").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
        });
        let begin = Instant::now();
        assert_eq!(wire.line(1000).await.unwrap_err(), SourceError::Timeout);
        assert!(begin.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn what_was_said_before_the_encryption_does_not_count() {
        let (mut wire, mut server) = wire();
        server.write_all(b"+OK go\r\n+OK forged\r\n").await.unwrap();
        wire.line(100).await.unwrap();
        assert!(matches!(wire.into_plain(), Err(SourceError::Protocol)));
    }
}
