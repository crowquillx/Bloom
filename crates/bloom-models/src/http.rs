//! Request parts shared by the provider traits and the HTTP transport.

use std::fmt;

use url::Url;

named_enum! {
    pub enum HttpMethod { Get => "GET", Post => "POST", Put => "PUT", Delete => "DELETE" } default Get
}

/// HTTP headers in insertion order; names compare without case. `Debug` shows names only, since
/// values include authorization.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Sets a header, replacing one of the same name.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let (name, value) = (name.into(), value.into());
        match self
            .0
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case(&name))
        {
            Some(entry) => *entry = (name, value),
            None => self.0.push((name, value)),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.0.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<N: Into<String>, V: Into<String>> FromIterator<(N, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = (N, V)>>(entries: I) -> Self {
        let mut headers = Self::default();
        for (name, value) in entries {
            headers.insert(name, value);
        }
        headers
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

/// A request a provider has finished: absolute URL and every header. The caller picks method and
/// body. `Debug` hides the URL's query and user info, which may hold tokens or signatures.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderHttpRequest {
    pub url: Url,
    pub headers: Headers,
}

impl ProviderHttpRequest {
    pub fn new(url: Url) -> Self {
        Self {
            url,
            headers: Headers::default(),
        }
    }
}

impl fmt::Debug for ProviderHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderHttpRequest")
            .field("url", &loggable_url(&self.url))
            .field("headers", &self.headers)
            .finish()
    }
}

/// Scheme, host and path of a URL: what a log may show without knowing which query items a
/// provider signs with.
pub fn loggable_url(url: &Url) -> String {
    let mut shown = url.clone();
    let _ = shown.set_username("");
    let _ = shown.set_password(None);
    shown.set_fragment(None);
    let had_query = shown.query().is_some();
    shown.set_query(None);
    if had_query {
        format!("{shown}?[redacted]")
    } else {
        shown.to_string()
    }
}
