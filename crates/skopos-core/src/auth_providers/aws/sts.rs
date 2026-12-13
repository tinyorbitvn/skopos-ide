//! STS answers in the awsQuery protocol (XML), https://smithy.io/2.0/aws/protocols/aws-query-protocol.html.

use serde::Deserialize;

use crate::auth_providers::aws::credentials::{checked, AwsCredentials, RawCredentials};
use crate::auth_providers::transport::{self, Answer};
use crate::auth_providers::Timestamp;
use crate::error::CoreResult;
use crate::secrets::Secret;

/// The STS API version every request names.
pub(super) const VERSION: &str = "2011-06-15";

#[derive(Deserialize)]
struct WebIdentityAnswer {
    #[serde(rename = "AssumeRoleWithWebIdentityResult")]
    result: StsResult,
}

#[derive(Deserialize)]
struct AssumeRoleAnswer {
    #[serde(rename = "AssumeRoleResult")]
    result: StsResult,
}

#[derive(Deserialize)]
struct StsResult {
    #[serde(rename = "Credentials")]
    credentials: StsCredentials,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StsCredentials {
    access_key_id: Secret,
    secret_access_key: Secret,
    session_token: Secret,
    expiration: String,
}

#[derive(Deserialize)]
struct ErrorAnswer {
    #[serde(rename = "Error")]
    error: QueryError,
}

#[derive(Deserialize)]
struct QueryError {
    #[serde(rename = "Code", default)]
    code: Option<String>,
    #[serde(rename = "Message", default)]
    message: Option<String>,
}

pub(super) enum Action {
    WebIdentity,
    AssumeRole,
}

/// The credentials of a successful answer, or the error STS named.
pub(super) fn credentials(
    step: &str,
    answer: &Answer,
    action: Action,
    now: Timestamp,
) -> CoreResult<AwsCredentials> {
    let text = std::str::from_utf8(&answer.body);
    if !answer.status.is_success() {
        let error = text
            .ok()
            .and_then(|text| quick_xml::de::from_str::<ErrorAnswer>(text).ok())
            .map(|answer| answer.error);
        let (code, message) = match error {
            Some(error) => (error.code, error.message),
            None => (None, None),
        };
        return Err(transport::status_error(
            step,
            answer.status,
            code.as_deref(),
            message.as_deref(),
        ));
    }
    let text = text.map_err(|_| transport::unreadable(step))?;
    let credentials = match action {
        Action::WebIdentity => quick_xml::de::from_str::<WebIdentityAnswer>(text)
            .map(|answer| answer.result.credentials),
        Action::AssumeRole => quick_xml::de::from_str::<AssumeRoleAnswer>(text)
            .map(|answer| answer.result.credentials),
    }
    .map_err(|_| transport::unreadable(step))?;
    checked(
        step,
        RawCredentials {
            access_key_id: credentials.access_key_id,
            secret_access_key: credentials.secret_access_key,
            session_token: credentials.session_token,
            expiration: credentials.expiration,
        },
        now,
    )
}
