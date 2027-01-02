//! What the browser does on an app's behalf, because the app's own process
//! can reach nothing: requests to the app's origin, and the origin's store.
//!
//! Everything asked for here comes from a process that runs code from the
//! web, so each request is checked against the origin the browser itself
//! recorded for that process, never against anything the process says.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use platform_host::storage::Storage;
use platform_host::{Method, Request, Response};
use platform_render::network::{Asked, Initiator, NetworkLog, Recorded};
use ureq::http::header;

use crate::unpack;

// Not every program built with this file follows links.
#[allow(unused_imports)]
pub use platform_host::address::{origin, resolve, resolve_link};

/// The largest response body an app is handed.
const MAX_RESPONSE: u64 = 16 << 20;
/// The most headers passed on in either direction.
const MAX_HEADERS: usize = 100;

/// Headers the browser sets itself, or that would change whose request this is.
fn is_reserved(name: &str) -> bool {
    const RESERVED: [&str; 10] = [
        "host",
        // The browser unpacks what comes, so it says what it can unpack.
        "accept-encoding",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
        "te",
        "trailer",
        "proxy-authorization",
        "proxy-connection",
    ];
    RESERVED
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

/// A request's method as it is written.
pub fn method_name(method: Method) -> &'static str {
    match method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Delete => "DELETE",
    }
}

/// Headers as the network log keeps them. Values that are not text are
/// shown as far as they can be.
pub fn headers_of(headers: &ureq::http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.to_string(), value)
        })
        .collect()
}

/// Makes a request for an app loaded from `origin`. Blocks. The request is
/// written to `log` as the browser made it, or as the app asked for it if
/// the browser would not make it.
pub fn fetch(origin: &str, request: Request, log: &NetworkLog) -> Result<Response, String> {
    let method = method_name(request.method);
    let body = request.body.unwrap_or_default();
    let refuse = |headers, why: String| {
        let asked = Asked {
            initiator: Initiator::App,
            method,
            url: &request.url,
            headers,
            body: &body,
        };
        log.refused(asked, why.clone());
        why
    };
    let uri = resolve(origin, &request.url).map_err(|why| refuse(request.headers.clone(), why))?;
    let url = uri.to_string();
    let mut builder = ureq::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("accept-encoding", unpack::ACCEPTED);
    // The headers the browser passes on: the app's, less the reserved ones.
    let mut sent = Vec::new();
    for (name, value) in request.headers.iter().take(MAX_HEADERS) {
        if !is_reserved(name) {
            builder = builder.header(name, value);
            sent.push((name.clone(), value.clone()));
        }
    }
    let request = builder
        .body(body.clone())
        .map_err(|error| refuse(sent.clone(), format!("the request is not valid: {error}")))?;
    let id = log.begin(Asked {
        initiator: Initiator::App,
        method,
        url: &url,
        headers: sent.clone(),
        body: &body,
    });
    let fail = |why: String| {
        log.failed(id, why.clone());
        why
    };

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        // A redirect could lead to another origin. The app is handed the
        // redirect itself and can ask again if it leads somewhere it may go.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .into();
    log.leave();
    let asked_with = request.method().clone();
    let response = agent
        .run(request)
        .map_err(|error| fail(error.to_string()))?;
    // The log is the user's, and shows the answer whole; the app is not
    // shown everything in it.
    let status = response.status().as_u16();
    log.answered(id, status, headers_of(response.headers()));
    let headers = response
        .headers()
        .iter()
        // Cookies the server sets are not the app's to read, and how the
        // body was sent does not describe the one the app is handed.
        .filter(|(name, _)| {
            ![
                header::SET_COOKIE,
                header::CONTENT_ENCODING,
                header::CONTENT_LENGTH,
            ]
            .contains(name)
        })
        .take(MAX_HEADERS)
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
        .collect();
    let arriving = unpack::body(response, &asked_with, MAX_RESPONSE);
    let mut body = Vec::new();
    // Writes down how it ended, well or not.
    Recorded::new(arriving, log.clone(), id)
        .read_to_end(&mut body)
        .map_err(|error| error.to_string())?;
    Ok(Response {
        status,
        headers,
        body,
    })
}

