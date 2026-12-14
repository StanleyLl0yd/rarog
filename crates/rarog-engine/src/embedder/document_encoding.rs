use super::{NavigationError, NavigationErrorKind};
use rarog_fetch::FetchResponse;

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

pub(super) fn html_source(response: &FetchResponse) -> Result<&str, NavigationError> {
    let charset = transport_charset(response)?;
    let body = response.body();
    let source = if let Some(source) = body.strip_prefix(UTF8_BOM) {
        source
    } else {
        if body.starts_with(b"\xff\xfe") || body.starts_with(b"\xfe\xff") {
            return Err(NavigationError::new(
                NavigationErrorKind::UnsupportedEncoding,
                "UTF-16 document encoding is not supported",
            ));
        }
        if let Some(charset) = charset {
            require_utf8(charset)?;
        } else {
            let label = rarog_html::first_encoding_declaration(body).ok_or_else(|| {
                NavigationError::new(
                    NavigationErrorKind::UnsupportedEncoding,
                    "HTML response has no UTF-8 encoding declaration",
                )
            })?;
            require_utf8(&label)?;
        }
        body
    };
    std::str::from_utf8(source).map_err(|error| {
        NavigationError::new(
            NavigationErrorKind::InvalidDocumentEncoding,
            format!("document response is not valid UTF-8: {error}"),
        )
    })
}

fn require_utf8(label: &str) -> Result<(), NavigationError> {
    let label = label.trim_matches(['\t', '\n', '\x0c', '\r', ' ']);
    if [
        "utf-8",
        "utf8",
        "unicode-1-1-utf-8",
        "unicode11utf8",
        "unicode20utf8",
        "x-unicode20utf8",
    ]
    .iter()
    .any(|alias| label.eq_ignore_ascii_case(alias))
    {
        return Ok(());
    }
    Err(NavigationError::new(
        NavigationErrorKind::UnsupportedEncoding,
        "HTML encoding label is outside the supported UTF-8 set",
    ))
}

fn transport_charset(response: &FetchResponse) -> Result<Option<&str>, NavigationError> {
    use NavigationErrorKind as Kind;
    let mut values = response.headers().values("content-type");
    let Some(value) = values.next().filter(|_| values.next().is_none()) else {
        return Err(NavigationError::new(
            Kind::UnsupportedContentType,
            "document response requires one Content-Type header",
        ));
    };
    let (media_type, parameters) = value.split_once(';').unwrap_or((value, ""));
    if !media_type.trim().eq_ignore_ascii_case("text/html") {
        return Err(NavigationError::new(
            Kind::UnsupportedContentType,
            "document response requires text/html",
        ));
    }

    let mut quoted = false;
    let mut escaped = false;
    let mut charset = None;
    for parameter in parameters.split(|ch| {
        if std::mem::take(&mut escaped) {
            return false;
        }
        match ch {
            '"' => quoted = !quoted,
            '\\' if quoted => escaped = true,
            ';' if !quoted => return true,
            _ => {}
        }
        false
    }) {
        let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        if name.trim().eq_ignore_ascii_case("charset") {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            if charset.replace(value).is_some() {
                return Err(NavigationError::new(
                    Kind::UnsupportedEncoding,
                    "HTML response repeats its charset parameter",
                ));
            }
        }
    }
    if quoted {
        return Err(NavigationError::new(
            Kind::UnsupportedContentType,
            "document Content-Type has an unclosed quoted parameter",
        ));
    }
    Ok(charset)
}
