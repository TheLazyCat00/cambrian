//! Reads the body of an answer that may have been sent compressed.
//!
//! The browser asks every server for Brotli or gzip ([`ACCEPTED`]) and
//! unpacks what comes. That is done here and not by the HTTP library, which
//! would not say how many bytes crossed the network: the developer tools
//! show that number, and the slower network they imitate goes by it.

use std::io::{self, Read};

use brotli_decompressor::Decompressor;
use flate2::read::MultiGzDecoder;
use platform_render::network::Arriving;
use ureq::http::{HeaderMap, Method, Response, StatusCode, header};

/// The compressions the browser reads, as it tells a server, best first.
pub const ACCEPTED: &str = "br, gzip";

/// Counts what is read through it.
struct Counted<R> {
    body: R,
    passed: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.body.read(buffer)?;
        self.passed += read as u64;
        Ok(read)
    }
}

enum Coding<R: Read> {
    Plain(Counted<R>),
    Gzip(Box<MultiGzDecoder<Counted<R>>>),
    Brotli(Box<Decompressor<Counted<R>>>),
}

/// A body as it was before it was compressed.
pub struct Unpacked<R: Read> {
    coding: Coding<R>,
    /// How much more may come out. A small answer can unpack to an enormous
    /// one, so this is checked on what comes out as well as what goes in.
    room: u64,
}

impl<R: Read> Unpacked<R> {
    /// `name` is the answer's `Content-Encoding`. One the browser did not
    /// ask for is not unpacked.
    fn new(body: R, name: &str, limit: u64) -> Self {
        let body = Counted { body, passed: 0 };
        let name = name.trim();
        let coding = if name.eq_ignore_ascii_case("br") {
            Coding::Brotli(Box::new(Decompressor::new(body, 16 << 10)))
        } else if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
            Coding::Gzip(Box::new(MultiGzDecoder::new(body)))
        } else {
            Coding::Plain(body)
        };
        Self {
            coding,
            room: limit,
        }
    }

    fn read_any(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match &mut self.coding {
            Coding::Plain(body) => body.read(buffer),
            Coding::Gzip(body) => body.read(buffer),
            Coding::Brotli(body) => {
                let read = body.read(buffer)?;
                if read > 0 || buffer.is_empty() {
                    return Ok(read);
                }
                // Brotli marks its own end, and the decoder stops there.
                // Reading on finds out whether the body ends there too: it
                // may have been cut short, or have something after it.
                if body.read(buffer)? > 0 || body.get_mut().read(&mut [0])? > 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "there is more after the end of the compressed body",
                    ));
                }
                Ok(0)
            }
        }
    }
}

impl<R: Read> Read for Unpacked<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.room == 0 {
            // Full, which is fine if that was all.
            return match self.read_any(&mut [0])? {
                0 => Ok(0),
                _ => Err(io::Error::other("the answer is larger than is allowed")),
            };
        }
        let most = buffer
            .len()
            .min(usize::try_from(self.room).unwrap_or(usize::MAX));
        let read = self.read_any(&mut buffer[..most])?;
        self.room -= read as u64;
        Ok(read)
    }
}

impl<R: Read> Arriving for Unpacked<R> {
    fn crossed(&self) -> u64 {
        match &self.coding {
            Coding::Plain(body) => body.passed,
            Coding::Gzip(body) => body.get_ref().passed,
            Coding::Brotli(body) => body.get_ref().passed,
        }
    }
}

/// The body of an answer to a `method` request, unpacked. Neither what
/// crosses the network nor what it unpacks to may be more than `limit`.
pub fn body(
    response: Response<ureq::Body>,
    method: &Method,
    limit: u64,
) -> Unpacked<impl Read + Send + use<>> {
    // An answer without a body may still say how it would be compressed.
    let empty = method == Method::HEAD
        || matches!(
            response.status(),
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED
        )
        || response.body().content_length() == Some(0);
    let name = match empty {
        true => String::new(),
        false => coding_of(response.headers()).to_owned(),
    };
    let body = response.into_body().into_with_config().limit(limit);
    Unpacked::new(body.reader(), &name, limit)
}

