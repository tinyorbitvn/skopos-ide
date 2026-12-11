//! Runs the fake OpenID Connect provider until Ctrl+C, for manual tests.
//!
//! Usage: `skopos-fakeoidc [user name] [group ...]` (default user `alice`, no groups).

use skopos_fakeoidc::{FakeOidc, FakePerson, CLIENT_ID};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let user = args.next().unwrap_or_else(|| "alice".to_string());
    let groups: Vec<String> = args.collect();
    let group_names: Vec<&str> = groups.iter().map(String::as_str).collect();
    let fake = FakeOidc::start(FakePerson::new(&user, &group_names)).await?;
    println!("issuer: {}", fake.issuer());
    println!("client id: {CLIENT_ID}");
    tokio::signal::ctrl_c().await?;
    drop(fake);
    Ok(())
}
