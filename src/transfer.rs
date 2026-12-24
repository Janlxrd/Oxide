use crate::core::{Core, find_meta, now_ms, post};
use futures_util::StreamExt;
use nuvio::stremio;

impl Core {
    pub fn import_stremio(&mut self) {
        self.cancel_transfer();
        self.ui.set_stremio("Asking Stremio for a code".into());
        let (http, client, dir, profile, mut manifests) = (self.http.clone(), self.client.clone(), self.dir.clone(), self.state.profile, self.state.manifests());
        self.transfer = Some(self.rt.spawn(async move {
            let work = async {
                let (code, link) = stremio::code(&http).await?;
                let shown = format!("Approve it in your browser. The code is {code}.");
                post(move |c| {
                    if c.transfer.is_some() {
                        c.ui.set_stremio(shown.into());
                        if stremio::test_server().is_none() {
                            c.open_link(&link);
                        }
                    }
                });
                let key = stremio::wait(&http, &code).await?;
                post(|c| {
                    if c.transfer.is_some() {
                        c.ui.set_stremio("Copying your things from Stremio".into());
                    }
                });
                let (mut got, shows) = stremio::pull(&http, &key).await?;
                manifests.extend(got.addons.iter().filter_map(|a| a.manifest.clone()));
                let (client, manifests, dir) = (&client, &manifests, &dir);
                let seen: Vec<Option<Vec<String>>> = futures_util::stream::iter(shows)
                    .map(|s| async move { find_meta(client, manifests, dir, &s.kind, &s.id).await.ok().map(|m| stremio::watched(&s.watched, &m)) })
                    .buffer_unordered(6)
                    .collect()
                    .await;
                let missed = seen.iter().filter(|s| s.is_none()).count();
                got.watched.extend(seen.into_iter().flatten().flatten());
                anyhow::Ok((got, missed))
            };
            let done = work.await;
            post(move |c| {
                if c.transfer.take().is_none() {
                    return;
                }
                c.ui.set_stremio("".into());
                match done {
                    Ok(_) if c.state.profile != profile => c.toast("You switched profiles, so nothing was copied. Try again."),
                    Ok((got, missed)) => {
                        let [addons, titles, positions, watched] = c.state.take_in(got, now_ms());
                        c.brought_in();
                        let rest = if missed > 0 { format!(". Couldn't read the watched episodes of {missed} shows") } else { String::new() };
                        c.toast(format!("Copied from Stremio: {addons} addons, {titles} library titles, {positions} watch positions and {watched} watched marks{rest}"));
                    }
                    Err(e) => c.toast(format!("Couldn't copy from Stremio: {}", e.downcast::<reqwest::Error>().map_or_else(|e| e.to_string(), |_| "no answer from its server".into()))),
                }
            });
        }));
    }

    pub fn cancel_transfer(&mut self) {
        if let Some(t) = self.transfer.take() {
            t.abort();
        }
        self.ui.set_stremio("".into());
    }
}
