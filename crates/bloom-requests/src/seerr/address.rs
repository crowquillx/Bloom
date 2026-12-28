use std::fmt;

use url::Url;

use crate::RequestError;

/// What is wrong with a server address the user typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressError {
    Empty,
    /// No `http://` or `https://` in front.
    Scheme,
    Malformed,
    /// A name and password would end up in logs and settings in the clear.
    Credentials,
    /// The address of a page, not of the server.
    QueryOrFragment,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "Enter the address of your Seerr server",
            Self::Scheme => "The Seerr address must start with http:// or https://",
            Self::Malformed => "The Seerr address is not valid",
            Self::Credentials => "The Seerr address must not contain a user name or password",
            Self::QueryOrFragment => "The Seerr address must not contain ? or #",
        })
    }
}

/// The address to put paths after: trimmed, without a slash at the end. A path is fine, for a
/// server behind a proxy.
pub fn validate_address(address: &str) -> Result<String, AddressError> {
    let address = address.trim();
    if address.is_empty() { return Err(AddressError::Empty); }
    // `seerr.local:5055` parses as a URL whose scheme is `seerr.local`.
    let scheme = address.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    if !matches!(scheme.as_deref(), Some("http" | "https")) { return Err(AddressError::Scheme); }
    let url = Url::parse(address).map_err(|_| AddressError::Malformed)?;
    if url.host_str().is_none_or(str::is_empty) || address.contains(char::is_whitespace) { return Err(AddressError::Malformed); }
    if !url.username().is_empty() || url.password().is_some() { return Err(AddressError::Credentials); }
    if url.query().is_some() || url.fragment().is_some() { return Err(AddressError::QueryOrFragment); }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// The key, trimmed. It travels in a header, which holds visible ASCII only.
pub fn validate_api_key(key: &str) -> Result<String, RequestError> {
    let key = key.trim();
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) { return Err(RequestError::InvalidApiKey); }
    Ok(key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized() {
        for (typed, address) in [
            (" http://localhost:5055/ ", "http://localhost:5055"), ("https://media.example.test/seerr//", "https://media.example.test/seerr"),
            ("HTTP://Seerr.Local", "http://seerr.local"), ("http://[::1]:5055", "http://[::1]:5055"),
        ] { assert_eq!(validate_address(typed).as_deref(), Ok(address), "{typed}"); }
    }

    #[test]
    fn bad_addresses_say_what_is_wrong() {
        use AddressError::*;
        for (typed, error) in [
            ("  ", Empty), ("seerr.local:5055", Scheme), ("localhost", Scheme), ("ftp://seerr.local", Scheme), ("javascript:alert(1)", Scheme),
            ("http://", Malformed), ("http://a b", Malformed), ("http://host:99999", Malformed), ("http://user:pass@host", Credentials),
            ("http://host/?a=1", QueryOrFragment), ("http://host/#x", QueryOrFragment),
        ] { assert_eq!(validate_address(typed), Err(error), "{typed}"); }
    }

    #[test]
    fn keys_must_fit_a_header() {
        assert_eq!(validate_api_key(" MTcwOTk= \n").as_deref(), Ok("MTcwOTk="));
        for key in ["", "  ", "two words", "a\r\nX-Evil: 1", "schlüssel"] { assert_eq!(validate_api_key(key), Err(RequestError::InvalidApiKey), "{key:?}"); }
    }
}
