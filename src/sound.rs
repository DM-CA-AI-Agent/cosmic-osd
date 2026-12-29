// SPDX-License-Identifier: GPL-3.0-only

//! The volume change sound, and the way to the sound settings.

use std::process::Stdio;

pub fn play_volume_change(runtime: &tokio::runtime::Handle) {
    let sounds = xdg::BaseDirectories::with_prefix("sounds");
    let Some(path) = sounds.find_data_file("freedesktop/stereo/audio-volume-change.oga") else {
        log::warn!("the volume change sound is not installed");
        return;
    };
    runtime.spawn(async move {
        let played = tokio::process::Command::new("pw-play")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["--media-role", "Notification"])
            .arg(path)
            .status()
            .await;
        if let Err(error) = played {
            log::warn!("cannot play a sound: {error}");
        }
    });
}

/// Opens COSMIC Settings at its sound page, with a token so it may take focus.
pub async fn open_settings(session: zbus::Connection, token: Option<String>) {
    let mut environment = Vec::new();
    if let Some(token) = token {
        environment.push(("XDG_ACTIVATION_TOKEN".to_string(), token.clone()));
        environment.push(("DESKTOP_STARTUP_ID".to_string(), token));
    }
    let executable = cosmic_launch::CustomExecutable::new(
        String::from("com.system76.CosmicSettings"),
        String::from("cosmic-settings sound"),
    );
    if let Err(error) = cosmic_launch::spawn(
        &session,
        &executable,
        None,
        &[],
        None,
        environment,
        &[] as &[String],
    )
    .await
    {
        log::error!("cannot launch cosmic-settings: {error}");
    }
}
