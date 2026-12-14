//! AWS Signature Version 4 (`AWS4-HMAC-SHA256`) for the AWS calls the web server makes: STS,
//! EKS, and the presigned STS URL an EKS token carries (web spec §5.11). Pinned to the AWS
//! signing test suite (`awslabs/aws-c-auth`, `tests/aws-signing-test-suite/v4`).

use hmac::{Hmac, KeyInit, Mac};
use k8s_openapi::jiff::Timestamp;
use sha2::{Digest, Sha256};
use url::Url;
use zeroize::Zeroizing;

use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

type HmacSha256 = Hmac<Sha256>;

/// The SHA-256 of an empty body, in hex.
pub const EMPTY_BODY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// HMAC-SHA256 of `data` under `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> CoreResult<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| {
        IpcError::new(
            ErrorCode::Internal,
            "The request signing key could not be used.",
        )
    })?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().as_slice().to_vec())
}

/// SHA-256 of `data`, in lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(Sha256::digest(data).as_slice())
}

/// `bytes` in lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The keys a request is signed with. `session_token` is set for temporary credentials, which
/// are the only kind this server uses.
#[derive(Clone, Copy)]
pub struct SigningKeys<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub session_token: Option<&'a str>,
}

/// Who signs, for which region and service, and when.
pub struct Signing<'a> {
    pub keys: SigningKeys<'a>,
    pub region: &'a str,
    pub service: &'a str,
    pub at: Timestamp,
}

/// A request before it is signed. `headers` are the headers it sends besides `host` and the
/// `x-amz-*` headers the signature adds, with lowercase names.
pub struct Unsigned<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
    /// Sends and signs `x-amz-content-sha256`, as the suite's `sign_body` does.
    pub sign_body: bool,
}

