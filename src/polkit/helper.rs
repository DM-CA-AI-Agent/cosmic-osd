// SPDX-License-Identifier: GPL-3.0-only

//! Talks to `polkit-agent-helper-1`, which runs the PAM conversation that checks
//! a password.

use std::io;
use std::path::Path;
use std::process::Stdio;

use futures::channel::mpsc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use zeroize::Zeroizing;

const HELPER_BIN_PATH: Option<&str> = option_env!("POLKIT_AGENT_HELPER_1");
const HELPER_SOCKET_PATH: &str = "/run/polkit/agent-helper.socket";
const ATTEMPTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// PAM wants an answer to `label`, shown as typed only if `echo`.
    Prompt {
        label: String,
        echo: bool,
    },
    /// Something PAM wants the user to read.
    Message(String),
    /// One attempt was refused. Another follows unless `Failed` does.
    Refused,
    Succeeded,
    /// No further attempt will be made.
    Failed,
}

/// A conversation with the helper. Dropping it ends the conversation.
pub struct Session {
    pub events: mpsc::UnboundedReceiver<Event>,
    pub answers: tokio::sync::mpsc::Sender<Zeroizing<String>>,
}

/// Starts checking the password of `user` for the request named `cookie`.
pub fn authenticate(runtime: &tokio::runtime::Handle, user: String, cookie: String) -> Session {
    let (events_sender, events) = mpsc::unbounded();
    let (answers, mut answers_receiver) = tokio::sync::mpsc::channel(1);
    runtime.spawn(async move {
        for _ in 0..ATTEMPTS {
            match attempt(&user, &cookie, &events_sender, &mut answers_receiver).await {
                Ok(Outcome::Succeeded) => {
                    events_sender.unbounded_send(Event::Succeeded).ok();
                    return;
                }
                Ok(Outcome::Refused) => {
                    if events_sender.unbounded_send(Event::Refused).is_err() {
                        return;
                    }
                }
                Ok(Outcome::Abandoned) => return,
                Err(error) => {
                    // The error's kind only, so that nothing from the
                    // conversation reaches the log.
                    log::error!("cannot talk to the polkit helper: {}", error.kind());
                    break;
                }
            }
        }
        events_sender.unbounded_send(Event::Failed).ok();
    });
    Session { events, answers }
}

enum Outcome {
    Succeeded,
    Refused,
    /// The dialog went away.
    Abandoned,
}

type Reader = Box<dyn AsyncBufRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

async fn attempt(
    user: &str,
    cookie: &str,
    events: &mpsc::UnboundedSender<Event>,
    answers: &mut tokio::sync::mpsc::Receiver<Zeroizing<String>>,
) -> io::Result<Outcome> {
    // The child is killed when this attempt ends.
    let mut child = None;
    let (reader, mut writer): (Reader, Writer) = if Path::new(HELPER_SOCKET_PATH).exists() {
        let (read, mut write) = UnixStream::connect(HELPER_SOCKET_PATH).await?.into_split();
        write_line(&mut write, user).await?;
        (Box::new(BufReader::new(read)), Box::new(write))
    } else {
        let path = HELPER_BIN_PATH.unwrap_or("/usr/libexec/polkit-agent-helper-1");
        let mut spawned = Command::new(path)
            .kill_on_drop(true)
            .arg(user)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (spawned.stdin.take(), spawned.stdout.take()) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        child = Some(spawned);
        (Box::new(BufReader::new(stdout)), Box::new(stdin))
    };
    write_line(&mut writer, cookie).await?;
    let outcome = converse(reader, writer, events, answers).await;
    drop(child);
    outcome
}

async fn converse(
    reader: Reader,
    mut writer: Writer,
    events: &mpsc::UnboundedSender<Event>,
    answers: &mut tokio::sync::mpsc::Receiver<Zeroizing<String>>,
) -> io::Result<Outcome> {
    // `Lines` keeps a half-read line across `select!`, which `read_line` does not.
    let mut lines = reader.lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Ok(Outcome::Refused);
                };
                let event = match parse(&line) {
                    Some(Line::Success) => return Ok(Outcome::Succeeded),
                    Some(Line::Failure) => return Ok(Outcome::Refused),
                    Some(Line::Event(event)) => event,
                    None => {
                        log::warn!("unrecognised line from the polkit helper");
                        continue;
                    }
                };
                if events.unbounded_send(event).is_err() {
                    return Ok(Outcome::Abandoned);
                }
            }
            answer = answers.recv() => {
                let Some(answer) = answer else {
                    return Ok(Outcome::Abandoned);
                };
                write_line(&mut writer, &answer).await?;
            }
        }
    }
}

/// Writes `text` as one line, leaving no unwiped copy behind.
async fn write_line(writer: &mut (impl AsyncWrite + Unpin), text: &str) -> io::Result<()> {
    let mut line = Zeroizing::new(Vec::with_capacity(text.len() + 1));
    line.extend_from_slice(text.as_bytes());
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

enum Line {
    Event(Event),
    Success,
    Failure,
}

fn parse(line: &str) -> Option<Line> {
    let line = line.trim();
    let (prefix, rest) = line.split_once(' ').unwrap_or((line, ""));
    let prompt = |echo| {
        Line::Event(Event::Prompt {
            label: rest.to_string(),
            echo,
        })
    };
    Some(match prefix {
        "PAM_PROMPT_ECHO_OFF" => prompt(false),
        "PAM_PROMPT_ECHO_ON" => prompt(true),
        "PAM_ERROR_MSG" | "PAM_TEXT_INFO" => Line::Event(Event::Message(rest.to_string())),
        "SUCCESS" => Line::Success,
        "FAILURE" => Line::Failure,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a conversation against a pretend helper.
    async fn converse_with(
        script: &'static [u8],
    ) -> (Outcome, Vec<Event>, tokio::io::DuplexStream) {
        let (ours, theirs) = tokio::io::duplex(256);
        let (events, mut received) = mpsc::unbounded();
        let (_answers, mut answers) = tokio::sync::mpsc::channel(1);
        let outcome = converse(
            Box::new(BufReader::new(script)),
            Box::new(ours),
            &events,
            &mut answers,
        )
        .await
        .unwrap();
        drop(events);
        let mut all = Vec::new();
        while let Ok(event) = received.try_recv() {
            all.push(event);
        }
        (outcome, all, theirs)
    }

    #[tokio::test]
    async fn reads_prompts_and_the_verdict() {
        let (outcome, events, _) =
            converse_with(b"PAM_TEXT_INFO Touch the key\nnoise\nPAM_PROMPT_ECHO_OFF Password:\n")
                .await;
        assert!(
            matches!(outcome, Outcome::Refused),
            "closed without a verdict"
        );
        assert_eq!(
            events,
            [
                Event::Message("Touch the key".into()),
                Event::Prompt {
                    label: "Password:".into(),
                    echo: false
                },
            ]
        );
        let (outcome, _, _) = converse_with(b"SUCCESS\n").await;
        assert!(matches!(outcome, Outcome::Succeeded));
    }

    #[tokio::test]
    async fn writes_one_answer_as_one_line() {
        let mut written = Vec::new();
        write_line(&mut written, "hunter2").await.unwrap();
        assert_eq!(written, b"hunter2\n");
    }
}
