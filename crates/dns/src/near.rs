//! Plain DNS, for a resolver of our own on a private network. Blocklists do not answer the
//! big public ones that [`Resolver`](crate::Resolver) asks.

use std::{io, net::SocketAddr, time::Duration};

use tokio::{net::UdpSocket, time::timeout};

/// A resolver that begins at the root needs longer than one with a full cache.
const PATIENCE: Duration = Duration::from_secs(6);
const ATTEMPTS: usize = 2;
/// The largest answer without extensions of the protocol.
const MAX_ANSWER: usize = 512;
const HEADER: usize = 12;
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;

/// Never ask one that is not ours: the way there is not protected.
#[derive(Clone, Copy, Debug)]
pub struct NearResolver {
    address: SocketAddr,
}

impl NearResolver {
    #[must_use]
    pub const fn new(address: SocketAddr) -> Self {
        Self { address }
    }

    /// The IPv4 addresses of a name. A name that does not exist has none. None: there was no
    /// usable answer.
    pub async fn addresses(&self, name: &str) -> Option<Vec<String>> {
        let question = question(name)?;
        for _ in 0..ATTEMPTS {
            match timeout(PATIENCE, self.ask(&question)).await {
                Ok(Ok(answer)) => return answer,
                Ok(Err(error)) => tracing::warn!(?name, %error, "own DNS resolver failed"),
                Err(_) => tracing::warn!(?name, "own DNS resolver gives no answer"),
            }
        }
        None
    }

    async fn ask(&self, question: &[u8]) -> io::Result<Option<Vec<String>>> {
        let from = if self.address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(from).await?;
        // From here on the system drops what others send.
        socket.connect(self.address).await?;
        let id = resellermail_crypto::random_bytes::<2>().map_err(io::Error::other)?;
        let query = [&id, question].concat();
        socket.send(&query).await?;
        let mut buffer = [0; MAX_ANSWER];
        loop {
            let size = socket.recv(&mut buffer).await?;
            let answer = &buffer[..size];
            // An answer to an earlier question is not ours.
            if answer.starts_with(&id) {
                return Ok(read(answer, query.len()));
            }
        }
    }
}

/// Everything after the number of the question.
fn question(name: &str) -> Option<Vec<u8>> {
    // Recursion wanted, one question.
    let mut query = vec![1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.trim_end_matches('.').split('.') {
        let length = u8::try_from(label.len()).ok()?;
        if !(1..=63).contains(&length) {
            return None;
        }
        query.push(length);
        query.extend(label.as_bytes());
    }
    query.push(0);
    query.extend(TYPE_A.to_be_bytes());
    query.extend(CLASS_IN.to_be_bytes());
    (query.len() <= 255 + 14).then_some(query)
}

fn number(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

/// The position behind a name. Its text does not matter: aliases are followed for us.
fn behind_name(data: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = *data.get(at)?;
        match length {
            0 => return Some(at + 1),
            1..=63 => at += usize::from(length) + 1,
            192.. => return Some(at + 2),
            _ => return None,
        }
    }
}

fn read(data: &[u8], question_ends: usize) -> Option<Vec<String>> {
    let flags = number(data, 2)?;
    let (is_answer, is_cut, code) = (flags & 0x8000 != 0, flags & 0x0200 != 0, flags & 0xf);
    // A part of the addresses proves nothing.
    if !is_answer || is_cut || question_ends < HEADER {
        return None;
    }
    match code {
        0 => {}
        3 => return Some(Vec::new()),
        _ => return None,
    }
    let (mut at, mut found) = (question_ends, Vec::new());
    for _ in 0..number(data, 6)? {
        at = behind_name(data, at)?;
        let (kind, length) = (number(data, at)?, usize::from(number(data, at + 8)?));
        let value = data.get(at + 10..at + 10 + length)?;
        if kind == TYPE_A {
            let address: [u8; 4] = value.try_into().ok()?;
            found.push(std::net::Ipv4Addr::from(address).to_string());
        }
        at += 10 + length;
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers each question with these bytes behind the question, and these flags.
    async fn server(flags: [u8; 2], answers: u8, records: &'static [u8]) -> NearResolver {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0; 512];
            while let Ok((size, from)) = socket.recv_from(&mut buffer).await {
                let mut answer = buffer[..size].to_vec();
                answer[2..4].copy_from_slice(&flags);
                answer[7] = answers;
                answer.extend(records);
                // First one that belongs to another question.
                let mut foreign = answer.clone();
                foreign[0] ^= 1;
                socket.send_to(&foreign, from).await.unwrap();
                socket.send_to(&answer, from).await.unwrap();
            }
        });
        NearResolver::new(address)
    }

    const FINE: [u8; 2] = [0x81, 0x80];

    #[tokio::test]
    async fn reads_addresses_behind_an_alias() {
        let records = b"\xc0\x0c\0\x05\0\x01\0\0\0\x09\0\x04\x01a\xc0\x0c\
            \x01a\xc0\x0c\0\x01\0\x01\0\0\0\x09\0\x04\x7f\0\0\x02\
            \x01a\xc0\x0c\0\x01\0\x01\0\0\0\x09\0\x04\x7f\0\0\x0a";
        let found = server(FINE, 3, records).await;
        let found = found.addresses("2.0.0.127.bl.example").await;
        assert_eq!(found.unwrap(), ["127.0.0.2", "127.0.0.10"]);
    }

    #[tokio::test]
    async fn no_such_name_is_an_answer_and_a_failure_is_none() {
        for (flags, expected) in [
            ([0x81, 0x83], Some(Vec::new())),
            (FINE, Some(Vec::new())),
            // The server failed, refuses, or had more to say.
            ([0x81, 0x82], None),
            ([0x81, 0x85], None),
            ([0x83, 0x80], None),
            // Not an answer.
            ([0x01, 0x00], None),
        ] {
            let resolver = server(flags, 0, b"").await;
            assert_eq!(
                resolver.addresses("bl.example").await,
                expected,
                "{flags:?}"
            );
        }
    }

    #[tokio::test]
    async fn broken_answers_are_none() {
        for (count, records) in [
            (1, &b""[..]),
            (1, b"\xc0\x0c\0\x01\0\x01\0\0\0\x09\0\x04\x7f\0"),
            (1, b"\xc0\x0c\0\x01\0\x01\0\0\0\x09\0\x03\x7f\0\0"),
            (1, b"\x80\0\x01"),
            (200, b"\xc0\x0c\0\x01\0\x01\0\0\0\x09\0\x04\x7f\0\0\x02"),
        ] {
            let resolver = server(FINE, count, records).await;
            assert_eq!(resolver.addresses("bl.example").await, None, "{records:?}");
        }
    }

    #[tokio::test]
    async fn names_that_cannot_exist_are_not_asked() {
        let resolver = server(FINE, 0, b"").await;
        for name in ["", "a..b", &"a".repeat(64), &"a.".repeat(140)] {
            assert_eq!(resolver.addresses(name).await, None, "{name}");
        }
    }
}