/// The headers that sign `request`: `x-amz-date`, `x-amz-content-sha256` when `sign_body`,
/// `x-amz-security-token` with a session token, and `authorization`, in that order.
pub fn sign_headers(
    signing: &Signing<'_>,
    request: &Unsigned<'_>,
) -> CoreResult<Vec<(&'static str, Secret)>> {
    let body_sha256 = sha256_hex(request.body);
    let mut added: Vec<(&'static str, Secret)> =
        vec![("x-amz-date", Secret::new(amz_date(signing.at)))];
    if request.sign_body {
        added.push(("x-amz-content-sha256", Secret::new(body_sha256.clone())));
    }
    if let Some(token) = signing.keys.session_token {
        added.push(("x-amz-security-token", Secret::new(token)));
    }
    let host = host_header(request.url)?;
    let mut headers: Vec<(&str, &str)> = request.headers.to_vec();
    headers.push(("host", &host));
    headers.extend(added.iter().map(|(name, value)| (*name, value.expose())));
    let (canonical_headers, signed_headers) = canonical_headers(&headers);
    let canonical_request = Zeroizing::new(format!(
        "{}\n{}\n{}\n{canonical_headers}\n{signed_headers}\n{body_sha256}",
        request.method,
        canonical_uri(request.url),
        canonical_query(request.url),
    ));
    let scope = scope(signing);
    let signature = signature(signing, &scope, &canonical_request)?;
    added.push((
        "authorization",
        Secret::new(format!(
            "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            signing.keys.access_key_id
        )),
    ));
    Ok(added)
}

/// `url` presigned for `method`, valid `expires_secs` after `signing.at`. `headers` are signed
/// too (with lowercase names), and whoever uses the URL must send them.
pub fn presign(
    signing: &Signing<'_>,
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    expires_secs: u32,
) -> CoreResult<Secret> {
    let scope = scope(signing);
    let host = host_header(url)?;
    let mut signed: Vec<(&str, &str)> = headers.to_vec();
    signed.push(("host", &host));
    let (canonical_headers, signed_headers) = canonical_headers(&signed);
    let mut presigned = url.clone();
    {
        let mut pairs = presigned.query_pairs_mut();
        pairs.append_pair("X-Amz-Algorithm", ALGORITHM);
        pairs.append_pair(
            "X-Amz-Credential",
            &format!("{}/{scope}", signing.keys.access_key_id),
        );
        pairs.append_pair("X-Amz-Date", &amz_date(signing.at));
        pairs.append_pair("X-Amz-Expires", &expires_secs.to_string());
        if let Some(token) = signing.keys.session_token {
            pairs.append_pair("X-Amz-Security-Token", token);
        }
        pairs.append_pair("X-Amz-SignedHeaders", &signed_headers);
    }
    let canonical_query = Zeroizing::new(canonical_query(&presigned));
    let canonical_request = Zeroizing::new(format!(
        "{method}\n{}\n{}\n{canonical_headers}\n{signed_headers}\n{EMPTY_BODY_SHA256}",
        canonical_uri(url),
        canonical_query.as_str(),
    ));
    let signature = signature(signing, &scope, &canonical_request)?;
    // The query in its canonical form, so the URL holds exactly what was signed.
    presigned.set_query(Some(&format!(
        "{}&X-Amz-Signature={signature}",
        canonical_query.as_str()
    )));
    Ok(Secret::new(presigned.as_str()))
}

fn amz_date(at: Timestamp) -> String {
    at.strftime("%Y%m%dT%H%M%SZ").to_string()
}

fn date(at: Timestamp) -> String {
    at.strftime("%Y%m%d").to_string()
}

fn scope(signing: &Signing<'_>) -> String {
    format!(
        "{}/{}/{}/aws4_request",
        date(signing.at),
        signing.region,
        signing.service
    )
}

fn signature(signing: &Signing<'_>, scope: &str, canonical_request: &str) -> CoreResult<String> {
    let string_to_sign = format!(
        "{ALGORITHM}\n{}\n{scope}\n{}",
        amz_date(signing.at),
        sha256_hex(canonical_request.as_bytes())
    );
    let secret = Zeroizing::new(format!("AWS4{}", signing.keys.secret_access_key));
    let key = Zeroizing::new(hmac_sha256(secret.as_bytes(), date(signing.at).as_bytes())?);
    let key = Zeroizing::new(hmac_sha256(&key, signing.region.as_bytes())?);
    let key = Zeroizing::new(hmac_sha256(&key, signing.service.as_bytes())?);
    let key = Zeroizing::new(hmac_sha256(&key, b"aws4_request")?);
    Ok(hex(&hmac_sha256(&key, string_to_sign.as_bytes())?))
}

/// `host` as the request sends it: with the port when it is not the scheme's default.
fn host_header(url: &Url) -> CoreResult<String> {
    let host = url
        .host_str()
        .ok_or_else(|| IpcError::new(ErrorCode::Internal, "The request address has no host."))?;
    Ok(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// The path with each segment URI-encoded. AWS services other than S3 encode a segment twice;
/// the URL already holds it once, and this encodes it again.
fn canonical_uri(url: &Url) -> String {
    let path = url.path();
    if path.is_empty() {
        return "/".to_owned();
    }
    path.split('/')
        .map(uri_encode)
        .collect::<Vec<_>>()
        .join("/")
}

/// The query's pairs, decoded, URI-encoded and sorted by name, then value.
fn canonical_query(url: &Url) -> String {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(name, value)| (uri_encode(&name), uri_encode(&value)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// Lowercase names with trimmed values whose inner spaces are collapsed, sorted by name, one
/// `name:value` line each; and the `;`-joined names.
fn canonical_headers(headers: &[(&str, &str)]) -> (String, String) {
    let mut sorted: Vec<(String, String)> = headers
        .iter()
        .map(|(name, value)| {
            (
                name.to_ascii_lowercase(),
                value.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    sorted.sort();
    let canonical = sorted
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed = sorted
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    (canonical, signed)
}

/// SigV4's URI encoding: every byte but `A-Z a-z 0-9 - _ . ~` as `%XX` with uppercase hex.
fn uri_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231 test cases 1 and 2 (https://www.rfc-editor.org/rfc/rfc4231): `hmac` 0.13 and
    /// the workspace's `sha2` 0.11 work together.
    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There").unwrap()),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?").unwrap()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn an_empty_body_hashes_to_the_known_value() {
        assert_eq!(sha256_hex(b""), EMPTY_BODY_SHA256);
    }

    const SUITE_KEY_ID: &str = "AKIDEXAMPLE";
    const SUITE_SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    const SUITE_TOKEN: &str = "6e86291e8372ff2a2260956d9b8aae1d763fbf315fa00fa31553b73ebf194267";

    fn suite(session_token: Option<&'static str>) -> Signing<'static> {
        Signing {
            keys: SigningKeys {
                access_key_id: SUITE_KEY_ID,
                secret_access_key: SUITE_SECRET,
                session_token,
            },
            region: "us-east-1",
            service: "service",
            at: "2015-08-30T12:36:00Z".parse().unwrap(),
        }
    }

    fn added(headers: &[(&'static str, Secret)], name: &str) -> String {
        headers
            .iter()
            .find(|(found, _)| *found == name)
            .map(|(_, value)| value.expose().to_owned())
            .unwrap_or_default()
    }

    fn get(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    /// Suite case `get-vanilla`, header form.
    #[test]
    fn get_vanilla_header_signature_matches_the_suite() {
        let url = get("https://example.amazonaws.com/");
        let request = Unsigned {
            method: "GET",
            url: &url,
            headers: &[],
            body: b"",
            sign_body: false,
        };
        let headers = sign_headers(&suite(None), &request).unwrap();
        assert_eq!(added(&headers, "x-amz-date"), "20150830T123600Z");
        assert_eq!(
            added(&headers, "authorization"),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
        assert_eq!(headers.len(), 2);
    }

    /// Suite case `get-vanilla`, query form.
    #[test]
    fn get_vanilla_presigned_url_matches_the_suite() {
        let url = get("https://example.amazonaws.com/");
        let presigned = presign(&suite(None), "GET", &url, &[], 3600).unwrap();
        assert_eq!(
            presigned.expose(),
            "https://example.amazonaws.com/?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIDEXAMPLE%2F20150830%2Fus-east-1%2Fservice%2Faws4_request\
             &X-Amz-Date=20150830T123600Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host\
             &X-Amz-Signature=e93c787ed7f371d5c6b165c1b38ede9550f4dce4144713e844b25b7192d3865d"
        );
    }

    /// Suite case `get-vanilla-query-order-key-case`: query parameters are sorted.
    #[test]
    fn query_parameters_are_sorted_as_in_the_suite() {
        let url = get("https://example.amazonaws.com/?Param2=value2&Param1=value1");
        let request = Unsigned {
            method: "GET",
            url: &url,
            headers: &[],
            body: b"",
            sign_body: false,
        };
        let headers = sign_headers(&suite(None), &request).unwrap();
        assert!(added(&headers, "authorization").ends_with(
            "Signature=b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"
        ));
    }

    /// Suite case `get-vanilla-with-session-token`, both forms: temporary credentials.
    #[test]
    fn a_session_token_is_signed_as_in_the_suite() {
        let url = get("https://example.amazonaws.com/");
        let request = Unsigned {
            method: "GET",
            url: &url,
            headers: &[],
            body: b"",
            sign_body: false,
        };
        let headers = sign_headers(&suite(Some(SUITE_TOKEN)), &request).unwrap();
        assert_eq!(added(&headers, "x-amz-security-token"), SUITE_TOKEN);
        assert_eq!(
            added(&headers, "authorization"),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date;x-amz-security-token, \
             Signature=07ec1639c89043aa0e3e2de82b96708f198cceab042d4a97044c66dd9f74e7f8"
        );

        let presigned = presign(&suite(Some(SUITE_TOKEN)), "GET", &url, &[], 3600).unwrap();
        assert_eq!(
            presigned.expose(),
            "https://example.amazonaws.com/?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIDEXAMPLE%2F20150830%2Fus-east-1%2Fservice%2Faws4_request\
             &X-Amz-Date=20150830T123600Z&X-Amz-Expires=3600\
             &X-Amz-Security-Token=6e86291e8372ff2a2260956d9b8aae1d763fbf315fa00fa31553b73ebf194267\
             &X-Amz-SignedHeaders=host\
             &X-Amz-Signature=7ff2b50b376cb4d151970630573d6291dc128cc5c2a12ffb237f73cc53f67b6c"
        );
    }

    /// Suite case `post-x-www-form-urlencoded`: a signed body and its hash header.
    #[test]
    fn a_form_body_is_signed_as_in_the_suite() {
        let url = get("https://example.amazonaws.com/");
        let request = Unsigned {
            method: "POST",
            url: &url,
            headers: &[
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-length", "13"),
            ],
            body: b"Param1=value1",
            sign_body: true,
        };
        let headers = sign_headers(&suite(None), &request).unwrap();
        assert_eq!(
            added(&headers, "x-amz-content-sha256"),
            "9095672bbd1f56dfc5b65f3e153adc8731a4a654192329106275f4c7b24d0b6e"
        );
        assert_eq!(
            added(&headers, "authorization"),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=content-length;content-type;host;x-amz-content-sha256;x-amz-date, \
             Signature=d3875051da38690788ef43de4db0d8f280229d82040bfac253562e56c3f20e0b"
        );
    }

    #[test]
    fn the_signed_headers_hide_their_values_from_debug() {
        let url = get("https://example.amazonaws.com/");
        let request = Unsigned {
            method: "GET",
            url: &url,
            headers: &[],
            body: b"",
            sign_body: false,
        };
        let headers = sign_headers(&suite(Some(SUITE_TOKEN)), &request).unwrap();
        let debug = format!("{headers:?}");
        assert!(!debug.contains(SUITE_TOKEN));
        assert!(!debug.contains("Signature="));
    }
}
