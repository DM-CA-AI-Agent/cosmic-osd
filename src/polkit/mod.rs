// SPDX-License-Identifier: GPL-3.0-only

//! The session's polkit authentication agent.

pub mod helper;
pub mod prompt;

use std::collections::HashMap;

use futures::channel::{mpsc, oneshot};
use serde::{Deserialize, Serialize};
use zbus::message::Header;
use zbus::{Signature, Type, Variant};

const OBJECT_PATH: &str = "/com/system76/CosmicOsd";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1";

#[derive(Debug)]
pub struct Request {
    /// Whose password proves the right to do this.
    pub user: String,
    pub message: String,
    pub icon_name: Option<String>,
    pub cookie: String,
    pub reply: oneshot::Sender<Result<(), PolkitError>>,
}

#[derive(Debug)]
pub enum Event {
    Begin(Request),
    Cancel { cookie: String },
}

#[allow(dead_code)]
#[derive(Clone, Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub enum PolkitError {
    Failed,
    Cancelled,
    NotSupported,
    NotAuthorized,
    CancellationIdNotUnique,
}

#[derive(Serialize)]
struct Subject<'a> {
    subject_kind: &'a str,
    subject_details: HashMap<&'a str, Variant<'a>>,
}

impl Type for Subject<'_> {
    const SIGNATURE: &'static Signature = <(String, HashMap<String, Variant>)>::SIGNATURE;
}

#[derive(Serialize, Deserialize)]
struct Identity<'a> {
    identity_kind: &'a str,
    identity_details: HashMap<&'a str, Variant<'a>>,
}

impl Type for Identity<'_> {
    const SIGNATURE: &'static Signature = <(String, HashMap<String, Variant>)>::SIGNATURE;
}

#[zbus::proxy(
    default_service = "org.freedesktop.login1",
    interface = "org.freedesktop.login1.Session",
    default_path = "/org/freedesktop/login1/session/auto"
)]
trait LogindSession {
    #[zbus(property)]
    fn id(&self) -> zbus::Result<String>;
}

#[zbus::proxy(
    default_service = "org.freedesktop.PolicyKit1",
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    fn register_authentication_agent(
        &self,
        subject: Subject<'_>,
        locale: &str,
        object_path: &str,
    ) -> zbus::Result<()>;
}

struct Agent {
    events: mpsc::UnboundedSender<Event>,
}

/// Refuses callers other than polkit, so that nothing else on the system bus can
/// make a password dialog appear.
async fn only_polkit(
    header: &Header<'_>,
    connection: &zbus::Connection,
) -> Result<(), PolkitError> {
    let owner = async {
        let dbus = zbus::fdo::DBusProxy::new(connection).await?;
        let owner = dbus.get_name_owner(AUTHORITY.try_into()?).await?;
        zbus::Result::Ok(owner)
    }
    .await
    .map_err(|_| PolkitError::Failed)?;
    if header.sender() == Some(&*owner) {
        Ok(())
    } else {
        log::warn!("refused a polkit request from someone other than polkit");
        Err(PolkitError::NotAuthorized)
    }
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        _action_id: String,
        message: String,
        icon_name: String,
        _details: HashMap<String, String>,
        cookie: String,
        identities: Vec<Identity<'_>>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), PolkitError> {
        only_polkit(&header, connection).await?;
        let user = select_uid(&identities, uzers::get_current_uid())
            .and_then(uzers::get_user_by_uid)
            .and_then(|user| user.name().to_str().map(str::to_string))
            .ok_or(PolkitError::Failed)?;
        let (reply, answer) = oneshot::channel();
        self.events
            .unbounded_send(Event::Begin(Request {
                user,
                message,
                icon_name: (!icon_name.is_empty()).then_some(icon_name),
                cookie,
                reply,
            }))
            .map_err(|_| PolkitError::Failed)?;
        answer.await.unwrap_or(Err(PolkitError::Failed))
    }

    async fn cancel_authentication(
        &self,
        cookie: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), PolkitError> {
        only_polkit(&header, connection).await?;
        self.events
            .unbounded_send(Event::Cancel { cookie })
            .map_err(|_| PolkitError::Failed)
    }
}

/// Picks whose password to ask for, as GNOME Shell does: this user if allowed,
/// else root, else the first named.
fn select_uid(identities: &[Identity], current: u32) -> Option<u32> {
    let uids: Vec<u32> = identities
        .iter()
        .filter(|identity| identity.identity_kind == "unix-user")
        .filter_map(|identity| match identity.identity_details.get("uid") {
            Some(Variant::U32(uid)) => Some(*uid),
            _ => None,
        })
        .collect();
    [current, 0]
        .into_iter()
        .find(|uid| uids.contains(uid))
        .or_else(|| uids.first().copied())
}

/// Serves the agent on `connection` and registers it for this login session.
pub async fn register(
    connection: &zbus::Connection,
    events: mpsc::UnboundedSender<Event>,
) -> zbus::Result<()> {
    connection
        .object_server()
        .at(OBJECT_PATH, Agent { events })
        .await?;
    let session = LogindSessionProxy::new(connection).await?.id().await?;
    let subject = Subject {
        subject_kind: "unix-session",
        subject_details: HashMap::from([("session-id", session.into())]),
    };
    let locale = std::env::var("LANG").unwrap_or_else(|_| "en_US".to_string());
    let locale = locale.split('.').next().unwrap_or("en_US");
    AuthorityProxy::new(connection)
        .await?
        .register_authentication_agent(subject, locale, OBJECT_PATH)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(uid: u32) -> Identity<'static> {
        Identity {
            identity_kind: "unix-user",
            identity_details: HashMap::from([("uid", Variant::U32(uid))]),
        }
    }

    #[test]
    fn asks_for_our_own_password_first_then_roots() {
        assert_eq!(select_uid(&[user(0), user(1000)], 1000), Some(1000));
        assert_eq!(select_uid(&[user(1001), user(0)], 1000), Some(0));
        assert_eq!(select_uid(&[user(1001), user(1002)], 1000), Some(1001));
        assert_eq!(select_uid(&[], 1000), None);
    }
}
