// Copyright 2026 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

pub mod model;
use cosmic_settings_audio_client::{self as audio_client, CosmicAudioProxy};
use futures::StreamExt;
use futures::channel::mpsc;
pub use model::{Model, Response};

/// Sends the audio server's events for as long as someone is listening.
/// `Event::None` follows each new connection, so the model can start over.
pub async fn watch(events: mpsc::UnboundedSender<Option<audio_client::Event>>) {
    // Retried every few seconds, so only the first failure is worth a message.
    let mut reported = false;
    loop {
        match audio_client::connect().await {
            Ok(mut client) => {
                if let Ok(Ok(stream)) = client.recv_events().await {
                    let mut stream = std::pin::pin!(stream);
                    if events.unbounded_send(None).is_err() {
                        return;
                    }
                    while let Some(event) = stream.next().await {
                        match event {
                            Ok(event) => {
                                if events.unbounded_send(Some(event)).is_err() {
                                    return;
                                }
                            }
                            Err(why) => log::error!("audio client channel: {why:?}"),
                        }
                    }
                }
            }
            Err(why) if !reported => {
                reported = true;
                log::error!("cannot connect to the audio service: {why:?}");
            }
            Err(_) => {}
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}

/// Switches a device with a combined jack between headphones and a headset.
pub async fn select_profile(device: u32, headset: bool) {
    let Ok(mut client) = audio_client::connect().await else {
        log::error!("cannot connect to the audio service");
        return;
    };
    let result = if headset {
        client.conn.select_headset_profile(device).await.map(drop)
    } else {
        client.conn.select_headphone_profile(device).await.map(drop)
    };
    if let Err(why) = result {
        log::error!("cannot select the audio profile: {why:?}");
    }
}
