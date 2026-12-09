//! The IAM Identity Center portal API, for the accounts and roles a signed-in person may use
//! (spec §6.1.5). Only this file sends the token, in the `x-amz-sso_bearer_token` header.

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use url::Url;

use crate::cloud::{validate, AwsAccount};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Pages read at most for one list.
const PAGE_LIMIT: usize = 50;
const PAGE_SIZE: &str = "100";
const MAX_BODY: usize = 4 * 1024 * 1024;
pub(crate) const EXPIRED: &str = "The sign-in has expired or was refused. Sign in again.";

/// The `message` of a portal error body, trimmed and cut to a readable length.
fn error_message(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct ErrorBody {
        message: Option<String>,
    }
    let message = serde_json::from_slice::<ErrorBody>(body).ok()?.message?;
    let message = message.trim();
    if message.is_empty() {
        return None;
    }
    Some(message.chars().take(300).collect())
}

/// The portal host of `region`, from the SDK's endpoint rules for the `sso` service.
pub(crate) fn portal_base(region: &str, hook: Option<&str>) -> String {
    if let Some(base) = hook {
        return base.trim_end_matches('/').to_owned();
    }
    let suffix = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("https://portal.sso.{region}.{suffix}")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountsPage {
    account_list: Option<Vec<AccountItem>>,
    next_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountItem {
    account_id: String,
    account_name: Option<String>,
    email_address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RolesPage {
    role_list: Option<Vec<RoleItem>>,
    next_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoleItem {
    role_name: String,
}

pub(crate) struct Portal {
    client: reqwest::Client,
    base: String,
}

impl Portal {
    pub(crate) fn new(base: String, proxy: Option<&str>, https_only: bool) -> CoreResult<Portal> {
        // As in tools/download.rs: reqwest takes the process's TLS provider, which must be ring.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = proxy {
            let proxy = reqwest::Proxy::all(proxy).map_err(|_| {
                IpcError::new(
                    ErrorCode::InvalidInput,
                    "the HTTP proxy in Preferences is not a valid URL",
                )
            })?;
            builder = builder.proxy(proxy);
        }
        let client = builder.build().map_err(|e| {
            IpcError::new(
                ErrorCode::Internal,
                format!("cannot reach the AWS portal: {}", e.without_url()),
            )
        })?;
        Ok(Portal { client, base })
    }

    pub(crate) async fn accounts(&self, token: &Secret) -> CoreResult<Vec<AwsAccount>> {
        let mut accounts = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..PAGE_LIMIT {
            let mut query = vec![("max_result".to_owned(), PAGE_SIZE.to_owned())];
            if let Some(next) = &next {
                query.push(("next_token".to_owned(), next.clone()));
            }
            let page: AccountsPage = self.get("/assignment/accounts", query, token).await?;
            for item in page.account_list.unwrap_or_default() {
                if validate::aws_account_id(&item.account_id).is_err() {
                    continue;
                }
                let name = item
                    .account_name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| item.account_id.clone());
                accounts.push(AwsAccount {
                    id: item.account_id,
                    name,
                    email: item.email_address,
                });
            }
            next = page.next_token.filter(|token| !token.is_empty());
            if next.is_none() {
                break;
            }
        }
        accounts.sort_by_key(|account| account.name.to_lowercase());
        Ok(accounts)
    }

    pub(crate) async fn roles(&self, token: &Secret, account_id: &str) -> CoreResult<Vec<String>> {
        let mut roles = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..PAGE_LIMIT {
            let mut query = vec![
                ("account_id".to_owned(), account_id.to_owned()),
                ("max_result".to_owned(), PAGE_SIZE.to_owned()),
            ];
            if let Some(next) = &next {
                query.push(("next_token".to_owned(), next.clone()));
            }
            let page: RolesPage = self.get("/assignment/roles", query, token).await?;
            for item in page.role_list.unwrap_or_default() {
                if validate::aws_role_name(&item.role_name).is_ok() {
                    roles.push(item.role_name);
                }
            }
            next = page.next_token.filter(|token| !token.is_empty());
            if next.is_none() {
                break;
            }
        }
        roles.sort();
        roles.dedup();
        Ok(roles)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: Vec<(String, String)>,
        token: &Secret,
    ) -> CoreResult<T> {
        let mut url = Url::parse(&format!("{}{path}", self.base)).map_err(|_| {
            IpcError::new(
                ErrorCode::Internal,
                "the AWS portal address is not a valid URL",
            )
        })?;
        url.query_pairs_mut().extend_pairs(query);
        let response = self
            .client
            .get(url)
            .header("x-amz-sso_bearer_token", token.expose())
            .send()
            .await
            .map_err(|e| {
                IpcError::new(
                    ErrorCode::Unreachable,
                    format!("cannot reach the AWS portal: {}", e.without_url()),
                )
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(IpcError::new(ErrorCode::Unauthorized, EXPIRED));
        }
        if !status.is_success() {
            let detail = response
                .bytes()
                .await
                .ok()
                .filter(|body| body.len() <= MAX_BODY)
                .and_then(|body| error_message(&body));
            return Err(IpcError::new(
                ErrorCode::Unreachable,
                match detail {
                    Some(detail) => format!("The AWS portal answered {status}: {detail}"),
                    None => format!("The AWS portal answered {status}."),
                },
            ));
        }
        let body = response.bytes().await.map_err(|e| {
            IpcError::new(
                ErrorCode::Unreachable,
                format!("cannot read the AWS portal's answer: {}", e.without_url()),
            )
        })?;
        if body.len() > MAX_BODY {
            return Err(IpcError::new(
                ErrorCode::Internal,
                "The AWS portal's answer is too large.",
            ));
        }
        serde_json::from_slice(&body).map_err(|_| {
            IpcError::new(
                ErrorCode::Internal,
                "The AWS portal sent an answer that could not be read.",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::{json, Value};

    use super::*;

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}")
    }

    fn signed(headers: &HeaderMap) -> bool {
        headers
            .get("x-amz-sso_bearer_token")
            .and_then(|v| v.to_str().ok())
            == Some("good-token")
    }

    fn router() -> Router {
        Router::new()
            .route(
                "/assignment/accounts",
                get(|headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    if !signed(&headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({ "message": "Session token not found or invalid" })));
                    }
                    let page: Value = match q.get("next_token").map(String::as_str) {
                        None => json!({
                            "accountList": [
                                { "accountId": "222233334444", "accountName": "staging", "emailAddress": "s@example.com" },
                                { "accountId": "bad", "accountName": "broken" }
                            ],
                            "nextToken": "p2"
                        }),
                        Some("p2") => json!({ "accountList": [{ "accountId": "111122223333", "accountName": "Prod" }] }),
                        Some(_) => json!({}),
                    };
                    (StatusCode::OK, Json(page))
                }),
            )
            .route(
                "/assignment/roles",
                get(|headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    if !signed(&headers) || q.get("account_id").map(String::as_str) != Some("111122223333") {
                        return (StatusCode::FORBIDDEN, Json(json!({})));
                    }
                    (StatusCode::OK, Json(json!({ "roleList": [
                        { "roleName": "ReadOnly", "accountId": "111122223333" },
                        { "roleName": "Admin Access" },
                        { "roleName": "AdministratorAccess" }
                    ] })))
                }),
            )
    }

    #[tokio::test]
    async fn lists_every_page_and_drops_bad_values() {
        let portal = Portal::new(serve(router()).await, None, false).unwrap();
        let accounts = portal.accounts(&Secret::new("good-token")).await.unwrap();
        let ids: Vec<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["111122223333", "222233334444"]);
        assert_eq!(accounts[1].email.as_deref(), Some("s@example.com"));
        let roles = portal
            .roles(&Secret::new("good-token"), "111122223333")
            .await
            .unwrap();
        assert_eq!(roles, ["AdministratorAccess", "ReadOnly"]);
    }

    #[tokio::test]
    async fn a_refused_token_says_sign_in_again() {
        let portal = Portal::new(serve(router()).await, None, false).unwrap();
        let refused = portal
            .accounts(&Secret::new("old-token"))
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unauthorized);
        assert_eq!(
            refused.message,
            "The sign-in has expired or was refused. Sign in again."
        );
        assert!(!format!("{refused:?}").contains("old-token"));
        let forbidden = portal
            .roles(&Secret::new("good-token"), "222233334444")
            .await
            .unwrap_err();
        assert_eq!(forbidden.code, ErrorCode::Unauthorized);
    }

    #[tokio::test]
    async fn a_server_error_carries_status_and_message() {
        let router = Router::new()
            .route(
                "/assignment/accounts",
                get(|| async {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "message": "Portal is busy" })),
                    )
                }),
            )
            .route(
                "/assignment/roles",
                get(|| async { (StatusCode::BAD_GATEWAY, "not json") }),
            );
        let portal = Portal::new(serve(router).await, None, false).unwrap();
        let token = Secret::new("good-token");
        let with_message = portal.accounts(&token).await.unwrap_err();
        assert_eq!(with_message.code, ErrorCode::Unreachable);
        assert_eq!(
            with_message.message,
            "The AWS portal answered 500 Internal Server Error: Portal is busy"
        );
        let without = portal.roles(&token, "111122223333").await.unwrap_err();
        assert_eq!(without.message, "The AWS portal answered 502 Bad Gateway.");
        assert!(!format!("{with_message:?}").contains("good-token"));
    }

    #[test]
    fn portal_hosts() {
        assert_eq!(
            portal_base("us-east-1", None),
            "https://portal.sso.us-east-1.amazonaws.com"
        );
        assert_eq!(
            portal_base("cn-north-1", None),
            "https://portal.sso.cn-north-1.amazonaws.com.cn"
        );
        assert_eq!(
            portal_base("us-east-1", Some("http://127.0.0.1:9/")),
            "http://127.0.0.1:9"
        );
    }
}
