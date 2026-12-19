use serde::Serialize;

const MAX_BYTES: usize = 256 * 1024;
// Allow for the MCP content wrapper, JSON-RPC framing and truncation flags.
const FRAMING: usize = 512;

/// rmcp's Json result includes both structuredContent and its JSON spelling
/// inside a text block. The second copy escapes each quote and backslash again.
fn encoded_size(value: &impl Serialize, buffer: &mut Vec<u8>) -> Result<usize, &'static str> {
    buffer.clear();
    serde_json::to_writer(&mut *buffer, value).map_err(|_| "Cannot encode excerpt response")?;
    Ok(2 * buffer.len()
        + buffer
            .iter()
            .filter(|&&b| matches!(b, b'"' | b'\\'))
            .count())
}

/// Keep a prefix of complete rows in the original order. Measure the root
/// once with its array empty, then reuse the same scratch space for every row.
pub(super) fn limit_rows<R: Serialize, T: Serialize>(
    response: &mut R,
    rows: impl Fn(&mut R) -> &mut Vec<T>,
) -> Result<bool, &'static str> {
    let mut buffer = Vec::new();
    let mut items = std::mem::take(rows(response));
    let mut size = FRAMING + encoded_size(response, &mut buffer)?;
    if size > MAX_BYTES {
        return Err("Response exceeds 256 KiB. Reduce excerpt_length.");
    }
    let mut keep = 0;
    for item in &items {
        size += encoded_size(item, &mut buffer)? + 2; // comma in both copies
        if size > MAX_BYTES {
            break;
        }
        keep += 1;
    }
    let truncated = keep < items.len();
    if truncated && keep == 0 {
        return Err("First result exceeds 256 KiB. Reduce excerpt_length.");
    }
    items.truncate(keep);
    *rows(response) = items;
    Ok(truncated)
}
