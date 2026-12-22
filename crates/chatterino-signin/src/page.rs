//! The pages the browser shows when it comes back.

/// What the browser is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// The code arrived.
    Done,
    /// The user said no on the service's page.
    Denied,
    /// An answer to some other sign-in, or a broken one.
    Stale,
    /// Not the redirect at all.
    NotFound,
}

impl Page {
    fn status(self) -> &'static str {
        match self {
            Page::Done | Page::Denied => "200 OK",
            Page::Stale => "400 Bad Request",
            Page::NotFound => "404 Not Found",
        }
    }

    fn text(self, service: &str) -> (String, String) {
        match self {
            Page::Done => (
                "Go back to Rusterino".to_owned(),
                format!("{service} sent your sign-in over. You can close this tab."),
            ),
            Page::Denied => (
                "Sign-in canceled".to_owned(),
                format!("Rusterino did not get access to {service}. You can close this tab."),
            ),
            Page::Stale => (
                "This sign-in is no longer waiting".to_owned(),
                "Close this tab and start again from Rusterino's settings.".to_owned(),
            ),
            Page::NotFound => (
                "Nothing here".to_owned(),
                "This address is only used while you sign in from Rusterino.".to_owned(),
            ),
        }
    }

    /// The whole HTTP response. Nothing in it comes from the request, and
    /// the page loads nothing and runs nothing: its address has the code in
    /// it, which must not travel on (as a `Referer`, say) or be cached.
    pub(crate) fn response(self, service: &str) -> String {
        let (title, text) = self.text(service);
        let (title, text) = (escape(&title), escape(&text));
        let body = format!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\">\
             <title>{title}</title><style>\
             body{{margin:0;min-height:100vh;display:flex;align-items:center;\
             justify-content:center;background:#18181b;color:#efeff1;\
             font:16px/1.5 \"Segoe UI\",system-ui,sans-serif;text-align:center}}\
             main{{padding:24px;max-width:28rem}}h1{{font-size:22px;margin:0 0 8px}}\
             p{{margin:0;color:#adadb8}}</style></head>\
             <body><main><h1>{title}</h1><p>{text}</p></main></body></html>"
        );
        format!(
            "HTTP/1.1 {}\r\n\
             Content-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\n\
             Cache-Control: no-store\r\n\
             Referrer-Policy: no-referrer\r\n\
             X-Content-Type-Options: nosniff\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; \
             frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
             Connection: close\r\n\r\n{body}",
            self.status(),
            body.len(),
        )
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_are_complete_and_escaped() {
        let response = Page::Denied.response("<Google & co>");
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(head.contains("Cache-Control: no-store"));
        assert!(head.contains("Referrer-Policy: no-referrer"));
        assert!(body.contains("&lt;Google &amp; co&gt;"));
        assert!(!body.contains("<Google"));
    }
}
