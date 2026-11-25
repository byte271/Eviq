//! Incremental Server-Sent Events parser that tolerates arbitrary chunk boundaries.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub event: String,
    pub data: String,
}

#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
}

impl Parser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Event> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some((end, skip)) = boundary(&self.buf) {
            let raw: Vec<u8> = self.buf.drain(..end + skip).take(end).collect();
            if let Some(ev) = parse(&String::from_utf8_lossy(&raw)) {
                out.push(ev);
            }
        }
        out
    }
}

fn boundary(buf: &[u8]) -> Option<(usize, usize)> {
    (0..buf.len()).find_map(|i| {
        if buf[i..].starts_with(b"\r\n\r\n") {
            Some((i, 4))
        } else if buf[i..].starts_with(b"\n\n") {
            Some((i, 2))
        } else {
            None
        }
    })
}

fn parse(block: &str) -> Option<Event> {
    let mut event = String::new();
    let mut data: Vec<&str> = Vec::new();
    for line in block.lines() {
        if line.starts_with(':') {
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => event = value.to_string(),
            "data" => data.push(value),
            _ => {}
        }
    }
    (!data.is_empty() || !event.is_empty()).then(|| Event { event, data: data.join("\n") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_split_chunks_crlf_comments_and_multiline() {
        let mut p = Parser::default();
        assert!(p.push(b"event: a\ndata: {\"x\"").is_empty());
        let evs = p.push(b":1}\n\n: keepalive\n\ndata: l1\r\ndata: l2\r\n\r\n");
        assert_eq!(evs, vec![
            Event { event: "a".into(), data: "{\"x\":1}".into() },
            Event { event: String::new(), data: "l1\nl2".into() },
        ]);
    }

    #[test]
    fn multibyte_utf8_across_chunks() {
        let mut p = Parser::default();
        let bytes = "data: héllo\n\n".as_bytes();
        assert!(p.push(&bytes[..8]).is_empty());
        assert_eq!(p.push(&bytes[8..])[0].data, "héllo");
    }
}
