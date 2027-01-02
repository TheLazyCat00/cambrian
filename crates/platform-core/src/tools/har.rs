//! Writes a tab's requests as a HAR file (HTTP Archive 1.2), which other
//! tools read: browsers' developer tools, proxies, and viewers on the web.
//!
//! What the log kept is what is written. A body is kept only as far as
//! its start, so a long one is cut short in the file, and says so. A
//! request the browser refused or that failed has no answer: its entry
//! has status 0 and says why, the way Chromium's files do (`_error`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::network::{Exchange, Initiator, Progress};

/// A moment as HAR writes it: `2026-12-30T09:18:04.250Z`.
pub fn moment(at: SystemTime) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, of_day) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    // The date from the days since 1970, by Howard Hinnant's reckoning.
    let shifted = days as i64 + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60,
        since.subsec_millis()
    )
}

/// Bytes as base64, which is how a HAR file holds what is not text.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = group.iter().enumerate().fold(0u32, |bits, (index, byte)| {
            bits | u32::from(*byte) << (16 - 8 * index)
        });
        for place in 0..4 {
            if place <= group.len() {
                text.push(LETTERS[(bits >> (18 - 6 * place) & 63) as usize] as char);
            } else {
                text.push('=');
            }
        }
    }
    text
}

fn headers(headers: &[(String, String)]) -> Value {
    headers
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// A body as HAR holds one: as text if it is text, and otherwise encoded,
/// with a remark if not all of it was kept.
fn body(kept: &[u8], whole: u64, media_type: &str) -> Value {
    let mut content = json!({ "size": whole, "mimeType": media_type });
    match std::str::from_utf8(kept) {
        Ok(text) => content["text"] = json!(text),
        Err(_) => {
            content["text"] = json!(base64(kept));
            content["encoding"] = json!("base64");
        }
    }
    if (kept.len() as u64) < whole {
        content["comment"] = json!(format!(
            "Only the first {} of {whole} bytes were kept.",
            kept.len()
        ));
    }
    content
}

fn milliseconds(span: Duration) -> f64 {
    (span.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

fn entry(exchange: &Exchange, began: SystemTime) -> Value {
    let query: Value = exchange
        .url
        .split_once('?')
        .map_or("", |(_, query)| query.split('#').next().unwrap_or(""))
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            json!({ "name": name, "value": value })
        })
        .collect();
    let mut request = json!({
        "method": exchange.method,
        "url": exchange.url,
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": headers(&exchange.request_headers),
        "queryString": query,
        "headersSize": -1,
        "bodySize": exchange.request_size,
    });
    if exchange.request_size > 0 {
        let media_type = header(&exchange.request_headers, "content-type").unwrap_or("");
        let mut sent = body(&exchange.request_body, exchange.request_size, media_type);
        // What was sent has no size of its own in a HAR file.
        if let Some(sent) = sent.as_object_mut() {
            sent.remove("size");
        }
        request["postData"] = sent;
    }

    let answered = exchange.answer.as_ref();
    let answer_headers = answered.map_or(&[][..], |answer| &answer.headers[..]);
    let media_type = header(answer_headers, "content-type").unwrap_or("");
    let mut content = body(&exchange.body, exchange.received, media_type);
    let saved = exchange.received.saturating_sub(exchange.transferred());
    if saved > 0 {
        content["compression"] = json!(saved);
    }
    // -1 is how HAR writes a size that is not known.
    let crossed = match (exchange.crossed, exchange.received) {
        (Some(crossed), _) => json!(crossed),
        (None, 0) => json!(0),
        (None, _) => json!(-1),
    };
    let response = json!({
        "status": answered.map_or(0, |answer| answer.status),
        "statusText": "",
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": headers(answer_headers),
        "content": content,
        "redirectURL": header(answer_headers, "location").unwrap_or(""),
        "headersSize": -1,
        "bodySize": crossed,
    });

    // Until the head of the answer, and from then until it was all here.
    let took = exchange.took;
    let wait = answered.map(|answer| answer.after).or(took);
    let receive = match (answered, took) {
        (Some(answer), Some(took)) => Some(took.saturating_sub(answer.after)),
        _ => None,
    };
    let or_unknown = |span: Option<Duration>| span.map_or(-1.0, milliseconds);
    let mut entry = json!({
        "startedDateTime": moment(began + exchange.started),
        "time": took.or(wait).map_or(0.0, milliseconds),
        "request": request,
        "response": response,
        "cache": {},
        "timings": { "send": 0, "wait": or_unknown(wait), "receive": or_unknown(receive) },
        "_initiator": match exchange.initiator {
            Initiator::Probe => "the browser, asking what the address serves",
            Initiator::Navigation => "the browser, fetching the page",
            Initiator::App => "the page's app",
            Initiator::Page => "the web page",
        },
    });
    let went_wrong = match &exchange.progress {
        Progress::Failed(why) => Some(format!("failed: {why}")),
        Progress::Refused(why) => Some(format!("refused by the browser: {why}")),
        Progress::Unobserved => {
            entry["comment"] = json!("Made inside the engine, which does not say what came back.");
            None
        }
        Progress::Waiting | Progress::Receiving => {
            entry["comment"] = json!("Not over when this was written.");
            None
        }
        Progress::Finished => None,
    };
    if let Some(why) = went_wrong {
        entry["_error"] = json!(why);
        entry["comment"] = json!(why);
    }
    entry
}

/// The requests as one HAR file. `began` is when the log they are from
/// began, which each one's time is counted from.
pub fn har(exchanges: &[Exchange], began: SystemTime) -> String {
    let entries: Vec<Value> = exchanges
        .iter()
        .map(|exchange| entry(exchange, began))
        .collect();
    let file = json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "browser", "version": env!("CARGO_PKG_VERSION") },
            "entries": entries,
        }
    });
    // Writing a value built here cannot fail.
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::network::{Asked, Record};

    #[test]
    fn a_moment_is_written_as_a_date_and_a_time() {
        let at = |seconds, millis: u32| UNIX_EPOCH + Duration::new(seconds, millis * 1_000_000);
        assert_eq!(moment(at(0, 0)), "1970-01-01T00:00:00.000Z");
        // The last second of a leap day, and the first after it.
        assert_eq!(moment(at(1_709_251_199, 250)), "2024-02-29T23:59:59.250Z");
        assert_eq!(moment(at(1_709_251_200, 0)), "2024-03-01T00:00:00.000Z");
        assert_eq!(moment(at(1_798_622_284, 7)), "2026-12-30T09:18:04.007Z");
    }

    #[test]
    fn bytes_are_written_in_base64() {
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (&[0xff, 0xfe, 0xfd], "//79"),
        ] {
            assert_eq!(base64(bytes), text);
        }
    }

    #[test]
    fn requests_are_written_as_a_file_other_tools_read() {
        let mut log = Record::new();
        let now = Duration::ZERO;
        let get = |url: &'static str| Asked {
            initiator: Initiator::App,
            method: "GET",
            url,
            headers: vec![("accept".into(), "application/json".into())],
            body: b"",
        };
        let answered = log.begin(now, get("https://one.example/api/things?state=open&mine"));
        let head = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        log.answered(now, answered, 200, head);
        log.received(answered, br#"{"things":[]}"#);
        log.crossed(answered, 9);
        log.finished(now, answered);
        log.refused(now, get("https://other.example/"), "another origin".into());
        let posted = log.begin(
            now,
            Asked {
                initiator: Initiator::App,
                method: "POST",
                url: "https://one.example/api/things",
                headers: vec![("content-type".into(), "application/octet-stream".into())],
                body: &[0xff, 0x00],
            },
        );
        log.answered(
            now,
            posted,
            201,
            vec![("location".into(), "/api/things/7".into())],
        );
        log.received(posted, &[0xc3]);
        log.finished(now, posted);

        let began = UNIX_EPOCH + Duration::from_secs(1_798_622_284);
        let file: Value =
            serde_json::from_str(&har(&log.exchanges().cloned().collect::<Vec<_>>(), began))
                .unwrap();
        assert_eq!(file["log"]["version"], "1.2");
        let entries = file["log"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 3);

        let first = &entries[0];
        assert!(
            first["startedDateTime"]
                .as_str()
                .unwrap()
                .starts_with("2026-12-30T09:18:04.")
        );
        assert_eq!(first["request"]["method"], "GET");
        assert_eq!(
            first["request"]["url"],
            "https://one.example/api/things?state=open&mine"
        );
        assert_eq!(
            first["request"]["queryString"],
            json!([{ "name": "state", "value": "open" }, { "name": "mine", "value": "" }])
        );
        assert_eq!(first["request"]["headers"][0]["name"], "accept");
        assert_eq!(first["response"]["status"], 200);
        assert_eq!(first["response"]["content"]["mimeType"], "application/json");
        assert_eq!(first["response"]["content"]["text"], r#"{"things":[]}"#);
        assert_eq!(first["response"]["content"]["size"], 13);
        // It was sent compressed.
        assert_eq!(first["response"]["bodySize"], 9);
        assert_eq!(first["response"]["content"]["compression"], 4);
        assert!(first["time"].as_f64().unwrap() >= 0.0);
        assert!(first["timings"]["wait"].as_f64().unwrap() >= 0.0);
        assert!(first.get("_error").is_none());

        // One the browser would not make has no answer, and says why.
        let refused = &entries[1];
        assert_eq!(refused["response"]["status"], 0);
        assert_eq!(refused["_error"], "refused by the browser: another origin");

        // What is not text is encoded, on the way out and on the way in.
        let posted = &entries[2];
        assert_eq!(posted["request"]["postData"]["text"], "/wA=");
        assert_eq!(posted["request"]["postData"]["encoding"], "base64");
        assert_eq!(
            posted["request"]["postData"]["mimeType"],
            "application/octet-stream"
        );
        assert_eq!(posted["request"]["bodySize"], 2);
        assert_eq!(posted["response"]["content"]["encoding"], "base64");
        // Nobody said how much of the network this one took.
        assert_eq!(posted["response"]["bodySize"], -1);
        assert!(posted["response"]["content"].get("compression").is_none());
        assert_eq!(posted["response"]["redirectURL"], "/api/things/7");
    }
}
