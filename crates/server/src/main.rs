use clap::Parser;
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let settings =
        spacewalk_server::config::Settings::load(spacewalk_server::config::Cli::parse())?;
    let config = settings.service()?;
    let listener = tokio::net::TcpListener::bind(settings.listen).await?;
    eprintln!(
        "listening on {}{} brain={:?}",
        listener.local_addr()?,
        settings.route,
        settings.brain
    );
    axum::serve(listener, spacewalk_server::router(config))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
