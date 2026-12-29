// SPDX-License-Identifier: GPL-3.0-only

//! The state of the password dialog: when an answer may be sent, and what a
//! refusal does.

use super::helper::Event;

#[derive(Debug, Default)]
pub struct Prompt {
    /// What PAM asked for.
    pub label: String,
    /// Whether the answer may be shown as typed.
    pub echo: bool,
    /// Something PAM said.
    pub message: Option<String>,
    /// Whether the last answer was refused.
    pub refused: bool,
    /// Whether PAM is waiting for an answer.
    waiting: bool,
    answered: bool,
}

/// What the dialog must do after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    /// Empty the field, for another try.
    Clear,
    /// Close, reporting whether the user proved who they are.
    Finish(bool),
}

impl Prompt {
    pub fn can_answer(&self) -> bool {
        self.waiting
    }

    /// Takes the right to send one answer to the prompt that is waiting.
    pub fn answer(&mut self) -> bool {
        let waiting = self.waiting;
        self.waiting = false;
        self.answered |= waiting;
        waiting
    }

    pub fn event(&mut self, event: Event) -> Step {
        match event {
            Event::Prompt { label, echo } => {
                self.label = label;
                self.echo = echo;
                self.waiting = true;
                // Some PAM modules ask again instead of failing.
                if std::mem::take(&mut self.answered) {
                    self.refused = true;
                    return Step::Clear;
                }
                Step::Stay
            }
            Event::Message(message) => {
                self.message = Some(message);
                Step::Stay
            }
            Event::Refused => {
                self.refused = true;
                self.waiting = false;
                self.answered = false;
                Step::Clear
            }
            Event::Succeeded => Step::Finish(true),
            Event::Failed => Step::Finish(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt() -> Event {
        Event::Prompt {
            label: "Password:".into(),
            echo: false,
        }
    }

    #[test]
    fn one_answer_per_prompt() {
        let mut state = Prompt::default();
        assert!(!state.answer(), "nothing has been asked yet");
        assert_eq!(state.event(prompt()), Step::Stay);
        assert!(state.answer());
        assert!(!state.answer(), "a second press sends nothing");
    }

    #[test]
    fn a_refusal_clears_the_field_and_waits_for_the_next_prompt() {
        let mut state = Prompt::default();
        state.event(prompt());
        state.answer();
        assert_eq!(state.event(Event::Refused), Step::Clear);
        assert!(state.refused);
        assert!(!state.can_answer());
        assert_eq!(state.event(prompt()), Step::Stay);
        assert!(state.can_answer());
    }

    #[test]
    fn being_asked_again_means_the_answer_was_wrong() {
        let mut state = Prompt::default();
        state.event(prompt());
        state.answer();
        assert_eq!(state.event(prompt()), Step::Clear);
        assert!(state.refused);
    }

    #[test]
    fn verdicts_close_the_dialog() {
        assert_eq!(
            Prompt::default().event(Event::Succeeded),
            Step::Finish(true)
        );
        assert_eq!(Prompt::default().event(Event::Failed), Step::Finish(false));
    }
}
