//! Loopback-only HTTP/1.1 GET and RFC 6455 WebSocket client for Chrome DevTools.
//! Hand-written so `multibotd` stays free of TLS and WebSocket crates (Hard Invariant #4).

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const OP_CONTINUATION: u8 = 0x0;
pub(crate) const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const WEBSOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// SHA-1 (RFC 3174), used only for the WebSocket accept key.
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *state = state.wrapping_add(value);
        }
    }
    let mut digest = [0u8; 20];
    for (chunk, value) in digest.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    digest
}

pub(crate) fn accept_key(key: &str) -> String {
    STANDARD.encode(sha1(format!("{key}{WEBSOCKET_GUID}").as_bytes()))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) fin: bool,
    pub(crate) opcode: u8,
    pub(crate) payload: Vec<u8>,
}

/// Encodes one final frame. Clients must mask; servers (the test fake) must not.
pub(crate) fn encode_frame(opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode);
    let mask_bit = if mask.is_some() { 0x80 } else { 0 };
    match payload.len() {
        len @ 0..=125 => frame.push(mask_bit | len as u8),
        len @ 126..=0xFFFF => {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    match mask {
        Some(key) => {
            frame.extend_from_slice(&key);
            frame.extend(payload.iter().enumerate().map(|(i, byte)| byte ^ key[i % 4]));
        }
        None => frame.extend_from_slice(payload),
    }
    frame
}

/// Decodes one frame from the front of `buffer`, or `None` until enough bytes arrived.
pub(crate) fn decode_frame(buffer: &[u8]) -> Result<Option<(Frame, usize)>> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    ensure!(
        buffer[0] & 0x70 == 0,
        "WebSocket extensions are not supported"
    );
    let fin = buffer[0] & 0x80 != 0;
    let opcode = buffer[0] & 0x0F;
    let masked = buffer[1] & 0x80 != 0;
    let (len, mut offset) = match buffer[1] & 0x7F {
        126 => {
            if buffer.len() < 4 {
                return Ok(None);
            }
            (u64::from(u16::from_be_bytes([buffer[2], buffer[3]])), 4)
        }
        127 => {
            if buffer.len() < 10 {
                return Ok(None);
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&buffer[2..10]);
            (u64::from_be_bytes(bytes), 10)
        }
        len => (u64::from(len), 2),
    };
    ensure!(
        len <= MAX_MESSAGE_BYTES as u64,
        "WebSocket frame exceeds 8 MiB"
    );
    let len = len as usize;
    let mask = if masked {
        if buffer.len() < offset + 4 {
            return Ok(None);
        }
        let key = [
            buffer[offset],
            buffer[offset + 1],
            buffer[offset + 2],
            buffer[offset + 3],
        ];
        offset += 4;
        Some(key)
    } else {
        None
    };
    if buffer.len() < offset + len {
        return Ok(None);
    }
    let mut payload = buffer[offset..offset + len].to_vec();
    if let Some(key) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i % 4];
        }
    }
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload,
        },
        offset + len,
    )))
}

/// Connects only to an IPv4 or IPv6 loopback address, failing fast when nothing listens.
pub(crate) async fn connect_loopback(addr: SocketAddr, wait: Duration) -> Result<TcpStream> {
    ensure!(
        addr.ip().is_loopback(),
        "VPS Computer Chrome must be on loopback"
    );
    tokio::time::timeout(wait, TcpStream::connect(addr))
        .await
        .context("VPS Computer Chrome did not accept a connection")?
        .context("VPS Computer Chrome is not reachable")
}

/// Reads an HTTP head; returns it plus any bytes that arrived after the blank line.
pub(crate) async fn read_head(stream: &mut TcpStream) -> Result<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok((String::from_utf8_lossy(&buffer).into_owned(), rest));
        }
        ensure!(buffer.len() <= MAX_HEAD_BYTES, "HTTP head too large");
        let read = stream.read(&mut chunk).await?;
        ensure!(read > 0, "Connection closed during HTTP head");
        buffer.extend_from_slice(&chunk[..read]);
    }
}

pub(crate) fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then_some(value.trim())
    })
}

fn status_code(head: &str) -> Option<&str> {
    head.lines().next()?.split_whitespace().nth(1)
}

fn validate_request_path(path: &str) -> Result<()> {
    ensure!(
        path.starts_with('/') && path.bytes().all(|byte| byte.is_ascii_graphic()),
        "Invalid DevTools path"
    );
    Ok(())
}

