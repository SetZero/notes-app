//! The server's event stream (`/v1/events`, Server-Sent Events): it says at
//! once when another device pushed changes (`changed`) or moved
//! (`presence`), so the apps sync and update carets right away instead of
//! on their next poll.
//!
//! The platform reads the stream ([`EventStream`]); with the `sse`
//! feature, [`sse::ReqwestEvents`] does it for apps that use reqwest. This
//! module has the parts every reader shares.

/// What the event stream says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerEvent {
    /// The stream is open: what happened before it may have been missed.
    Connected,
    /// The stream is down (it retries by itself): poll meanwhile.
    Disconnected,
    /// Another device pushed changes.
    Changed,
    /// Another device's presence changed.
    Presence,
}

/// Where a reader sends what it heard. Called on the reader's thread.
pub type ServerEventSink = Box<dyn Fn(ServerEvent) + Send + 'static>;

/// The platform's reader of the event stream.
pub trait EventStream {
    /// Opens `url` with the `Authorization` header `authorization` and
    /// calls `sink` for every event until [`EventStream::close`],
    /// reconnecting by itself (stopping only when the server refuses the
    /// device). Replaces a stream opened before.
    fn open(&self, url: String, authorization: String, sink: ServerEventSink);
    fn close(&self);
}

/// Longest line kept; the server's lines are a few dozen bytes.
const MAX_LINE: usize = 4096;

/// Splits a Server-Sent Events stream, arriving in pieces, into events.
#[derive(Default)]
pub struct SseParser {
    line: Vec<u8>,
    event: String,
    has_data: bool,
}

impl SseParser {
    /// Feeds the next piece of the stream; `emit` gets the name of each
    /// complete event (`changed`, `presence`, …).
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(&str)) {
        for &byte in bytes {
            if byte != b'\n' {
                if self.line.len() < MAX_LINE {
                    self.line.push(byte);
                }
                continue;
            }
            let mut line = std::mem::take(&mut self.line);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                // A blank line ends the event.
                if !self.event.is_empty() || self.has_data {
                    emit(if self.event.is_empty() {
                        "message"
                    } else {
                        &self.event
                    });
                }
                self.event.clear();
                self.has_data = false;
            } else if let Some(name) = line.strip_prefix(b"event:") {
                self.event = String::from_utf8_lossy(name).trim().to_string();
            } else if line.starts_with(b"data:") {
                self.has_data = true;
            }
            // Comments (":keep-alive") and other fields are ignored.
        }
    }
}

/// What an event's name means to the app.
pub fn event_of(name: &str) -> Option<ServerEvent> {
    match name {
        "changed" => Some(ServerEvent::Changed),
        "presence" => Some(ServerEvent::Presence),
        _ => None,
    }
}

/// A reader of the event stream over reqwest, on a thread of its own.
#[cfg(feature = "sse")]
pub mod sse {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::{event_of, EventStream, ServerEvent, ServerEventSink, SseParser};

    /// Makes the HTTP client, inside the reader's runtime. It must verify
    /// certificates like the platform's and have no overall timeout: the
    /// stream stays open for up to an hour.
    pub type ClientMaker = Arc<dyn Fn() -> Result<reqwest::Client, String> + Send + Sync>;

    const FIRST_RETRY: Duration = Duration::from_secs(1);
    const LAST_RETRY: Duration = Duration::from_secs(30);

    pub struct ReqwestEvents {
        make_client: ClientMaker,
        /// Ends the current stream.
        stop: Mutex<Option<Arc<Notify>>>,
    }

    impl ReqwestEvents {
        pub fn new(make_client: ClientMaker) -> Self {
            Self {
                make_client,
                stop: Mutex::new(None),
            }
        }
    }

    enum Ended {
        /// The server closed the stream (it does after an hour).
        Closed,
        Failed,
        /// The device was removed: no point in trying again.
        Refused,
    }

    async fn listen(
        client: &reqwest::Client,
        url: &str,
        authorization: &str,
        sink: &ServerEventSink,
    ) -> Ended {
        let response = client
            .get(url)
            .header("authorization", authorization)
            .header("accept", "text/event-stream")
            .send()
            .await;
        let mut response = match response {
            Ok(response) if response.status().is_success() => response,
            Ok(response) if response.status().as_u16() == 401 => return Ended::Refused,
            _ => return Ended::Failed,
        };
        sink(ServerEvent::Connected);
        let mut parser = SseParser::default();
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) => parser.push(&bytes, |name| {
                    if let Some(event) = event_of(name) {
                        sink(event);
                    }
                }),
                Ok(None) => return Ended::Closed,
                Err(_) => return Ended::Failed,
            }
        }
    }

    impl EventStream for ReqwestEvents {
        fn open(&self, url: String, authorization: String, sink: ServerEventSink) {
            self.close();
            let stop = Arc::new(Notify::new());
            if let Ok(mut slot) = self.stop.lock() {
                *slot = Some(stop.clone());
            }
            let make_client = self.make_client.clone();
            let spawned = std::thread::Builder::new()
                .name("notes-events".into())
                .spawn(move || {
                    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    runtime.block_on(async move {
                        let Ok(client) = make_client() else {
                            return;
                        };
                        let mut retry = FIRST_RETRY;
                        loop {
                            let ended = tokio::select! {
                                ended = listen(&client, &url, &authorization, &sink) => ended,
                                () = stop.notified() => return,
                            };
                            sink(ServerEvent::Disconnected);
                            match ended {
                                Ended::Refused => return,
                                Ended::Closed => retry = FIRST_RETRY,
                                Ended::Failed => {}
                            }
                            tokio::select! {
                                () = tokio::time::sleep(retry) => {}
                                () = stop.notified() => return,
                            }
                            retry = (retry * 2).min(LAST_RETRY);
                        }
                    });
                });
            drop(spawned);
        }

        fn close(&self) {
            if let Ok(mut slot) = self.stop.lock() {
                if let Some(stop) = slot.take() {
                    // Also wakes it if it is not waiting yet.
                    stop.notify_one();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_split_out_of_pieces_of_the_stream() {
        let mut parser = SseParser::default();
        let mut seen = Vec::new();
        let stream = b": keep-alive\n\nevent: changed\ndata: {\"cursor\":7}\n\nevent: presence\r\ndata: {}\r\n\r\ndata: x\n\n";
        // Byte by byte, as a slow connection may deliver it.
        for byte in stream {
            parser.push(&[*byte], |name| seen.push(name.to_string()));
        }
        assert_eq!(seen, ["changed", "presence", "message"]);
        assert_eq!(event_of("changed"), Some(ServerEvent::Changed));
        assert_eq!(event_of("presence"), Some(ServerEvent::Presence));
        assert_eq!(event_of("message"), None);
    }
}