/// Where origins' stores are kept between runs.
pub fn default_storage_directory() -> Option<PathBuf> {
    // On Windows, the folder that stays on this computer: a browser's
    // profile is too big to follow the user from one to the next.
    Some(dirs::data_local_dir()?.join("browser").join("app-storage"))
}

/// Where an origin's compiled apps are kept between runs, among the stores.
pub fn code_directory(storage_directory: &Path, origin: &str) -> Option<PathBuf> {
    let name = file_name(origin)?;
    Some(
        storage_directory
            .join("compiled")
            .join(name.trim_end_matches(".store")),
    )
}

/// One origin's store, as the browser holds it and keeps it on disk.
pub struct OriginStorage {
    storage: Storage,
    file: Option<PathBuf>,
}

impl OriginStorage {
    /// Loads the origin's store. Without a directory, or with an origin too
    /// long to name a file after, the store lasts only as long as the process.
    pub fn load(directory: Option<&Path>, origin: &str) -> Self {
        let file = directory.and_then(|directory| Some(directory.join(file_name(origin)?)));
        let storage = file
            .as_ref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| Storage::decode(&bytes))
            .unwrap_or_default();
        Self { storage, file }
    }

    pub fn encode(&self) -> Vec<u8> {
        self.storage.encode()
    }

    /// Applies a change the origin's process reported. The limits are
    /// enforced again here: the process's word is not taken for them.
    pub fn set(&mut self, key: String, value: Vec<u8>) {
        if self.storage.set(key, value).is_ok() {
            self.save();
        }
    }

    pub fn remove(&mut self, key: &str) {
        if self.storage.remove(key) {
            self.save();
        }
    }

    /// As [`OriginStorage::set`], for the developer tools, which are told
    /// why a value cannot be kept.
    pub fn set_from_tools(&mut self, key: String, value: Vec<u8>) -> Result<(), String> {
        self.storage.set(key, value)?;
        self.save();
        Ok(())
    }

    pub fn clear(&mut self) {
        self.storage.clear();
        self.save();
    }

    /// The store as it stands.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    fn save(&self) {
        let Some(file) = &self.file else {
            return;
        };
        // Written beside the file and moved over it, so a crash part-way
        // leaves the old store, not half of the new one.
        let partial = file.with_extension("partial");
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&partial, self.storage.encode()))
            .and_then(|()| std::fs::rename(&partial, file));
        if let Err(error) = written {
            eprintln!("could not save app storage to {}: {error}", file.display());
        }
    }
}

