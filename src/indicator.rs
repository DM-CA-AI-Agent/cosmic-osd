// SPDX-License-Identifier: GPL-3.0-only

//! What an indicator shows.

use cosmic_comp_config::input::TouchpadOverride;

pub use crate::audio::model::NodeVolume;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMode {
    All,
    External,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Indicator {
    /// A screen level on a coarse backlight, in twentieths.
    DisplayBrightness(f64),
    /// A screen level on a fine backlight.
    DisplayBrightnessExact(f64),
    DisplayToggle(DisplayMode),
    KeyboardBrightness(f64),
    KeyboardLayout(String),
    SinkVolume(NodeVolume),
    SourceVolume(NodeVolume),
    AirplaneMode(bool),
    TouchpadEnabled(TouchpadOverride),
}

impl Indicator {
    /// The screen brightness indicator for `level` out of `max`.
    pub fn screen(level: i32, max: i32) -> Self {
        if max <= 20 {
            Self::DisplayBrightness(f64::from(level + 1) / 20.0)
        } else {
            Self::DisplayBrightnessExact(f64::from(level) / f64::from(max))
        }
    }

    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::DisplayBrightness(_) | Self::DisplayBrightnessExact(_) => {
                "display-brightness-symbolic"
            }
            Self::DisplayToggle(DisplayMode::All) => "laptop-symbolic",
            Self::DisplayToggle(DisplayMode::External) => "display-symbolic",
            Self::KeyboardBrightness(_) => "keyboard-brightness-symbolic",
            Self::KeyboardLayout(_) => "input-keyboard-symbolic",
            Self::AirplaneMode(true) => "airplane-mode-symbolic",
            Self::AirplaneMode(false) => "airplane-mode-disabled-symbolic",
            Self::SinkVolume(NodeVolume { volume, mute }) => match volume {
                _ if *mute || *volume == 0 => "audio-volume-muted-symbolic",
                ..33 => "audio-volume-low-symbolic",
                33..66 => "audio-volume-medium-symbolic",
                66..=100 => "audio-volume-high-symbolic",
                _ => "audio-volume-overamplified-symbolic",
            },
            Self::SourceVolume(NodeVolume { volume, mute }) => match volume {
                _ if *mute || *volume == 0 => "microphone-sensitivity-muted-symbolic",
                ..33 => "microphone-sensitivity-low-symbolic",
                33..66 => "microphone-sensitivity-medium-symbolic",
                _ => "microphone-sensitivity-high-symbolic",
            },
            Self::TouchpadEnabled(TouchpadOverride::None) => "input-touchpad-symbolic",
            Self::TouchpadEnabled(TouchpadOverride::ForceDisable) => "touchpad-disabled-symbolic",
        }
    }

    /// The percentage to show, for indicators which have one.
    pub fn percent(&self) -> Option<u32> {
        match self {
            Self::DisplayBrightness(value) => {
                let rung = (value * 20.0).round().min(20.0) as u32;
                // The dimmest step still lights the screen, so never says 0%.
                Some(if rung == 0 && *value > 0.0 {
                    1
                } else {
                    5 * rung
                })
            }
            Self::DisplayBrightnessExact(value) => {
                Some((value * 100.0).round().clamp(1.0, 100.0) as u32)
            }
            Self::KeyboardBrightness(value) => Some((value * 100.0) as u32),
            Self::SinkVolume(node) | Self::SourceVolume(node) => {
                Some(if node.mute { 0 } else { node.volume })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_never_reads_zero_while_the_screen_is_lit() {
        assert_eq!(Indicator::screen(0, 19).percent(), Some(5));
        assert_eq!(Indicator::screen(19, 19).percent(), Some(100));
        assert_eq!(Indicator::screen(0, 1000).percent(), Some(1));
        assert_eq!(Indicator::screen(505, 1000).percent(), Some(51));
    }

    #[test]
    fn a_muted_device_reads_zero() {
        let muted = Indicator::SinkVolume(NodeVolume {
            volume: 80,
            mute: true,
        });
        assert_eq!(muted.percent(), Some(0));
        assert_eq!(muted.icon_name(), "audio-volume-muted-symbolic");
    }
}
