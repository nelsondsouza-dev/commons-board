//! Server-Sent Events frame parser and streaming client reader.

use crate::client::ClientError;

/// One parsed SSE event frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

#[derive(Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    eof: bool,
}

impl SseParser {
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    pub(crate) fn finish(&mut self) {
        self.eof = true;
    }

    fn take_line(&mut self) -> Option<String> {
        if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut raw: Vec<u8> = self.buf.drain(..=pos).collect();
            raw.pop();
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
            return Some(String::from_utf8_lossy(&raw).into_owned());
        }
        if self.eof && !self.buf.is_empty() {
            let mut raw = std::mem::take(&mut self.buf);
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
            return Some(String::from_utf8_lossy(&raw).into_owned());
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        if self.data.is_empty() {
            self.event = None;
            return None;
        }
        let data = self.data.join("\n");
        self.data.clear();
        let event = self.event.take().unwrap_or_else(|| "message".to_owned());
        Some(SseEvent { event, data })
    }

    pub(crate) fn next_event(&mut self) -> Option<SseEvent> {
        while let Some(line) = self.take_line() {
            if line.is_empty() {
                if let Some(ev) = self.dispatch() {
                    return Some(ev);
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line.as_str(), ""),
            };
            match field {
                "event" => self.event = Some(value.to_owned()),
                "data" => self.data.push(value.to_owned()),
                _ => {}
            }
        }
        if self.eof {
            return self.dispatch();
        }
        None
    }
}

/// Live SSE event stream returned by [`super::Client::events`].
pub struct EventStream {
    base: String,
    response: reqwest::Response,
    parser: SseParser,
}

impl EventStream {
    pub(crate) fn new(base: String, response: reqwest::Response) -> Self {
        Self {
            base,
            response,
            parser: SseParser::default(),
        }
    }

    /// Read the next SSE frame, returning `Ok(None)` on clean EOF.
    ///
    /// # Errors
    /// [`ClientError::Transport`] when the underlying HTTP body stream fails.
    pub async fn next_event(&mut self) -> Result<Option<SseEvent>, ClientError> {
        loop {
            if let Some(ev) = self.parser.next_event() {
                return Ok(Some(ev));
            }
            if self.parser.eof {
                return Ok(None);
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => self.parser.push(&chunk),
                Ok(None) => self.parser.finish(),
                Err(e) => {
                    return Err(ClientError::Transport {
                        url: self.base.clone(),
                        why: e.to_string(),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_handles_comments_multiline_data_crlf_split_chunks_and_eof() {
        let mut parser = SseParser::default();
        parser.push(b": ping\r\n\r\nevent: mes");
        assert_eq!(parser.next_event(), None);

        parser.push(b"sage\r\ndata: {\"a\":");
        assert_eq!(parser.next_event(), None);

        parser.push(b"1}\r\ndata: {\"b\":2}\r\n\r\n");
        assert_eq!(
            parser.next_event(),
            Some(SseEvent {
                event: "message".to_owned(),
                data: "{\"a\":1}\n{\"b\":2}".to_owned(),
            })
        );

        // Multi-byte UTF-8 split across chunks, flushed at clean EOF without trailing blank line.
        let utf8 = "event: thread\ndata: {\"text\":\"héllo\"}\n".as_bytes();
        let split = utf8.len() - 6;
        parser.push(&utf8[..split]);
        assert_eq!(parser.next_event(), None);
        parser.push(&utf8[split..]);
        parser.finish();
        assert_eq!(
            parser.next_event(),
            Some(SseEvent {
                event: "thread".to_owned(),
                data: "{\"text\":\"héllo\"}".to_owned(),
            })
        );
        assert_eq!(parser.next_event(), None);
    }
}
