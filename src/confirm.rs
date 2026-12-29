// SPDX-License-Identifier: GPL-3.0-only

//! The countdown before a session is ended or a device profile is chosen.

use crate::task::OsdTask;

pub const COUNTDOWN_SECONDS: u8 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub task: OsdTask,
    pub seconds_left: u8,
}

impl Confirmation {
    /// A confirmation for `task`, or `None` if it needs none.
    pub fn new(task: OsdTask) -> Option<Self> {
        matches!(
            task,
            OsdTask::LogOut
                | OsdTask::Restart
                | OsdTask::Shutdown
                | OsdTask::EnterBios
                | OsdTask::ConfirmHeadphones { .. }
        )
        .then_some(Self {
            task,
            seconds_left: COUNTDOWN_SECONDS,
        })
    }

    /// Passes one second. Returns the task once time has run out.
    pub fn tick(&mut self) -> Option<OsdTask> {
        self.seconds_left = self.seconds_left.saturating_sub(1);
        (self.seconds_left == 0).then_some(self.task)
    }

    pub fn choose_headset(&mut self, headset: bool) {
        if let OsdTask::ConfirmHeadphones {
            selected_headset, ..
        } = &mut self.task
        {
            *selected_headset = headset;
        }
    }

    /// The name the translations select their wording by.
    pub fn action_name(&self) -> &'static str {
        match self.task {
            OsdTask::EnterBios => "enter-bios",
            OsdTask::LogOut => "log-out",
            OsdTask::Restart => "restart",
            OsdTask::Shutdown => "shutdown",
            _ => "confirm-device-type",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_out_after_a_minute() {
        let mut confirmation = Confirmation::new(OsdTask::Shutdown).unwrap();
        for _ in 1..COUNTDOWN_SECONDS {
            assert_eq!(confirmation.tick(), None);
        }
        assert_eq!(confirmation.tick(), Some(OsdTask::Shutdown));
    }

    #[test]
    fn indicators_need_no_confirmation() {
        assert_eq!(Confirmation::new(OsdTask::Touchpad), None);
        assert_eq!(Confirmation::new(OsdTask::IdentifyDisplays), None);
    }
}