fn coding_of(headers: &HeaderMap) -> &str {
    headers
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use super::*;

    /// 3000 times `a`, compressed by the `brotli` program.
    pub const BROTLI: &[u8] = b"\x1b\xb7\x0b\xf8\x25\xc2\xe2\xb1\x40\x20\x6e\x00\x00";

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        packed.write_all(bytes).unwrap();
        packed.finish().unwrap()
    }

    fn all(packed: &[u8], name: &str, limit: u64) -> io::Result<(Vec<u8>, u64)> {
        let mut body = Unpacked::new(packed, name, limit);
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes)?;
        Ok((bytes, body.crossed()))
    }

    #[test]
    fn a_body_is_unpacked_and_what_crossed_the_network_is_counted() {
        let whole = vec![b'a'; 3000];
        let gzipped = gzip(&whole);
        for (packed, name) in [
            (BROTLI, "br"),
            (BROTLI, " BR "),
            (&gzipped[..], "gzip"),
            (&gzipped[..], "X-Gzip"),
            (&whole[..], ""),
            (&whole[..], "identity"),
        ] {
            let (bytes, crossed) = all(packed, name, 3000).unwrap();
            assert!(bytes == whole, "{name}");
            assert_eq!(crossed, packed.len() as u64, "{name}");
        }
        // One nobody asked for is handed on as it came.
        assert_eq!(all(b"as it is", "zstd", 100).unwrap().0, b"as it is");
    }

    #[test]
    fn a_body_that_is_damaged_cut_short_or_too_large_is_refused() {
        let whole = vec![b'a'; 3000];
        for (packed, name) in [(BROTLI.to_vec(), "br"), (gzip(&whole), "gzip")] {
            assert!(all(&packed, name, 2999).is_err(), "{name}: too large");
            let short = &packed[..packed.len() - 1];
            assert!(all(short, name, 3000).is_err(), "{name}: cut short");
            let more = [&packed[..], b"more"].concat();
            assert!(all(&more, name, 3000).is_err(), "{name}: more after it");
            assert!(all(b"not packed", name, 3000).is_err(), "{name}: not that");
        }
        assert!(all(&whole, "", 2999).is_err());
    }

    #[test]
    fn a_compressed_body_with_nothing_in_it_still_took_some_of_the_network() {
        use platform_render::network::{Asked, Initiator, NetworkLog, Recorded};

        let log = NetworkLog::default();
        let id = log.begin(Asked {
            initiator: Initiator::App,
            method: "GET",
            url: "https://a.example/",
            headers: Vec::new(),
            body: &[],
        });
        let packed = gzip(b"");
        let body = Unpacked::new(&packed[..], "gzip", 100);
        let mut bytes = Vec::new();
        Recorded::new(body, log.clone(), id)
            .read_to_end(&mut bytes)
            .unwrap();
        assert!(bytes.is_empty());
        assert_eq!(log.exchanges()[0].transferred(), packed.len() as u64);
    }

    /// Gives one piece at a time and then fails, as a server that has sent
    /// part of a document and not the rest.
    struct Pieces(Vec<Vec<u8>>);

    impl Read for Pieces {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(io::Error::other("nothing more yet"));
            }
            let piece = self.0.remove(0);
            buffer[..piece.len()].copy_from_slice(&piece);
            Ok(piece.len())
        }
    }

    #[test]
    fn what_has_come_of_a_compressed_document_is_read_before_the_rest_comes() {
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        packed.write_all(b"the first part").unwrap();
        packed.flush().unwrap();
        // "hello world" as a part of its own, as a server that flushes sends it.
        let brotli = b"\xA0\x00\x10hello world".to_vec();
        for (packed, name, part) in [
            (packed.get_ref().clone(), "gzip", &b"the first part"[..]),
            (brotli, "br", b"hello world"),
        ] {
            let mut body = Unpacked::new(Pieces(vec![packed]), name, 100);
            let mut start = vec![0; part.len()];
            body.read_exact(&mut start).unwrap();
            assert_eq!(start, part, "{name}");
        }
    }
}