/// A file name that stands for exactly one origin, or `None` if it would be
/// too long for a file name.
fn file_name(origin: &str) -> Option<String> {
    let mut name = String::new();
    for byte in origin.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'-' => name.push(byte as char),
            // `.` too, so that no origin can spell `..` or a hidden file.
            _ => name.push_str(&format!("%{byte:02x}")),
        }
    }
    (name.len() <= 200).then(|| format!("{name}.store"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_apps_requests_are_written_down_as_made_or_as_refused() {
        use std::io::{Read as _, Write as _};

        use platform_render::network::Progress;

        // Answers one request, saying what it was sent.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"ping") {
                match stream.read(&mut buffer) {
                    Ok(read) if read > 0 => request.extend_from_slice(&buffer[..read]),
                    _ => break,
                }
            }
            let body = br#"{"ok":true}"#;
            let head = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nSet-Cookie: a=b\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        });

        let log = NetworkLog::default();
        let request = |url: &str| Request {
            method: Method::Post,
            url: url.into(),
            headers: vec![
                ("X-Mine".into(), "1".into()),
                ("Host".into(), "elsewhere.example".into()),
            ],
            body: Some(b"ping".to_vec()),
        };
        let response = fetch(&origin, request("/things?x=1"), &log).unwrap();
        assert_eq!(
            (response.status, &response.body[..]),
            (201, &br#"{"ok":true}"#[..])
        );
        assert!(fetch(&origin, request("https://other.example/"), &log).is_err());

        let exchanges = log.exchanges();
        let made = &exchanges[0];
        assert_eq!(made.url, format!("{origin}/things?x=1"));
        assert_eq!(
            (made.method.as_str(), made.progress.clone()),
            ("POST", Progress::Finished)
        );
        // What was passed on, not what the app asked to send.
        assert_eq!(
            made.request_headers,
            [("X-Mine".to_owned(), "1".to_owned())]
        );
        assert_eq!(
            (&made.request_body[..], made.request_size),
            (&b"ping"[..], 4)
        );
        assert_eq!(made.media_type(), Some("application/json"));
        assert_eq!(made.body, br#"{"ok":true}"#);
        // The log is the user's: it shows what the app is not shown.
        let answer = made.answer.as_ref().unwrap();
        assert!(answer.headers.iter().any(|(name, _)| name == "set-cookie"));
        assert!(
            response
                .headers
                .iter()
                .all(|(name, _)| name != "set-cookie")
        );

        let refused = &exchanges[1];
        assert_eq!(refused.url, "https://other.example/");
        assert!(
            matches!(refused.progress, Progress::Refused(_)),
            "{refused:?}"
        );
    }

    #[test]
    fn an_app_is_handed_an_answer_unpacked_whatever_it_asked_for() {
        use std::io::Write as _;

        use crate::unpack::tests::BROTLI;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let mut asked = Vec::new();
            // The second is asked with HEAD: no body, but the same headers.
            for body in [BROTLI, b""] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                }
                asked.push(String::from_utf8(request).unwrap().to_lowercase());
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    BROTLI.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
            asked
        });
        let log = NetworkLog::default();
        for (method, size) in [(Method::Get, 3000), (Method::Head, 0)] {
            let request = Request {
                method,
                url: "/data".into(),
                headers: vec![("Accept-Encoding".into(), "zstd".into())],
                body: None,
            };
            let response = fetch(&origin, request, &log).unwrap();
            assert!(response.body == vec![b'a'; size]);
            // They describe what was sent, not what the app is handed.
            let told = |(name, _): &(String, String)| name.starts_with("content-");
            assert!(!response.headers.iter().any(told), "{:?}", response.headers);
        }
        for asked in served.join().unwrap() {
            assert_eq!(asked.matches("accept-encoding: ").count(), 1, "{asked}");
            assert!(asked.contains("accept-encoding: br, gzip\r\n"), "{asked}");
        }
        let seen = log.exchanges();
        assert_eq!(seen[0].transferred(), BROTLI.len() as u64);
        assert_eq!(seen[0].received, 3000);
    }

    #[test]
    fn storage_is_kept_per_origin_between_runs() {
        let directory =
            std::env::temp_dir().join(format!("browser-storage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);

        let mut one = OriginStorage::load(Some(&directory), "https://one.example");
        one.set("name".into(), b"Ada".to_vec());
        one.set("gone".into(), b"x".to_vec());
        one.remove("gone");

        let again = OriginStorage::load(Some(&directory), "https://one.example");
        assert_eq!(again.storage.get("name"), Some(&b"Ada"[..]));
        assert_eq!(again.storage.get("gone"), None);
        let other = OriginStorage::load(Some(&directory), "https://two.example");
        assert_eq!(other.storage.get("name"), None);
        let other_port = OriginStorage::load(Some(&directory), "https://one.example:8443");
        assert_eq!(other_port.storage.get("name"), None);

        // A damaged file is an empty store, not a crash.
        let file = directory.join(file_name("https://one.example").unwrap());
        std::fs::write(&file, b"\xff\xff\xff\xff\xff").unwrap();
        let damaged = OriginStorage::load(Some(&directory), "https://one.example");
        assert_eq!(damaged.storage.get("name"), None);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn file_names_stay_inside_the_directory_and_never_collide() {
        assert_eq!(
            file_name("https://example.org").unwrap(),
            "https%3a%2f%2fexample%2eorg.store"
        );
        assert_ne!(file_name("http://a.b"), file_name("http://a%2eb"));
        for origin in ["../../etc/passwd", "..", "/absolute", "a/b"] {
            let name = file_name(origin).unwrap();
            assert!(!name.contains('/') && !name.starts_with('.'), "{name}");
        }
        assert_eq!(file_name(&"a".repeat(300)), None);
    }
}
