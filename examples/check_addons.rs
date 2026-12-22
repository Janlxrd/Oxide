use futures_util::future::join_all;
use nuvio::{addon::Client, import, stream::Source};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let got = import::read(&import::nuvio_dir(), 1)?;
    println!("addons {} library {} progress {} watched {} home rows {}", got.data.addons.len(), got.data.library.len(), got.data.progress.len(), got.data.watched.len(), got.rows.len());
    let client = Client::new(reqwest::Client::builder().user_agent("NuvioRs").build()?);
    let lines = join_all(got.data.addons.iter().enumerate().map(|(i, a)| {
        let client = client.clone();
        async move {
            let state = if a.enabled { "on" } else { "off" };
            let m = match client.manifest(&a.url).await {
                Ok(m) => m,
                Err(e) => return format!("{i:2} {state} FAIL manifest: {e}"),
            };
            let mut parts = vec![];
            if let Some(c) = m.home_catalogs().next() {
                parts.push(match client.catalog(&m, c, &[]).await {
                    Ok(x) => format!("catalogs {} (first: {} titles)", m.catalogs.len(), x.len()),
                    Err(e) => format!("catalog FAIL {e}"),
                });
            }
            if m.supports("meta", "movie", "tt0111161") {
                parts.push(client.meta(&m, "movie", "tt0111161").await.map_or_else(|e| format!("meta FAIL {e}"), |_| "meta ok".into()));
            }
            if m.supports("stream", "movie", "tt0111161") {
                parts.push(match client.streams(&m, "movie", "tt0111161").await {
                    Ok(s) => {
                        let n = |f: fn(&Source) -> bool| s.iter().filter(|x| f(&x.source)).count();
                        format!("streams {} direct {} torrent {} external", n(|s| matches!(s, Source::Direct(_))), n(|s| matches!(s, Source::Torrent { .. })), n(|s| matches!(s, Source::External(_))))
                    }
                    Err(e) => format!("streams FAIL {e}"),
                });
            }
            if m.supports("subtitles", "movie", "tt0111161") {
                parts.push(client.subtitles(&m, "movie", "tt0111161").await.map_or_else(|e| format!("subtitles FAIL {e}"), |s| format!("subtitles {}", s.len())));
            }
            format!("{i:2} {state} {}: {}", m.name, parts.join(", "))
        }
    }))
    .await;
    println!("{}", lines.join("\n"));
    Ok(())
}
