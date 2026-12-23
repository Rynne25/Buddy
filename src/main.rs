use buddy::config::load_config;
use buddy::orchestrator::Orchestrator;
use buddy::win::com::{display_rects, ensure_per_monitor_dpi_v2};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let dpi_v2_applied = ensure_per_monitor_dpi_v2();
    let displays = display_rects();
    let primary = displays.first().copied().unwrap_or_default();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        let cfg = load_config()?;
        let http = buddy::ai::http::AiHttpClient::from_config(&cfg)?;
        let st = http.health_check().await?;
        let (mics, speakers) = buddy::win::audio::list_audio_devices();
        let fxsound = speakers.iter().any(|d| d.is_default && d.is_fxsound);
        println!(
            "buddy v{} probe OK (dpi_v2={}, primary={}x{}, aistudio={}, ready={}/{}, mics={}, speakers={}, fxsound_default={})",
            env!("CARGO_PKG_VERSION"),
            dpi_v2_applied,
            primary.w,
            primary.h,
            st.version,
            st.accounts_ready,
            st.accounts_total,
            mics.len(),
            speakers.len(),
            fxsound
        );
        return Ok(());
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        dpi_v2_applied,
        primary_w = primary.w,
        primary_h = primary.h,
        "starting Buddy"
    );

    let mut orch = Orchestrator::start(None).await?;
    orch.run().await?;
    Ok(())
}
