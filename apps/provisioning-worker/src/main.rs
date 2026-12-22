//! Provisioning worker. Phase 0: process lifecycle and health only, no jobs yet.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("provisioning-worker").await
}
