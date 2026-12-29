// SPDX-License-Identifier: GPL-3.0-only

//! Turning the internal display on and off, and numbering the displays.

use std::process::Stdio;

use cosmic_randr_shell::{List, Output};
use tokio::io::AsyncWriteExt;

use crate::indicator::DisplayMode;

fn is_internal(output: &Output) -> bool {
    ["eDP-", "LVDS-", "DSI-"]
        .iter()
        .any(|prefix| output.name.starts_with(prefix))
}

/// Turns the internal display off if another is on, or back on. Returns what is
/// now lit, or `None` if nothing was changed.
pub async fn toggle_internal() -> Option<DisplayMode> {
    let mut list = match cosmic_randr_shell::list().await {
        Ok(list) => list,
        Err(error) => {
            log::error!("cannot list displays with cosmic-randr: {error}");
            return None;
        }
    };
    let mode = plan_toggle(&mut list)?;
    let mut command = tokio::process::Command::new("cosmic-randr");
    command.arg("kdl").stdin(Stdio::piped());
    let mut child = command
        .spawn()
        .inspect_err(|error| log::error!("cannot run cosmic-randr: {error}"))
        .ok()?;
    let document = kdl::KdlDocument::from(list).to_string();
    if let Some(mut stdin) = child.stdin.take()
        && let Err(error) = stdin.write_all(document.as_bytes()).await
    {
        log::error!("cannot send the layout to cosmic-randr: {error}");
    }
    match child.wait().await {
        Ok(status) if status.success() => Some(mode),
        result => {
            log::error!("cosmic-randr did not apply the layout: {result:?}");
            None
        }
    }
}

/// Edits `list` to the toggled layout.
fn plan_toggle(list: &mut List) -> Option<DisplayMode> {
    let mut taken: Vec<((i32, i32), (u32, u32))> = list
        .outputs
        .values()
        .filter(|output| output.enabled)
        .filter_map(|output| {
            let mode = list.modes.get(output.current?)?;
            Some((output.position, mode.size))
        })
        .collect();
    taken.sort_by_key(|(position, _)| position.0);

    let external_is_on = list
        .outputs
        .values()
        .any(|output| output.enabled && !is_internal(output));
    let mut internal: Vec<&mut Output> = list
        .outputs
        .values_mut()
        .filter(|output| is_internal(output))
        .collect();
    if internal.is_empty() {
        log::error!("no internal display found");
        return None;
    }

    if internal.iter().all(|output| output.enabled) {
        if !external_is_on {
            log::info!("not turning off the only display");
            return None;
        }
        for output in internal {
            output.enabled = false;
        }
        return Some(DisplayMode::External);
    }

    for output in &mut internal {
        output.enabled = true;
        let Some(first) = output.modes.first().copied() else {
            continue;
        };
        let mode = output
            .modes
            .iter()
            .copied()
            .find(|mode| list.modes.get(*mode).is_some_and(|mode| mode.preferred))
            .unwrap_or(first);
        output.current = Some(mode);
        let Some(size) = list.modes.get(mode).map(|mode| mode.size) else {
            continue;
        };
        // Place it to the right of the leftmost display which leaves it room.
        let free = taken
            .iter()
            .map(|((x, y), (width, _))| (x + *width as i32, *y))
            .find(|(x, y)| {
                !taken.iter().any(|((other_x, other_y), (width, height))| {
                    !(*x >= other_x + *width as i32
                        || x + size.0 as i32 <= *other_x
                        || *y >= other_y + *height as i32
                        || y + size.1 as i32 <= *other_y)
                })
            });
        if let Some(position) = free {
            output.position = position;
            taken.push((position, size));
            taken.sort_by_key(|(position, _)| position.0);
        }
    }
    Some(DisplayMode::All)
}

/// The enabled displays' names with the numbers COSMIC Settings gives them.
/// Empty unless there are at least two to tell apart.
pub async fn numbered() -> Vec<(String, u32)> {
    // Give cosmic-randr a moment to see a change which just happened.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    match cosmic_randr_shell::list().await {
        Ok(list) => number(
            list.outputs
                .values()
                .filter(|output| output.enabled)
                .map(|output| output.name.clone())
                .collect(),
        ),
        Err(error) => {
            log::error!("cannot list displays with cosmic-randr: {error}");
            Vec::new()
        }
    }
}

fn number(mut names: Vec<String>) -> Vec<(String, u32)> {
    if names.len() < 2 {
        return Vec::new();
    }
    names.sort();
    names.into_iter().zip(1..).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_are_numbered_by_name_when_there_is_more_than_one() {
        assert_eq!(number(vec!["DP-1".into()]), []);
        assert_eq!(
            number(vec!["eDP-1".into(), "DP-1".into()]),
            [("DP-1".to_string(), 1), ("eDP-1".to_string(), 2)]
        );
    }
}