/// `GET <path>` against the loopback DevTools HTTP server, returning the JSON body.
pub(crate) async fn http_get_json(addr: SocketAddr, path: &str) -> Result<serde_json::Value> {
    validate_request_path(path)?;
    let mut stream = connect_loopback(addr, Duration::from_secs(2)).await?;
    // An IP-literal Host passes Chrome's DNS-rebinding check.
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let (head, mut body) = read_head(&mut stream).await?;
    ensure!(
        status_code(&head) == Some("200"),
        "DevTools HTTP request failed"
    );
    let wanted = header(&head, "content-length").and_then(|len| len.parse::<usize>().ok());
    let mut chunk = [0u8; 4096];
    while wanted.is_none_or(|wanted| body.len() < wanted) {
        ensure!(body.len() <= 1024 * 1024, "DevTools HTTP response too large");
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(serde_json::from_slice(&body)?)
}

/// xorshift64*: WebSocket keys and masks need unpredictability against proxies, not secrecy.
fn next_random(seed: &mut u64) -> u64 {
    *seed ^= *seed >> 12;
    *seed ^= *seed << 25;
    *seed ^= *seed >> 27;
    seed.wrapping_mul(0x2545F4914F6CDD1D)
}

pub(crate) struct WebSocket {
    stream: TcpStream,
    buffer: Vec<u8>,
    seed: u64,
}

impl WebSocket {
    pub(crate) async fn connect(addr: SocketAddr, path: &str) -> Result<Self> {
        validate_request_path(path)?;
        let mut stream = connect_loopback(addr, Duration::from_secs(2)).await?;
        let mut seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos() as u64)
            ^ (u64::from(std::process::id()) << 32)
            | 1;
        let mut key = [0u8; 16];
        key[..8].copy_from_slice(&next_random(&mut seed).to_le_bytes());
        key[8..].copy_from_slice(&next_random(&mut seed).to_le_bytes());
        let key = STANDARD.encode(key);
        // No Origin header: Chrome rejects browser origins unless --remote-allow-origins is set.
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        let (head, buffer) = read_head(&mut stream).await?;
        ensure!(
            status_code(&head) == Some("101"),
            "VPS Computer Chrome refused the DevTools WebSocket"
        );
        ensure!(
            header(&head, "sec-websocket-accept") == Some(accept_key(&key).as_str()),
            "Invalid WebSocket accept key"
        );
        Ok(Self {
            stream,
            buffer,
            seed,
        })
    }

    async fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let mask = (next_random(&mut self.seed) as u32).to_le_bytes();
        let frame = encode_frame(opcode, payload, Some(mask));
        self.stream.write_all(&frame).await?;
        Ok(())
    }

    pub(crate) async fn send_text(&mut self, text: &str) -> Result<()> {
        self.send(OP_TEXT, text.as_bytes()).await
    }

    async fn read_frame(&mut self) -> Result<Frame> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if let Some((frame, used)) = decode_frame(&self.buffer)? {
                self.buffer.drain(..used);
                return Ok(frame);
            }
            let read = self.stream.read(&mut chunk).await?;
            ensure!(read > 0, "Browser CDP connection closed");
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    /// Next complete text or binary message, answering pings and joining fragments.
    pub(crate) async fn recv_text(&mut self) -> Result<String> {
        let mut message: Option<Vec<u8>> = None;
        loop {
            let frame = self.read_frame().await?;
            match frame.opcode {
                OP_PING => self.send(OP_PONG, &frame.payload).await?,
                OP_PONG => {}
                OP_CLOSE => bail!("Browser CDP connection closed"),
                OP_TEXT | OP_BINARY | OP_CONTINUATION => {
                    ensure!(
                        (frame.opcode == OP_CONTINUATION) == message.is_some(),
                        "Unexpected WebSocket continuation frame"
                    );
                    let data = message.get_or_insert_with(Vec::new);
                    data.extend_from_slice(&frame.payload);
                    ensure!(
                        data.len() <= MAX_MESSAGE_BYTES,
                        "Browser CDP message exceeds 8 MiB"
                    );
                    if frame.fin {
                        let data = message.take().unwrap_or_default();
                        return String::from_utf8(data).context("Browser CDP sent invalid UTF-8");
                    }
                }
                opcode => bail!("Unknown WebSocket opcode {opcode}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_and_accept_key_match_rfc_vectors() {
        let hex = |bytes: [u8; 20]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // RFC 6455 section 1.3 worked example.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn frames_roundtrip_masked_and_unmasked_at_every_length_class() {
        for len in [0, 5, 125, 126, 1000, 0xFFFF, 0x1_0000, 70_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            for mask in [None, Some([1, 2, 3, 4])] {
                let encoded = encode_frame(OP_TEXT, &payload, mask);
                for cut in [0, 1, encoded.len() / 2, encoded.len() - 1] {
                    assert_eq!(decode_frame(&encoded[..cut]).unwrap(), None);
                }
                let mut stream = encoded.clone();
                stream.extend_from_slice(&encode_frame(OP_PING, b"next", None));
                let (frame, used) = decode_frame(&stream).unwrap().unwrap();
                assert_eq!(used, encoded.len());
                assert_eq!(
                    frame,
                    Frame {
                        fin: true,
                        opcode: OP_TEXT,
                        payload: payload.clone()
                    }
                );
                assert_eq!(decode_frame(&stream[used..]).unwrap().unwrap().0.payload, b"next");
            }
        }
        // The RFC's masked "Hello" sample frame.
        let sample = [
            0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
        ];
        assert_eq!(
            encode_frame(OP_TEXT, b"Hello", Some([0x37, 0xfa, 0x21, 0x3d])),
            sample
        );
        assert_eq!(decode_frame(&sample).unwrap().unwrap().0.payload, b"Hello");
        let mut huge = vec![0x81, 127];
        huge.extend_from_slice(&(u64::MAX).to_be_bytes());
        assert!(decode_frame(&huge).is_err());
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let head = "HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: abc=\r\n\r\n";
        assert_eq!(header(head, "sec-websocket-accept"), Some("abc="));
        assert_eq!(status_code(head), Some("101"));
        assert!(validate_request_path("/devtools/browser/x y").is_err());
        assert!(validate_request_path("/json/version").is_ok());
    }
}
